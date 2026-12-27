package main

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

var testNow = time.Date(2026, 12, 27, 9, 0, 0, 0, time.UTC)

type fakeIssuer struct {
	calls   atomic.Int32
	zone    string
	domains []string
	cert    IssuedCertificate
	err     error
}

func (f *fakeIssuer) Issue(ctx context.Context, zone string, domains []string) (IssuedCertificate, error) {
	f.calls.Add(1)
	f.zone = zone
	f.domains = append([]string(nil), domains...)
	return f.cert, f.err
}

type fakeCertStore struct {
	calls                 atomic.Int32
	name, certPEM, keyPEM string
	certID                string
	err                   error
}

func (f *fakeCertStore) UploadUserCertificate(ctx context.Context, name, certPEM, keyPEM string) (string, error) {
	f.calls.Add(1)
	f.name, f.certPEM, f.keyPEM = name, certPEM, keyPEM
	return f.certID, f.err
}

type fakeALB struct {
	listCalls   atomic.Int32
	updateCalls atomic.Int32
	listenerID  string
	current     string
	listErr     error
	updateErr   error
	updatedCert string
}

func (f *fakeALB) ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error) {
	f.listCalls.Add(1)
	f.listenerID = listenerID
	if f.listErr != nil {
		return nil, f.listErr
	}
	return []ListenerCertificate{{CertificateID: f.current, IsDefault: true}}, nil
}

func (f *fakeALB) UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error {
	f.updateCalls.Add(1)
	f.listenerID = listenerID
	f.updatedCert = certIdentifier
	if f.updateErr != nil {
		return f.updateErr
	}
	f.current = certIdentifier
	return nil
}

func newTestManager(t *testing.T, issuer certificateIssuer, certs sslCertStore, alb sslALB, modify ...func(*SSLConfig)) *sslManager {
	t.Helper()
	cfg := SSLConfig{
		Domain:        "guizhouxinfu.com",
		ALBListenerID: "lsn-test",
		Region:        "cn-hangzhou",
		DataDir:       t.TempDir(),
	}
	for _, fn := range modify {
		if fn != nil {
			fn(&cfg)
		}
	}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	m := newSSLManager(cfg, log, issuer, certs, alb)
	m.now = func() time.Time { return testNow }
	return m
}

func validState(certID string, notAfter time.Time) sslState {
	return sslState{
		Domain:         "guizhouxinfu.com",
		Domains:        []string{"guizhouxinfu.com", "www.guizhouxinfu.com"},
		CertIdentifier: certID,
		NotAfter:       notAfter,
		IssuedAt:       testNow.Add(-24 * time.Hour),
	}
}

func mustSaveState(t *testing.T, m *sslManager, st sslState) {
	t.Helper()
	if err := saveSSLState(m.statePath(), st); err != nil {
		t.Fatalf("saveSSLState: %v", err)
	}
}

func TestNormalizeDomain(t *testing.T) {
	cases := []struct {
		raw     string
		want    string
		wantErr bool
	}{
		{" GuiZhouXinFu.com. ", "guizhouxinfu.com", false},
		{"guizhouxinfu.com", "guizhouxinfu.com", false},
		{"https://guizhouxinfu.com", "", true},
		{"*.guizhouxinfu.com", "", true},
		{"", "", true},
		{"localhost", "", true},
		{"bad domain.com", "", true},
		{"-bad.com", "", true},
		{"a..b.com", "", true},
	}
	for _, tc := range cases {
		got, err := normalizeDomain(tc.raw)
		if tc.wantErr {
			if err == nil {
				t.Fatalf("normalizeDomain(%q) = %q, want error", tc.raw, got)
			}
			continue
		}
		if err != nil || got != tc.want {
			t.Fatalf("normalizeDomain(%q) = %q, %v; want %q", tc.raw, got, err, tc.want)
		}
	}
}

func TestSSLStateFileAtomicAndPerm(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "ssl-state.json")
	if st, err := loadSSLState(path); err != nil || st != nil {
		t.Fatalf("missing state = %#v, %v; want nil, nil", st, err)
	}

	want := validState("111-cn-hangzhou", testNow.Add(60*24*time.Hour))
	if err := saveSSLState(path, want); err != nil {
		t.Fatalf("saveSSLState: %v", err)
	}
	info, err := os.Stat(path)
	if err != nil {
		t.Fatalf("stat state: %v", err)
	}
	if runtime.GOOS != "windows" && info.Mode().Perm() != 0o600 {
		t.Fatalf("state mode = %o, want 600", info.Mode().Perm())
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatalf("readdir: %v", err)
	}
	if len(entries) != 1 || entries[0].Name() != "ssl-state.json" {
		t.Fatalf("unexpected files after atomic save: %#v", entries)
	}
	got, err := loadSSLState(path)
	if err != nil {
		t.Fatalf("loadSSLState: %v", err)
	}
	if !reflect.DeepEqual(*got, want) {
		t.Fatalf("loaded state = %#v, want %#v", *got, want)
	}

	if err := os.WriteFile(path, []byte("{bad"), 0o600); err != nil {
		t.Fatalf("write corrupt: %v", err)
	}
	if _, err := loadSSLState(path); err == nil {
		t.Fatal("expected error for corrupt state")
	}
}

func TestEnsureNoopWhenValid(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := &fakeALB{current: "111-cn-hangzhou"}
	m := newTestManager(t, issuer, certs, alb)
	mustSaveState(t, m, validState("111-cn-hangzhou", testNow.Add(60*24*time.Hour)))

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 0 || certs.calls.Load() != 0 || alb.updateCalls.Load() != 0 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 0/0/0", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	if alb.listCalls.Load() != 1 {
		t.Fatalf("list calls = %d, want 1", alb.listCalls.Load())
	}
	if issuer.domains != nil {
		t.Fatalf("issuer should not be called, domains=%v", issuer.domains)
	}
}

func TestEnsureRenewsWhenNearingExpiry(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT-PEM", KeyPEM: "KEY-PEM", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certID: "222-cn-hangzhou"}
	alb := &fakeALB{current: "111-cn-hangzhou"}
	m := newTestManager(t, issuer, certs, alb)
	mustSaveState(t, m, validState("111-cn-hangzhou", testNow.Add(10*24*time.Hour)))

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/1", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	if issuer.zone != "guizhouxinfu.com" {
		t.Fatalf("issuer zone = %q, want guizhouxinfu.com", issuer.zone)
	}
	if !reflect.DeepEqual(issuer.domains, []string{"guizhouxinfu.com", "www.guizhouxinfu.com"}) {
		t.Fatalf("issuer domains = %v", issuer.domains)
	}
	if certs.name != "guizhouxinfu.com-20261227T090000Z" || certs.certPEM != "CERT-PEM" || certs.keyPEM != "KEY-PEM" {
		t.Fatalf("upload args = %q %q %q", certs.name, certs.certPEM, certs.keyPEM)
	}
	if alb.updatedCert != "222-cn-hangzhou" || alb.listenerID != "lsn-test" {
		t.Fatalf("alb update = %q listener=%q", alb.updatedCert, alb.listenerID)
	}
	st, err := loadSSLState(m.statePath())
	if err != nil || st == nil {
		t.Fatalf("load state: %#v, %v", st, err)
	}
	if st.CertIdentifier != "222-cn-hangzhou" || !st.NotAfter.Equal(newNotAfter) || !reflect.DeepEqual(st.Domains, sslDomains("guizhouxinfu.com")) {
		t.Fatalf("state = %#v", st)
	}
}

func TestEnsureFirstIssueWithoutListener(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certID: "333-cn-hangzhou"}
	alb := &fakeALB{}
	m := newTestManager(t, issuer, certs, alb, func(c *SSLConfig) { c.ALBListenerID = "" })

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d, want 1/1", issuer.calls.Load(), certs.calls.Load())
	}
	if alb.listCalls.Load() != 0 || alb.updateCalls.Load() != 0 {
		t.Fatalf("alb calls list=%d update=%d, want 0/0", alb.listCalls.Load(), alb.updateCalls.Load())
	}
	st, err := loadSSLState(m.statePath())
	if err != nil || st == nil || st.CertIdentifier != "333-cn-hangzhou" {
		t.Fatalf("state = %#v, %v", st, err)
	}
}

func TestEnsureCorruptStateReissues(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certID: "444-cn-hangzhou"}
	alb := &fakeALB{current: "444-cn-hangzhou"}
	m := newTestManager(t, issuer, certs, alb)
	if err := os.WriteFile(m.statePath(), []byte("{bad"), 0o600); err != nil {
		t.Fatalf("write corrupt state: %v", err)
	}

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 {
		t.Fatalf("issuer calls = %d, want 1", issuer.calls.Load())
	}
	st, err := loadSSLState(m.statePath())
	if err != nil || st == nil || st.CertIdentifier != "444-cn-hangzhou" {
		t.Fatalf("state = %#v, %v", st, err)
	}
}

func TestEnsureDomainMismatchReissues(t *testing.T) {
	cases := []struct {
		name   string
		mutate func(*sslState)
	}{
		{"domain", func(s *sslState) { s.Domain = "other.com" }},
		{"domains", func(s *sslState) { s.Domains = []string{"guizhouxinfu.com"} }},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			newNotAfter := testNow.Add(90 * 24 * time.Hour)
			issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
			certs := &fakeCertStore{certID: "555-cn-hangzhou"}
			alb := &fakeALB{current: "111-cn-hangzhou"}
			m := newTestManager(t, issuer, certs, alb)
			st := validState("111-cn-hangzhou", testNow.Add(60*24*time.Hour))
			tc.mutate(&st)
			mustSaveState(t, m, st)

			if err := m.ensure(context.Background()); err != nil {
				t.Fatalf("ensure: %v", err)
			}
			if issuer.calls.Load() != 1 {
				t.Fatalf("issuer calls = %d, want 1", issuer.calls.Load())
			}
		})
	}
}

func TestEnsureSyncsListenerWhenCertMismatch(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := &fakeALB{current: "old-cn-hangzhou"}
	m := newTestManager(t, issuer, certs, alb)
	mustSaveState(t, m, validState("111-cn-hangzhou", testNow.Add(60*24*time.Hour)))

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 0 || certs.calls.Load() != 0 || alb.updateCalls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 0/0/1", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	if alb.updatedCert != "111-cn-hangzhou" {
		t.Fatalf("updated cert = %q", alb.updatedCert)
	}
}

func TestEnsureIssuerFailureKeepsState(t *testing.T) {
	issuer := &fakeIssuer{err: errors.New("acme boom")}
	certs := &fakeCertStore{}
	alb := &fakeALB{current: "111-cn-hangzhou"}
	m := newTestManager(t, issuer, certs, alb)
	mustSaveState(t, m, validState("111-cn-hangzhou", testNow.Add(10*24*time.Hour)))
	before, err := os.ReadFile(m.statePath())
	if err != nil {
		t.Fatalf("read state before: %v", err)
	}

	err = m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "签发证书") {
		t.Fatalf("ensure error = %v, want 签发证书", err)
	}
	after, err := os.ReadFile(m.statePath())
	if err != nil {
		t.Fatalf("read state after: %v", err)
	}
	if string(after) != string(before) {
		t.Fatalf("state changed on issuer failure:\nbefore=%s\nafter=%s", before, after)
	}
	if alb.updateCalls.Load() != 0 {
		t.Fatalf("alb update calls = %d, want 0", alb.updateCalls.Load())
	}
}

func TestEnsurePersistsStateWhenALBUpdateFails(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certID: "222-cn-hangzhou"}
	alb := &fakeALB{current: "111-cn-hangzhou", updateErr: errors.New("alb fail")}
	m := newTestManager(t, issuer, certs, alb)

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "更新 ALB 监听证书") {
		t.Fatalf("ensure error = %v, want 更新 ALB 监听证书", err)
	}
	st, loadErr := loadSSLState(m.statePath())
	if loadErr != nil || st == nil || st.CertIdentifier != "222-cn-hangzhou" {
		t.Fatalf("state after failed ALB update = %#v, %v", st, loadErr)
	}

	alb.updateErr = nil
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("second ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 2 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/2", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	if alb.current != "222-cn-hangzhou" {
		t.Fatalf("alb current = %q", alb.current)
	}
}

func TestRunStopsOnContextCancel(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := &fakeALB{current: "111-cn-hangzhou"}
	m := newTestManager(t, issuer, certs, alb)
	m.checkInterval = 10 * time.Millisecond
	mustSaveState(t, m, validState("111-cn-hangzhou", testNow.Add(60*24*time.Hour)))

	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	done := make(chan struct{})
	go func() {
		m.Run(ctx)
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("Run did not return after context cancel")
	}
}
