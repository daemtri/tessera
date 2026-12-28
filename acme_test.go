package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"math/big"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

type fakeDNS struct {
	mu        sync.Mutex
	addCalls  []string
	deleted   []string
	failOnAdd int
	addCount  int
}

func (f *fakeDNS) AddTXTRecord(ctx context.Context, zone, rr, value string, ttl int64) (string, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.addCount++
	if f.failOnAdd > 0 && f.addCount == f.failOnAdd {
		return "", errors.New("add failed")
	}
	f.addCalls = append(f.addCalls, zone+"|"+rr+"|TXT|"+value)
	return "rec-" + string(rune('0'+f.addCount)), nil
}

func (f *fakeDNS) DeleteRecord(ctx context.Context, zone, recordID string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.deleted = append(f.deleted, recordID)
	return nil
}

func (f *fakeDNS) AuthoritativeServers(ctx context.Context, zone string) ([]string, error) {
	return []string{"ns1.example.com", "ns2.example.com"}, nil
}

func TestChallengeRecord(t *testing.T) {
	cases := []struct {
		name       string
		zone       string
		identifier string
		wantRR     string
		wantFQDN   string
		wantErr    bool
	}{
		{"apex", "guizhouxinfu.com", "guizhouxinfu.com", "_acme-challenge", "_acme-challenge.guizhouxinfu.com", false},
		{"www", "guizhouxinfu.com", "www.guizhouxinfu.com", "_acme-challenge.www", "_acme-challenge.www.guizhouxinfu.com", false},
		{"wildcard", "guizhouxinfu.com", "*.guizhouxinfu.com", "_acme-challenge", "_acme-challenge.guizhouxinfu.com", false},
		{"outside-zone", "guizhouxinfu.com", "example.com", "", "", true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			rr, fqdn, err := challengeRecord(tc.zone, tc.identifier)
			if tc.wantErr {
				if err == nil {
					t.Fatalf("expected error, got rr=%q fqdn=%q", rr, fqdn)
				}
				return
			}
			if err != nil {
				t.Fatalf("unexpected error: %v", err)
			}
			if rr != tc.wantRR || fqdn != tc.wantFQDN {
				t.Fatalf("got rr=%q fqdn=%q, want rr=%q fqdn=%q", rr, fqdn, tc.wantRR, tc.wantFQDN)
			}
		})
	}
}

func TestLoadOrCreateAccountKey(t *testing.T) {
	dir := t.TempDir()
	key1, err := loadOrCreateAccountKey(dir)
	if err != nil {
		t.Fatalf("first load: %v", err)
	}
	path := filepath.Join(dir, "acme-account.key")
	info, err := os.Stat(path)
	if err != nil {
		t.Fatalf("stat key: %v", err)
	}
	if runtime.GOOS != "windows" && info.Mode().Perm() != 0o600 {
		t.Fatalf("key mode = %o, want 600", info.Mode().Perm())
	}
	raw, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read key: %v", err)
	}
	block, _ := pem.Decode(raw)
	if block == nil || block.Type != "PRIVATE KEY" {
		t.Fatalf("key is not PKCS#8 PEM")
	}
	parsed, err := x509.ParsePKCS8PrivateKey(block.Bytes)
	if err != nil {
		t.Fatalf("parse pkcs8: %v", err)
	}
	if _, ok := parsed.(*ecdsa.PrivateKey); !ok {
		t.Fatalf("key type = %T, want *ecdsa.PrivateKey", parsed)
	}

	key2, err := loadOrCreateAccountKey(dir)
	if err != nil {
		t.Fatalf("second load: %v", err)
	}
	p1, ok1 := key1.Public().(*ecdsa.PublicKey)
	p2, ok2 := key2.Public().(*ecdsa.PublicKey)
	if !ok1 || !ok2 || !p1.Equal(p2) {
		t.Fatal("account key changed between loads")
	}

	if err := os.WriteFile(path, []byte("not a pem key"), 0o600); err != nil {
		t.Fatalf("corrupt key: %v", err)
	}
	if _, err := loadOrCreateAccountKey(dir); err == nil {
		t.Fatal("expected error for corrupted account key")
	}
}

func TestWaitForTXTSucceedsAfterRetry(t *testing.T) {
	calls := 0
	lookup := func(ctx context.Context, fqdn string) ([]string, error) {
		calls++
		if fqdn != "_acme-challenge.guizhouxinfu.com" {
			t.Fatalf("unexpected fqdn %q", fqdn)
		}
		if calls < 3 {
			return []string{"other-value"}, nil
		}
		return []string{"other-value", "wanted-value"}, nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 500*time.Millisecond)
	defer cancel()
	if err := waitForTXT(ctx, lookup, "_acme-challenge.guizhouxinfu.com", "wanted-value", 5*time.Millisecond); err != nil {
		t.Fatalf("waitForTXT: %v", err)
	}
	if calls < 3 {
		t.Fatalf("lookup calls = %d, want at least 3", calls)
	}
}

func TestWaitForTXTTimeout(t *testing.T) {
	lookup := func(ctx context.Context, fqdn string) ([]string, error) {
		return nil, nil
	}
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	err := waitForTXT(ctx, lookup, "_acme-challenge.guizhouxinfu.com", "wanted-value", 5*time.Millisecond)
	if err == nil {
		t.Fatal("expected timeout error")
	}
	if !strings.Contains(err.Error(), "_acme-challenge.guizhouxinfu.com") {
		t.Fatalf("error %q missing fqdn", err.Error())
	}
}

func TestAddTXTRecordsCleansUpOnFailure(t *testing.T) {
	dns := &fakeDNS{failOnAdd: 2}
	records := []txtRecord{
		{rr: "_acme-challenge", fqdn: "_acme-challenge.guizhouxinfu.com", value: "v1"},
		{rr: "_acme-challenge.www", fqdn: "_acme-challenge.www.guizhouxinfu.com", value: "v2"},
	}
	_, err := addTXTRecords(context.Background(), dns, "guizhouxinfu.com", records)
	if err == nil {
		t.Fatal("expected addTXTRecords error")
	}
	if len(dns.deleted) != 1 || dns.deleted[0] != "rec-1" {
		t.Fatalf("deleted = %#v, want [rec-1]", dns.deleted)
	}
	if len(dns.addCalls) != 1 || dns.addCalls[0] != "guizhouxinfu.com|_acme-challenge|TXT|v1" {
		t.Fatalf("addCalls = %#v", dns.addCalls)
	}
}

func TestLookupTXTFromServersRequiresAllNS(t *testing.T) {
	ctx := context.Background()
	servers := []string{"ns1.example.com", "ns2.example.com"}
	values := map[string][]string{
		"ns1.example.com": {"wanted", "common"},
		"ns2.example.com": {"common"},
	}
	query := func(ctx context.Context, fqdn, server string) ([]string, error) {
		return values[server], nil
	}
	got, err := lookupTXTFromServers(ctx, "_acme-challenge.guizhouxinfu.com", servers, query)
	if err != nil {
		t.Fatalf("lookupTXTFromServers: %v", err)
	}
	if slices.Contains(got, "wanted") {
		t.Fatalf("result %v must not be ready until all NS return wanted value", got)
	}
	if !slices.Contains(got, "common") {
		t.Fatalf("result %v should contain intersection value common", got)
	}

	values["ns2.example.com"] = []string{"wanted", "common"}
	got, err = lookupTXTFromServers(ctx, "_acme-challenge.guizhouxinfu.com", servers, query)
	if err != nil {
		t.Fatalf("lookupTXTFromServers: %v", err)
	}
	if !slices.Contains(got, "wanted") {
		t.Fatalf("result %v should contain wanted once all NS return it", got)
	}

	queryErr := func(ctx context.Context, fqdn, server string) ([]string, error) {
		if server == "ns2.example.com" {
			return nil, errors.New("dns timeout")
		}
		return []string{"wanted"}, nil
	}
	if _, err := lookupTXTFromServers(ctx, "_acme-challenge.guizhouxinfu.com", servers, queryErr); err == nil {
		t.Fatal("expected error when an authoritative NS query fails")
	}
}

func TestNewACMEIssuerLazyAccountKey(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "acme-account.key"), []byte("bad key"), 0o600); err != nil {
		t.Fatalf("write bad key: %v", err)
	}
	issuer, err := newACMEIssuer(ACMEConfig{DataDir: dir}, nil)
	if err != nil {
		t.Fatalf("newACMEIssuer must not fail on unreadable account key: %v", err)
	}
	_, err = issuer.Issue(context.Background(), &fakeDNS{}, "guizhouxinfu.com", []string{"guizhouxinfu.com", "www.guizhouxinfu.com"})
	if err == nil || !strings.Contains(err.Error(), "ACME 账户密钥") {
		t.Fatalf("Issue error = %v, want ACME 账户密钥 error", err)
	}
}

type spyDNS struct {
	mu           sync.Mutex
	adds         []string
	deletes      []string
	serversCalls []string
	values       map[string]string
	nextID       int
}

func (s *spyDNS) AddTXTRecord(ctx context.Context, zone, rr, value string, ttl int64) (string, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.nextID++
	fqdn := rr + "." + zone
	if rr == "" {
		fqdn = zone
	}
	if s.values == nil {
		s.values = map[string]string{}
	}
	s.values[fqdn] = value
	s.adds = append(s.adds, fmt.Sprintf("%s|%s|%s", zone, rr, value))
	return fmt.Sprintf("spy-%d", s.nextID), nil
}

func (s *spyDNS) DeleteRecord(ctx context.Context, zone, recordID string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.deletes = append(s.deletes, zone+"|"+recordID)
	return nil
}

func (s *spyDNS) AuthoritativeServers(ctx context.Context, zone string) ([]string, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.serversCalls = append(s.serversCalls, zone)
	return []string{"ns1.example.com"}, nil
}

func (s *spyDNS) valueFor(fqdn string) []string {
	s.mu.Lock()
	defer s.mu.Unlock()
	if v, ok := s.values[fqdn]; ok {
		return []string{v}
	}
	return nil
}

func newSuccessfulACMEServer(t *testing.T) *httptest.Server {
	t.Helper()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	tmpl := &x509.Certificate{
		SerialNumber: big.NewInt(1),
		Subject:      pkix.Name{CommonName: "guizhouxinfu.com"},
		DNSNames:     []string{"guizhouxinfu.com", "www.guizhouxinfu.com"},
		NotBefore:    time.Now().Add(-time.Hour),
		NotAfter:     time.Now().Add(90 * 24 * time.Hour),
		KeyUsage:     x509.KeyUsageDigitalSignature,
		ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, tmpl, tmpl, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	certPEM := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: der}))

	var mu sync.Mutex
	accepted := map[string]bool{}
	finalized := false
	var srv *httptest.Server
	writeNonce := func(w http.ResponseWriter) { w.Header().Set("Replay-Nonce", "nonce-1") }
	writeJSON := func(w http.ResponseWriter, status int, body string) {
		writeNonce(w)
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		_, _ = io.WriteString(w, body)
	}
	orderBody := func(status string) string {
		mu.Lock()
		done := accepted["tok1"] && accepted["tok2"]
		fin := finalized
		mu.Unlock()
		certField := ""
		if fin {
			certField = fmt.Sprintf(`,"certificate":"%s/cert/1"`, srv.URL)
		}
		if status == "auto" {
			switch {
			case fin:
				status = "valid"
			case done:
				status = "ready"
			default:
				status = "pending"
			}
		}
		return fmt.Sprintf(
			`{"status":%q,"identifiers":[{"type":"dns","value":"guizhouxinfu.com"},{"type":"dns","value":"www.guizhouxinfu.com"}],"authorizations":["%s/authz/1","%s/authz/2"],"finalize":"%s/finalize"%s}`,
			status, srv.URL, srv.URL, srv.URL, certField)
	}
	authzBody := func(domain, token string) string {
		mu.Lock()
		ok := accepted[token]
		mu.Unlock()
		status := "pending"
		if ok {
			status = "valid"
		}
		return fmt.Sprintf(
			`{"status":%q,"identifier":{"type":"dns","value":%q},"challenges":[{"type":"dns-01","url":"%s/chal/%s","token":%q,"status":%q}]}`,
			status, domain, srv.URL, token, token, status)
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/directory", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, fmt.Sprintf(
			`{"newNonce":"%s/nonce","newAccount":"%s/acct","newOrder":"%s/new-order","revokeCert":"%s/revoke","keyChange":"%s/key-change"}`,
			srv.URL, srv.URL, srv.URL, srv.URL, srv.URL))
	})
	mux.HandleFunc("/nonce", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		w.WriteHeader(http.StatusOK)
	})
	mux.HandleFunc("/acct", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		w.Header().Set("Location", srv.URL+"/acct/1")
		writeJSON(w, http.StatusCreated, `{"status":"valid"}`)
	})
	mux.HandleFunc("/new-order", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Location", srv.URL+"/order/1")
		writeJSON(w, http.StatusCreated, orderBody("pending"))
	})
	mux.HandleFunc("/authz/1", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, authzBody("guizhouxinfu.com", "tok1"))
	})
	mux.HandleFunc("/authz/2", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, authzBody("www.guizhouxinfu.com", "tok2"))
	})
	mux.HandleFunc("/chal/tok1", func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		accepted["tok1"] = true
		mu.Unlock()
		writeJSON(w, http.StatusOK, `{"type":"dns-01","url":"`+srv.URL+`/chal/tok1","token":"tok1","status":"pending"}`)
	})
	mux.HandleFunc("/chal/tok2", func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		accepted["tok2"] = true
		mu.Unlock()
		writeJSON(w, http.StatusOK, `{"type":"dns-01","url":"`+srv.URL+`/chal/tok2","token":"tok2","status":"pending"}`)
	})
	mux.HandleFunc("/order/1", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, orderBody("auto"))
	})
	mux.HandleFunc("/finalize", func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		finalized = true
		mu.Unlock()
		w.Header().Set("Location", srv.URL+"/order/1")
		writeJSON(w, http.StatusOK, orderBody("valid"))
	})
	mux.HandleFunc("/cert/1", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		w.Header().Set("Content-Type", "application/pem-certificate-chain")
		_, _ = io.WriteString(w, certPEM)
	})
	srv = httptest.NewServer(mux)
	t.Cleanup(srv.Close)
	return srv
}

func TestIssueUsesPassedDNSProvider(t *testing.T) {
	srv := newSuccessfulACMEServer(t)
	spy := &spyDNS{}
	issuer, err := newACMEIssuer(ACMEConfig{
		DirectoryURL: srv.URL + "/directory",
		DataDir:      t.TempDir(),
		WaitTimeout:  2 * time.Second,
		PollInterval: time.Millisecond,
	}, nil)
	if err != nil {
		t.Fatalf("newACMEIssuer: %v", err)
	}
	issuer.queryTXT = func(ctx context.Context, fqdn, server string) ([]string, error) {
		return spy.valueFor(fqdn), nil
	}
	cert, err := issuer.Issue(context.Background(), spy, "guizhouxinfu.com", []string{"guizhouxinfu.com", "www.guizhouxinfu.com"})
	if err != nil {
		t.Fatalf("Issue: %v", err)
	}
	if !strings.Contains(cert.CertPEM, "BEGIN CERTIFICATE") || cert.NotAfter.IsZero() {
		t.Fatalf("issued cert = %#v", cert)
	}
	spy.mu.Lock()
	defer spy.mu.Unlock()
	if len(spy.adds) != 2 || len(spy.serversCalls) != 1 || spy.serversCalls[0] != "guizhouxinfu.com" || len(spy.deletes) != 2 {
		t.Fatalf("spy calls adds=%#v servers=%#v deletes=%#v", spy.adds, spy.serversCalls, spy.deletes)
	}
	for _, call := range append(append([]string{}, spy.adds...), spy.deletes...) {
		if !strings.HasPrefix(call, "guizhouxinfu.com|") {
			t.Fatalf("provider call missing zone: %q", call)
		}
	}
}

func TestIssueRequiresDNSProvider(t *testing.T) {
	issuer, err := newACMEIssuer(ACMEConfig{DataDir: t.TempDir()}, nil)
	if err != nil {
		t.Fatalf("newACMEIssuer: %v", err)
	}
	_, err = issuer.Issue(context.Background(), nil, "guizhouxinfu.com", []string{"guizhouxinfu.com"})
	if err == nil || !strings.Contains(err.Error(), "ACME 缺少 DNS provider") {
		t.Fatalf("Issue nil dns error = %v, want ACME 缺少 DNS provider", err)
	}
}

func TestIssueEmptyZoneRejected(t *testing.T) {
	dns := &fakeDNS{}
	issuer, err := newACMEIssuer(ACMEConfig{DataDir: t.TempDir()}, nil)
	if err != nil {
		t.Fatalf("newACMEIssuer: %v", err)
	}
	_, err = issuer.Issue(context.Background(), dns, "  ", []string{"guizhouxinfu.com"})
	if err == nil || !strings.Contains(err.Error(), "ACME 需要 DNS Zone") {
		t.Fatalf("Issue error = %v, want ACME 需要 DNS Zone", err)
	}
	if dns.addCount != 0 {
		t.Fatalf("DNS add count = %d, want 0", dns.addCount)
	}
}

func TestAddTXTRecordsMultipleValuesSameRR(t *testing.T) {
	dns := &fakeDNS{}
	records := []txtRecord{
		{rr: "_acme-challenge", fqdn: "_acme-challenge.guizhouxinfu.com", value: "apex-value"},
		{rr: "_acme-challenge", fqdn: "_acme-challenge.guizhouxinfu.com", value: "wildcard-value"},
	}
	ids, err := addTXTRecords(context.Background(), dns, "guizhouxinfu.com", records)
	if err != nil {
		t.Fatalf("addTXTRecords: %v", err)
	}
	if len(ids) != 2 {
		t.Fatalf("ids = %#v, want 2 ids", ids)
	}
	if len(dns.addCalls) != 2 ||
		dns.addCalls[0] != "guizhouxinfu.com|_acme-challenge|TXT|apex-value" ||
		dns.addCalls[1] != "guizhouxinfu.com|_acme-challenge|TXT|wildcard-value" {
		t.Fatalf("addCalls = %#v", dns.addCalls)
	}
	cleanupTXTRecords(dns, "guizhouxinfu.com", ids)
	if len(dns.deleted) != 2 || !slices.Contains(dns.deleted, "rec-1") || !slices.Contains(dns.deleted, "rec-2") {
		t.Fatalf("deleted = %#v, want rec-1 and rec-2", dns.deleted)
	}
}

func newStuckOrderACMEServer(t *testing.T) (*httptest.Server, *atomic.Int32) {
	t.Helper()
	var finalizeCalls atomic.Int32
	var srv *httptest.Server
	writeNonce := func(w http.ResponseWriter) { w.Header().Set("Replay-Nonce", "nonce-1") }
	writeJSON := func(w http.ResponseWriter, status int, body string) {
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		_, _ = io.WriteString(w, body)
	}
	mux := http.NewServeMux()
	mux.HandleFunc("/directory", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, fmt.Sprintf(
			`{"newNonce":"%s/nonce","newAccount":"%s/acct","newOrder":"%s/new-order","revokeCert":"%s/revoke","keyChange":"%s/key-change"}`,
			srv.URL, srv.URL, srv.URL, srv.URL, srv.URL))
	})
	mux.HandleFunc("/nonce", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		w.WriteHeader(http.StatusOK)
	})
	mux.HandleFunc("/acct", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		w.Header().Set("Location", srv.URL+"/acct/1")
		writeJSON(w, http.StatusCreated, `{"status":"valid"}`)
	})
	orderBody := func() string {
		return fmt.Sprintf(
			`{"status":"processing","identifiers":[{"type":"dns","value":"guizhouxinfu.com"},{"type":"dns","value":"www.guizhouxinfu.com"}],"authorizations":["%s/authz/1","%s/authz/2"],"finalize":"%s/order/1/finalize"}`,
			srv.URL, srv.URL, srv.URL)
	}
	mux.HandleFunc("/new-order", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		w.Header().Set("Location", srv.URL+"/order/1")
		writeJSON(w, http.StatusCreated, orderBody())
	})
	authzBody := func(domain, token string) string {
		return fmt.Sprintf(
			`{"status":"valid","identifier":{"type":"dns","value":"%s"},"challenges":[{"type":"dns-01","url":"%s/chal/%s","token":"%s","status":"valid"}]}`,
			domain, srv.URL, token, token)
	}
	mux.HandleFunc("/authz/1", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		writeJSON(w, http.StatusOK, authzBody("guizhouxinfu.com", "tok1"))
	})
	mux.HandleFunc("/authz/2", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		writeJSON(w, http.StatusOK, authzBody("www.guizhouxinfu.com", "tok2"))
	})
	mux.HandleFunc("/order/1/finalize", func(w http.ResponseWriter, r *http.Request) {
		finalizeCalls.Add(1)
		writeNonce(w)
		w.Header().Set("Location", srv.URL+"/order/1")
		writeJSON(w, http.StatusOK, orderBody())
	})
	mux.HandleFunc("/order/1", func(w http.ResponseWriter, r *http.Request) {
		writeNonce(w)
		writeJSON(w, http.StatusOK, orderBody())
	})
	srv = httptest.NewServer(mux)
	t.Cleanup(srv.Close)
	return srv, &finalizeCalls
}

func TestIssueStuckOrderRespectsTimeout(t *testing.T) {
	srv, finalizeCalls := newStuckOrderACMEServer(t)
	issuer, err := newACMEIssuer(ACMEConfig{
		DirectoryURL: srv.URL + "/directory",
		DataDir:      t.TempDir(),
	}, nil)
	if err != nil {
		t.Fatalf("newACMEIssuer: %v", err)
	}
	issuer.orderTimeout = 150 * time.Millisecond

	start := time.Now()
	done := make(chan error, 1)
	go func() {
		_, err := issuer.Issue(context.Background(), &fakeDNS{}, "guizhouxinfu.com", []string{"guizhouxinfu.com", "www.guizhouxinfu.com"})
		done <- err
	}()
	select {
	case err := <-done:
		elapsed := time.Since(start)
		if err == nil {
			t.Fatal("expected timeout error for stuck processing order")
		}
		if elapsed > 2*time.Second {
			t.Fatalf("Issue took %v, want bounded by order timeout", elapsed)
		}
		if finalizeCalls.Load() == 0 {
			t.Fatal("expected finalize to be called before order polling timed out")
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Issue did not return within boundary for stuck processing order")
	}
}
