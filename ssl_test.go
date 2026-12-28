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
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

var testNow = time.Date(2026, 12, 27, 9, 0, 0, 0, time.UTC)

const testZone = "guizhouxinfu.com"

func defaultTarget() SSLCertTarget {
	return SSLCertTarget{
		SiteID:  "guizhouxinfu",
		Name:    "website",
		Domains: []string{"guizhouxinfu.com", "www.guizhouxinfu.com"},
		DNSZone: testZone,
		DNS:     SSLCertDNS{Type: "aliyun"},
		Deploy:  SSLCertDeploy{Driver: "aliyun-alb", ListenerID: "lsn-test", Region: "cn-hangzhou", Default: true},
	}
}

func apiTarget() SSLCertTarget {
	return SSLCertTarget{
		SiteID:  "guizhouxinfu",
		Name:    "api",
		Domains: []string{"api.guizhouxinfu.com"},
		DNSZone: testZone,
		DNS:     SSLCertDNS{Type: "aliyun"},
		Deploy:  SSLCertDeploy{Driver: "aliyun-alb", ListenerID: "lsn-test", Region: "cn-hangzhou"},
	}
}

type fakeIssuer struct {
	calls     atomic.Int32
	zone      string
	domains   []string
	dnsCalls  []dnsProvider
	cert      IssuedCertificate
	err       error
	errByJoin map[string]error
}

func (f *fakeIssuer) Issue(ctx context.Context, dns dnsProvider, zone string, domains []string) (IssuedCertificate, error) {
	f.calls.Add(1)
	f.zone = zone
	f.domains = append([]string(nil), domains...)
	f.dnsCalls = append(f.dnsCalls, dns)
	if err, ok := f.errByJoin[strings.Join(domains, ",")]; ok {
		return IssuedCertificate{}, err
	}
	return f.cert, f.err
}

type fakeCertStore struct {
	calls   atomic.Int32
	names   []string
	certPEM string
	keyPEM  string
	certIDs []string
	err     error
}

func (f *fakeCertStore) UploadUserCertificate(ctx context.Context, name, certPEM, keyPEM string) (string, error) {
	idx := int(f.calls.Add(1)) - 1
	f.names = append(f.names, name)
	f.certPEM, f.keyPEM = certPEM, keyPEM
	if f.err != nil {
		return "", f.err
	}
	if idx < len(f.certIDs) {
		return f.certIDs[idx], nil
	}
	return "", errors.New("unexpected upload call")
}

type fakeALB struct {
	listCalls            atomic.Int32
	updateCalls          atomic.Int32
	associateCalls       atomic.Int32
	dissociateCalls      atomic.Int32
	listenerID           string
	certs                []ListenerCertificate
	calls                []string
	listErr              error
	updateErr            error
	associateErr         error
	dissociateErr        error
	updatedCert          string
	associated           []string
	dissociated          []string
	associateDelayPolls  int
	dissociateDelayPolls int
	associatePending     map[string]int
	dissociatePending    map[string]int
}

func (f *fakeALB) ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error) {
	f.listCalls.Add(1)
	f.listenerID = listenerID
	if f.listErr != nil {
		return nil, f.listErr
	}
	snapshot := append([]ListenerCertificate(nil), f.certs...)
	for id, remaining := range f.associatePending {
		f.associatePending[id] = remaining - 1
		if remaining-1 <= 0 {
			delete(f.associatePending, id)
			for i := range f.certs {
				if f.certs[i].CertificateID == id {
					f.certs[i].Status = "Associated"
				}
			}
		}
	}
	for id, remaining := range f.dissociatePending {
		f.dissociatePending[id] = remaining - 1
		if remaining-1 <= 0 {
			delete(f.dissociatePending, id)
			kept := f.certs[:0]
			for _, cert := range f.certs {
				if cert.CertificateID != id {
					kept = append(kept, cert)
				}
			}
			f.certs = kept
		}
	}
	return snapshot, nil
}

func (f *fakeALB) UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error {
	f.updateCalls.Add(1)
	f.listenerID = listenerID
	f.updatedCert = certIdentifier
	f.calls = append(f.calls, "update:"+certIdentifier)
	if f.updateErr != nil {
		return f.updateErr
	}
	found := false
	for i := range f.certs {
		if f.certs[i].IsDefault {
			f.certs[i] = ListenerCertificate{CertificateID: certIdentifier, IsDefault: true}
			found = true
			break
		}
	}
	if !found {
		f.certs = append(f.certs, ListenerCertificate{CertificateID: certIdentifier, IsDefault: true})
	}
	return nil
}

func (f *fakeALB) AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error {
	f.associateCalls.Add(1)
	f.listenerID = listenerID
	for _, id := range certIdentifiers {
		f.calls = append(f.calls, "associate:"+id)
	}
	if f.associateErr != nil {
		return f.associateErr
	}
	for _, id := range certIdentifiers {
		if !f.hasCert(id) {
			status := "Associated"
			if f.associateDelayPolls > 0 {
				status = "Associating"
				if f.associatePending == nil {
					f.associatePending = map[string]int{}
				}
				f.associatePending[id] = f.associateDelayPolls
			}
			f.certs = append(f.certs, ListenerCertificate{CertificateID: id, Status: status})
		}
		f.associated = append(f.associated, id)
	}
	return nil
}

func (f *fakeALB) DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error {
	f.dissociateCalls.Add(1)
	f.listenerID = listenerID
	for _, id := range certIdentifiers {
		f.calls = append(f.calls, "dissociate:"+id)
	}
	if f.dissociateErr != nil {
		return f.dissociateErr
	}
	if f.dissociateDelayPolls > 0 {
		if f.dissociatePending == nil {
			f.dissociatePending = map[string]int{}
		}
		for i := range f.certs {
			if !f.certs[i].IsDefault && slices.Contains(certIdentifiers, f.certs[i].CertificateID) {
				f.certs[i].Status = "Diassociating"
				f.dissociatePending[f.certs[i].CertificateID] = f.dissociateDelayPolls
			}
		}
	} else {
		kept := f.certs[:0]
		for _, cert := range f.certs {
			if !slices.Contains(certIdentifiers, cert.CertificateID) || cert.IsDefault {
				kept = append(kept, cert)
			}
		}
		f.certs = kept
	}
	f.dissociated = append(f.dissociated, certIdentifiers...)
	return nil
}

func (f *fakeALB) hasCert(id string) bool {
	for _, cert := range f.certs {
		if cert.CertificateID == id {
			return true
		}
	}
	return false
}

func (f *fakeALB) defaultCert() string {
	for _, cert := range f.certs {
		if cert.IsDefault {
			return cert.CertificateID
		}
	}
	return ""
}

func newFakeALB(defaultCert string, additional ...string) *fakeALB {
	f := &fakeALB{certs: []ListenerCertificate{{CertificateID: defaultCert, IsDefault: true, Status: "Associated"}}}
	for _, id := range additional {
		if id != "" {
			f.certs = append(f.certs, ListenerCertificate{CertificateID: id, Status: "Associated"})
		}
	}
	return f
}

func newTestManagerWithDeployer(t *testing.T, issuer certificateIssuer, certs sslCertStore, alb sslALB, targets []SSLCertTarget, modify ...func(*SSLConfig)) (*sslManager, *aliyunALBDeployer) {
	t.Helper()
	cfg := SSLConfig{
		DataDir:      t.TempDir(),
		Certificates: targets,
	}
	for _, fn := range modify {
		if fn != nil {
			fn(&cfg)
		}
	}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	deployer := newAliyunALBDeployer(certs, alb, log)
	m := newSSLManager(cfg, log, issuer,
		func(SSLCertTarget) (dnsProvider, error) { return &fakeDNS{}, nil },
		func(SSLCertTarget) (certificateDeployer, error) { return deployer, nil })
	m.now = func() time.Time { return testNow }
	deployer.now = m.now
	return m, deployer
}

func newTestManager(t *testing.T, issuer certificateIssuer, certs sslCertStore, alb sslALB, targets []SSLCertTarget, modify ...func(*SSLConfig)) *sslManager {
	t.Helper()
	m, _ := newTestManagerWithDeployer(t, issuer, certs, alb, targets, modify...)
	return m
}

func stateFor(domains []string, certID string, notAfter time.Time) sslCertState {
	return sslCertState{
		Domains:        append([]string(nil), domains...),
		CertIdentifier: certID,
		NotAfter:       notAfter,
		IssuedAt:       testNow.Add(-24 * time.Hour),
	}
}

func mustSaveState(t *testing.T, m *sslManager, states map[string]sslCertState) {
	t.Helper()
	if err := saveSSLState(m.statePath(), sslStateFile{Version: 2, Certificates: states}); err != nil {
		t.Fatalf("saveSSLState: %v", err)
	}
}

func mustLoadState(t *testing.T, m *sslManager) *sslStateFile {
	t.Helper()
	st, err := loadSSLState(m.statePath())
	if err != nil || st == nil {
		t.Fatalf("loadSSLState = %#v, %v", st, err)
	}
	return st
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

	want := sslStateFile{
		Version: 2,
		Certificates: map[string]sslCertState{
			"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
		},
	}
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

	oldV1 := `{"domain":"guizhouxinfu.com","domains":["guizhouxinfu.com","www.guizhouxinfu.com"],"cert_identifier":"111-cn-hangzhou","not_after":"2027-03-27T08:54:03Z","issued_at":"2026-12-27T09:52:36Z"}`
	if err := os.WriteFile(path, []byte(oldV1), 0o600); err != nil {
		t.Fatalf("write old state: %v", err)
	}
	if st, err := loadSSLState(path); err != nil || st != nil {
		t.Fatalf("old v1 state = %#v, %v; want nil, nil", st, err)
	}
}

func TestCertTargetIdentity(t *testing.T) {
	target := defaultTarget()
	if got := target.ID(); got != "guizhouxinfu/website" {
		t.Fatalf("ID() = %q, want guizhouxinfu/website", got)
	}
	if got := target.CASPrefix(); got != "guizhouxinfu-website" {
		t.Fatalf("CASPrefix() = %q, want guizhouxinfu-website", got)
	}
}

func TestEnsureIgnoresLegacyBareStateKey(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"555-cn-hangzhou"}}
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
	})
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/1", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	st := mustLoadState(t, m)
	if got := st.Certificates["guizhouxinfu/website"]; got.CertIdentifier != "555-cn-hangzhou" {
		t.Fatalf("new composite state = %#v", st.Certificates)
	}
	if got := st.Certificates["website"]; got.CertIdentifier != "111-cn-hangzhou" {
		t.Fatalf("legacy bare state should not be overwritten: %#v", st.Certificates)
	}
}

func TestEnsureNoopWhenValid(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 0 || certs.calls.Load() != 0 || alb.updateCalls.Load() != 0 || alb.associateCalls.Load() != 0 || alb.dissociateCalls.Load() != 0 {
		t.Fatalf("unexpected calls issuer=%d upload=%d update=%d associate=%d dissociate=%d",
			issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load(), alb.associateCalls.Load(), alb.dissociateCalls.Load())
	}
	if alb.listCalls.Load() != 1 {
		t.Fatalf("list calls = %d, want 1", alb.listCalls.Load())
	}
}

func TestEnsureRenewsWhenNearingExpiry(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT-PEM", KeyPEM: "KEY-PEM", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"222-cn-hangzhou"}}
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/1", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	if issuer.zone != testZone {
		t.Fatalf("issuer zone = %q, want %q", issuer.zone, testZone)
	}
	if !reflect.DeepEqual(issuer.domains, defaultTarget().Domains) {
		t.Fatalf("issuer domains = %v", issuer.domains)
	}
	if len(certs.names) != 1 || certs.names[0] != "guizhouxinfu-website-20261227T090000Z" || certs.certPEM != "CERT-PEM" || certs.keyPEM != "KEY-PEM" {
		t.Fatalf("upload args = %#v pem=%q key=%q", certs.names, certs.certPEM, certs.keyPEM)
	}
	if alb.updatedCert != "222-cn-hangzhou" || alb.listenerID != "lsn-test" {
		t.Fatalf("alb update = %q listener=%q", alb.updatedCert, alb.listenerID)
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/website"]
	if st.Version != 2 || got.CertIdentifier != "222-cn-hangzhou" || !got.NotAfter.Equal(newNotAfter) || !reflect.DeepEqual(got.Domains, defaultTarget().Domains) {
		t.Fatalf("state = %#v", st)
	}
}

func TestEnsureFirstIssueWithLocalDeployer(t *testing.T) {
	dataDir := t.TempDir()
	target := localTestTarget()
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "LOCAL-CERT", KeyPEM: "LOCAL-KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{}
	alb := &fakeALB{}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	deployer := newLocalDeployer(dataDir)
	cfg := SSLConfig{DataDir: dataDir, Certificates: []SSLCertTarget{target}}
	m := newSSLManager(cfg, log, issuer,
		func(SSLCertTarget) (dnsProvider, error) { return &fakeDNS{}, nil },
		func(SSLCertTarget) (certificateDeployer, error) { return deployer, nil })
	m.now = func() time.Time { return testNow }

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 0 || alb.listCalls.Load() != 0 || alb.updateCalls.Load() != 0 {
		t.Fatalf("calls issuer=%d certs=%d alb=%d/%d", issuer.calls.Load(), certs.calls.Load(), alb.listCalls.Load(), alb.updateCalls.Load())
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/local"]
	wantID := localCertFingerprint("LOCAL-CERT")
	if got.CertIdentifier != wantID || got.PreviousCertIdentifier != "" {
		t.Fatalf("state = %#v, want cert_identifier %q", got, wantID)
	}
	if err := deployer.Validate(context.Background(), target, wantID); err != nil {
		t.Fatalf("local cert files invalid: %v", err)
	}
}

func TestEnsureCorruptStateReissues(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"444-cn-hangzhou"}}
	alb := newFakeALB("444-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	if err := os.WriteFile(m.statePath(), []byte("{bad"), 0o600); err != nil {
		t.Fatalf("write corrupt state: %v", err)
	}

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 {
		t.Fatalf("issuer calls = %d, want 1", issuer.calls.Load())
	}
	st := mustLoadState(t, m)
	if st.Certificates["guizhouxinfu/website"].CertIdentifier != "444-cn-hangzhou" {
		t.Fatalf("state = %#v", st)
	}
}

func TestEnsureOldV1StateTreatedAsNoState(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"new-cn-hangzhou"}}
	alb := newFakeALB("old-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	oldV1 := `{"domain":"guizhouxinfu.com","domains":["guizhouxinfu.com","www.guizhouxinfu.com"],"cert_identifier":"old-cn-hangzhou","not_after":"2027-03-27T08:54:03Z","issued_at":"2026-12-27T09:52:36Z"}`
	if err := os.WriteFile(m.statePath(), []byte(oldV1), 0o600); err != nil {
		t.Fatalf("write old state: %v", err)
	}

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 {
		t.Fatalf("issuer calls = %d, want 1", issuer.calls.Load())
	}
	st := mustLoadState(t, m)
	if st.Version != 2 || st.Certificates["guizhouxinfu/website"].CertIdentifier != "new-cn-hangzhou" {
		t.Fatalf("state = %#v", st)
	}
}

func TestEnsureDomainMismatchReissues(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"555-cn-hangzhou"}}
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor([]string{"guizhouxinfu.com"}, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 {
		t.Fatalf("issuer calls = %d, want 1", issuer.calls.Load())
	}
}

func TestEnsureSyncsDefaultWhenCertMismatch(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := newFakeALB("old-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
	})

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
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})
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

func TestEnsureUploadFailureKeepsState(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{err: errors.New("cas down")}
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})
	before, err := os.ReadFile(m.statePath())
	if err != nil {
		t.Fatalf("read state before: %v", err)
	}

	err = m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "上传证书到 CAS") {
		t.Fatalf("ensure error = %v, want 上传证书到 CAS", err)
	}
	after, err := os.ReadFile(m.statePath())
	if err != nil {
		t.Fatalf("read state after: %v", err)
	}
	if string(after) != string(before) {
		t.Fatalf("state changed on upload failure")
	}
	if alb.updateCalls.Load() != 0 {
		t.Fatalf("alb update calls = %d, want 0", alb.updateCalls.Load())
	}
}

func TestEnsurePersistsStateWhenALBUpdateFails(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"222-cn-hangzhou"}}
	alb := newFakeALB("111-cn-hangzhou")
	alb.updateErr = errors.New("alb fail")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "更新 ALB 默认证书") {
		t.Fatalf("ensure error = %v, want 更新 ALB 默认证书", err)
	}
	st := mustLoadState(t, m)
	if st.Certificates["guizhouxinfu/website"].CertIdentifier != "222-cn-hangzhou" {
		t.Fatalf("state after failed ALB update = %#v", st)
	}

	alb.updateErr = nil
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("second ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 2 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/2", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	if alb.defaultCert() != "222-cn-hangzhou" {
		t.Fatalf("alb default = %q", alb.defaultCert())
	}
}

func TestEnsureMultipleTargetsIndependent(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	website := defaultTarget()
	api := apiTarget()
	issuer := &fakeIssuer{
		cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow},
		errByJoin: map[string]error{
			strings.Join(website.Domains, ","): errors.New("website issue failed"),
		},
	}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("web-old-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{website, api})

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "website") {
		t.Fatalf("ensure error = %v, want website error", err)
	}
	if issuer.calls.Load() != 2 || certs.calls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d, want 2/1", issuer.calls.Load(), certs.calls.Load())
	}
	st := mustLoadState(t, m)
	if _, ok := st.Certificates["guizhouxinfu/website"]; ok {
		t.Fatalf("website state should not exist: %#v", st)
	}
	if st.Certificates["guizhouxinfu/api"].CertIdentifier != "api-new-cn-hangzhou" {
		t.Fatalf("api state = %#v", st)
	}
	if alb.defaultCert() != "web-old-cn-hangzhou" || !alb.hasCert("api-new-cn-hangzhou") {
		t.Fatalf("alb certs = %#v", alb.certs)
	}
}

func TestEnsureDefaultAndAdditionalSyncOrder(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"web-new-cn-hangzhou", "api-new-cn-hangzhou"}}
	alb := newFakeALB("web-old-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{apiTarget(), defaultTarget()})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	wantCalls := []string{"update:web-new-cn-hangzhou", "associate:api-new-cn-hangzhou"}
	if !reflect.DeepEqual(alb.calls, wantCalls) {
		t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
	}
	if alb.defaultCert() != "web-new-cn-hangzhou" || !alb.hasCert("api-new-cn-hangzhou") {
		t.Fatalf("alb certs = %#v", alb.certs)
	}
}

func TestAdditionalCertRenewalAssociatesBeforeDissociates(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("web-cn-hangzhou", "api-old-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-old-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	wantCalls := []string{"associate:api-new-cn-hangzhou", "dissociate:api-old-cn-hangzhou"}
	if !reflect.DeepEqual(alb.calls, wantCalls) {
		t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/api"]
	if got.CertIdentifier != "api-new-cn-hangzhou" || got.PreviousCertIdentifier != "" {
		t.Fatalf("api state = %#v", got)
	}
	if !alb.hasCert("api-new-cn-hangzhou") || alb.hasCert("api-old-cn-hangzhou") || alb.defaultCert() != "web-cn-hangzhou" {
		t.Fatalf("alb certs = %#v", alb.certs)
	}
}

func TestAdditionalCertAssociateFailureRetriesCleanup(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("web-cn-hangzhou", "api-old-cn-hangzhou")
	alb.associateErr = errors.New("assoc fail")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-old-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "绑定 ALB 扩展证书") {
		t.Fatalf("ensure error = %v, want 绑定 ALB 扩展证书", err)
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/api"]
	if got.CertIdentifier != "api-new-cn-hangzhou" || got.PreviousCertIdentifier != "api-old-cn-hangzhou" {
		t.Fatalf("api state after failed associate = %#v", got)
	}
	if alb.dissociateCalls.Load() != 0 {
		t.Fatalf("dissociate calls = %d, want 0", alb.dissociateCalls.Load())
	}

	alb.associateErr = nil
	alb.calls = nil
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("second ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d, want 1/1", issuer.calls.Load(), certs.calls.Load())
	}
	wantCalls := []string{"associate:api-new-cn-hangzhou", "dissociate:api-old-cn-hangzhou"}
	if !reflect.DeepEqual(alb.calls, wantCalls) {
		t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
	}
	st = mustLoadState(t, m)
	if st.Certificates["guizhouxinfu/api"].PreviousCertIdentifier != "" {
		t.Fatalf("previous cert not cleared: %#v", st.Certificates["guizhouxinfu/api"])
	}
}

func TestAdditionalCertNeverDissociatesProtected(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("api-old-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-old-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	wantCalls := []string{"associate:api-new-cn-hangzhou"}
	if !reflect.DeepEqual(alb.calls, wantCalls) {
		t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
	}
	if alb.defaultCert() != "api-old-cn-hangzhou" || !alb.hasCert("api-old-cn-hangzhou") {
		t.Fatalf("protected cert removed: %#v", alb.certs)
	}
}

func TestAdditionalCertAssociateWhenNotBound(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := newFakeALB("web-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-1-cn-hangzhou", testNow.Add(60*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 0 || certs.calls.Load() != 0 || alb.updateCalls.Load() != 0 || alb.associateCalls.Load() != 1 || alb.dissociateCalls.Load() != 0 {
		t.Fatalf("unexpected calls")
	}
	wantCalls := []string{"associate:api-1-cn-hangzhou"}
	if !reflect.DeepEqual(alb.calls, wantCalls) {
		t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
	}
}

func TestEnsureHandlesEmptyListenerCertificates(t *testing.T) {
	t.Run("default", func(t *testing.T) {
		issuer := &fakeIssuer{}
		certs := &fakeCertStore{}
		alb := &fakeALB{}
		m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
		mustSaveState(t, m, map[string]sslCertState{
			"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
		})
		if err := m.ensure(context.Background()); err != nil {
			t.Fatalf("ensure: %v", err)
		}
		wantCalls := []string{"update:111-cn-hangzhou"}
		if !reflect.DeepEqual(alb.calls, wantCalls) {
			t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
		}
	})
	t.Run("additional", func(t *testing.T) {
		issuer := &fakeIssuer{}
		certs := &fakeCertStore{}
		alb := &fakeALB{}
		m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
		mustSaveState(t, m, map[string]sslCertState{
			"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-1-cn-hangzhou", testNow.Add(60*24*time.Hour)),
		})
		if err := m.ensure(context.Background()); err != nil {
			t.Fatalf("ensure: %v", err)
		}
		wantCalls := []string{"associate:api-1-cn-hangzhou"}
		if !reflect.DeepEqual(alb.calls, wantCalls) {
			t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
		}
	})
}

func TestAdditionalCertWaitsForAsyncAssociateBeforeDissociate(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("web-cn-hangzhou", "api-old-cn-hangzhou")
	alb.associateDelayPolls = 1
	alb.dissociateDelayPolls = 1
	m, deployer := newTestManagerWithDeployer(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	deployer.albPollInterval = time.Millisecond
	deployer.albSyncTimeout = 200 * time.Millisecond
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-old-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	wantCalls := []string{"associate:api-new-cn-hangzhou", "dissociate:api-old-cn-hangzhou"}
	if !reflect.DeepEqual(alb.calls, wantCalls) {
		t.Fatalf("alb calls = %#v, want %#v", alb.calls, wantCalls)
	}
	if alb.listCalls.Load() < 5 {
		t.Fatalf("list calls = %d, want polling across async states", alb.listCalls.Load())
	}
	if !alb.hasCert("api-new-cn-hangzhou") || alb.hasCert("api-old-cn-hangzhou") {
		t.Fatalf("alb certs = %#v", alb.certs)
	}
	for _, cert := range alb.certs {
		if cert.CertificateID == "api-new-cn-hangzhou" && cert.Status != "Associated" {
			t.Fatalf("new cert status = %q, want Associated", cert.Status)
		}
	}
	st := mustLoadState(t, m)
	if st.Certificates["guizhouxinfu/api"].PreviousCertIdentifier != "" {
		t.Fatalf("previous cert not cleared: %#v", st.Certificates["guizhouxinfu/api"])
	}
}

func TestAdditionalCertAssociateWaitTimeoutKeepsPrevious(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("web-cn-hangzhou", "api-old-cn-hangzhou")
	alb.associateDelayPolls = 1000
	m, deployer := newTestManagerWithDeployer(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	deployer.albPollInterval = time.Millisecond
	deployer.albSyncTimeout = 20 * time.Millisecond
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-old-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "等待 ALB 扩展证书生效") {
		t.Fatalf("ensure error = %v, want 等待 ALB 扩展证书生效", err)
	}
	if alb.dissociateCalls.Load() != 0 {
		t.Fatalf("dissociate calls = %d, want 0", alb.dissociateCalls.Load())
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/api"]
	if got.CertIdentifier != "api-new-cn-hangzhou" || got.PreviousCertIdentifier != "api-old-cn-hangzhou" {
		t.Fatalf("api state = %#v", got)
	}
	if !alb.hasCert("api-old-cn-hangzhou") {
		t.Fatalf("old cert should remain bound: %#v", alb.certs)
	}
}

func TestAdditionalCertDissociateWaitTimeoutRetainsPreviousForRetry(t *testing.T) {
	newNotAfter := testNow.Add(90 * 24 * time.Hour)
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: newNotAfter, IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"api-new-cn-hangzhou"}}
	alb := newFakeALB("web-cn-hangzhou", "api-old-cn-hangzhou")
	alb.dissociateDelayPolls = 1000
	m, deployer := newTestManagerWithDeployer(t, issuer, certs, alb, []SSLCertTarget{apiTarget()})
	deployer.albPollInterval = time.Millisecond
	deployer.albSyncTimeout = 20 * time.Millisecond
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/api": stateFor(apiTarget().Domains, "api-old-cn-hangzhou", testNow.Add(10*24*time.Hour)),
	})

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "等待 ALB 旧扩展证书解绑") {
		t.Fatalf("ensure error = %v, want 等待 ALB 旧扩展证书解绑", err)
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/api"]
	if got.CertIdentifier != "api-new-cn-hangzhou" || got.PreviousCertIdentifier != "api-old-cn-hangzhou" {
		t.Fatalf("api state after dissociate timeout = %#v", got)
	}
	if !alb.hasCert("api-old-cn-hangzhou") {
		t.Fatalf("old cert should remain until dissociate confirmed: %#v", alb.certs)
	}

	alb.dissociateDelayPolls = 0
	alb.dissociatePending = nil
	for i := range alb.certs {
		if alb.certs[i].CertificateID == "api-old-cn-hangzhou" {
			alb.certs[i].Status = "Associated"
		}
	}
	alb.calls = nil
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("second ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d, want 1/1", issuer.calls.Load(), certs.calls.Load())
	}
	if !reflect.DeepEqual(alb.calls, []string{"dissociate:api-old-cn-hangzhou"}) {
		t.Fatalf("second alb calls = %#v", alb.calls)
	}
	st = mustLoadState(t, m)
	if st.Certificates["guizhouxinfu/api"].PreviousCertIdentifier != "" {
		t.Fatalf("previous cert not cleared: %#v", st.Certificates["guizhouxinfu/api"])
	}
	if alb.hasCert("api-old-cn-hangzhou") || !alb.hasCert("api-new-cn-hangzhou") {
		t.Fatalf("alb certs = %#v", alb.certs)
	}
}

type fakeMultiALB struct {
	mu          sync.Mutex
	listeners   map[string][]ListenerCertificate
	listCalls   map[string]int
	updated     map[string]string
	associates  []string
	dissociates []string
}

func newFakeMultiALB(defaults map[string]string) *fakeMultiALB {
	f := &fakeMultiALB{listeners: map[string][]ListenerCertificate{}, listCalls: map[string]int{}, updated: map[string]string{}}
	for listener, certID := range defaults {
		f.listeners[listener] = []ListenerCertificate{{CertificateID: certID, IsDefault: true, Status: "Associated"}}
	}
	return f
}

func (f *fakeMultiALB) ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.listCalls[listenerID]++
	return append([]ListenerCertificate(nil), f.listeners[listenerID]...), nil
}

func (f *fakeMultiALB) UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.updated[listenerID] = certIdentifier
	f.listeners[listenerID] = []ListenerCertificate{{CertificateID: certIdentifier, IsDefault: true, Status: "Associated"}}
	return nil
}

func (f *fakeMultiALB) AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	for _, id := range certIdentifiers {
		f.associates = append(f.associates, listenerID+":"+id)
		f.listeners[listenerID] = append(f.listeners[listenerID], ListenerCertificate{CertificateID: id, Status: "Associated"})
	}
	return nil
}

func (f *fakeMultiALB) DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	for _, id := range certIdentifiers {
		f.dissociates = append(f.dissociates, listenerID+":"+id)
	}
	return nil
}

func TestManagerMultipleALBListenersIndependent(t *testing.T) {
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"cert-one", "cert-two"}}
	alb := newFakeMultiALB(map[string]string{"lsn-test": "old-one", "lsn-two": "old-two"})
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	deployer := newAliyunALBDeployer(certs, alb, log)
	deployer.now = func() time.Time { return testNow }
	targetOne := defaultTarget()
	targetTwo := defaultTarget()
	targetTwo.SiteID = "siteb"
	targetTwo.Name = "two"
	targetTwo.Domains = []string{"two.example.com"}
	targetTwo.Deploy.ListenerID = "lsn-two"
	cfg := SSLConfig{DataDir: t.TempDir(), Certificates: []SSLCertTarget{targetOne, targetTwo}}
	m := newSSLManager(cfg, log, issuer,
		func(SSLCertTarget) (dnsProvider, error) { return &fakeDNS{}, nil },
		func(SSLCertTarget) (certificateDeployer, error) { return deployer, nil })
	m.now = func() time.Time { return testNow }

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if alb.updated["lsn-test"] != "cert-one" || alb.updated["lsn-two"] != "cert-two" {
		t.Fatalf("updated = %#v", alb.updated)
	}
	for listener, want := range map[string]string{"lsn-test": "cert-one", "lsn-two": "cert-two"} {
		if alb.listCalls[listener] == 0 {
			t.Fatalf("listener %s was not queried", listener)
		}
		cert, ok := findListenerCert(alb.listeners[listener], want)
		if !ok || !cert.IsDefault {
			t.Fatalf("listener %s certs = %#v", listener, alb.listeners[listener])
		}
	}
}

func TestManagerSelectsProviderAndDeployerPerTarget(t *testing.T) {
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"alias-cert"}}
	alb := newFakeALB("old-cert")
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	aliyunDeployer := newAliyunALBDeployer(certs, alb, log)
	aliyunDeployer.now = func() time.Time { return testNow }
	dataDir := t.TempDir()
	localDeployer := newLocalDeployer(dataDir)
	aliDNSP := &fakeDNS{}
	dnspodDNS := &fakeDNS{}
	targetALB := defaultTarget()
	targetLocal := localTestTarget()
	cfg := SSLConfig{DataDir: dataDir, Certificates: []SSLCertTarget{targetALB, targetLocal}}
	m := newSSLManager(cfg, log, issuer,
		func(target SSLCertTarget) (dnsProvider, error) {
			if target.DNS.Type == "aliyun" {
				return aliDNSP, nil
			}
			return dnspodDNS, nil
		},
		func(target SSLCertTarget) (certificateDeployer, error) {
			if target.Deploy.Driver == "aliyun-alb" {
				return aliyunDeployer, nil
			}
			return localDeployer, nil
		})
	m.now = func() time.Time { return testNow }

	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if len(issuer.dnsCalls) != 2 || issuer.dnsCalls[0] != aliDNSP || issuer.dnsCalls[1] != dnspodDNS {
		t.Fatalf("dnsCalls = %#v", issuer.dnsCalls)
	}
	if len(certs.names) != 1 || certs.names[0] != "guizhouxinfu-website-20261227T090000Z" {
		t.Fatalf("CAS uploads = %#v", certs.names)
	}
	if alb.updatedCert != "alias-cert" || alb.listenerID != "lsn-test" {
		t.Fatalf("ALB update = %q listener=%q", alb.updatedCert, alb.listenerID)
	}
	st := mustLoadState(t, m)
	localID := localCertFingerprint("CERT")
	if got := st.Certificates["guizhouxinfu/local"]; got.CertIdentifier != localID {
		t.Fatalf("local state = %#v, want %q", got, localID)
	}
	if err := localDeployer.Validate(context.Background(), targetLocal, localID); err != nil {
		t.Fatalf("local files invalid: %v", err)
	}
}

func TestManagerMissingCredsIsolatedPerTarget(t *testing.T) {
	cert := IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}
	issuer := &fakeIssuer{cert: cert}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	env := map[string]string{
		"TENCENTCLOUD_SECRET_ID":  "id",
		"TENCENTCLOUD_SECRET_KEY": "secret",
	}
	getenv := func(key string) string { return env[key] }
	dataDir := t.TempDir()
	targetALB := defaultTarget()
	targetLocal := localTestTarget()
	cfg := SSLConfig{DataDir: dataDir, Certificates: []SSLCertTarget{targetALB, targetLocal}}
	m := newSSLManager(cfg, log, issuer, newDNSProviderResolver(getenv), newDeployerResolver(dataDir, getenv, log))
	m.now = func() time.Time { return testNow }

	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "guizhouxinfu/website") || !strings.Contains(err.Error(), "ALIBABA_CLOUD_ACCESS_KEY_ID") {
		t.Fatalf("ensure error = %v", err)
	}
	st := mustLoadState(t, m)
	if _, ok := st.Certificates["guizhouxinfu/website"]; ok {
		t.Fatalf("aliyun target should not be saved: %#v", st.Certificates)
	}
	if got := st.Certificates["guizhouxinfu/local"]; got.CertIdentifier != localCertFingerprint("CERT") {
		t.Fatalf("local target should succeed independently: %#v", st.Certificates)
	}
}

func TestManagerLocalMissingFilesReissues(t *testing.T) {
	target := localTestTarget()
	dataDir := t.TempDir()
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	deployer := newLocalDeployer(dataDir)
	cfg := SSLConfig{DataDir: dataDir, Certificates: []SSLCertTarget{target}}
	m := newSSLManager(cfg, log, issuer,
		func(SSLCertTarget) (dnsProvider, error) { return &fakeDNS{}, nil },
		func(SSLCertTarget) (certificateDeployer, error) { return deployer, nil })
	m.now = func() time.Time { return testNow }
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("first ensure: %v", err)
	}
	if issuer.calls.Load() != 1 {
		t.Fatalf("issuer calls = %d, want 1", issuer.calls.Load())
	}
	certPath := filepath.Join(dataDir, "certs", "guizhouxinfu", "local", "fullchain.pem")
	if err := os.Remove(certPath); err != nil {
		t.Fatal(err)
	}
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("second ensure: %v", err)
	}
	if issuer.calls.Load() != 2 {
		t.Fatalf("issuer calls = %d, want 2 after missing local cert", issuer.calls.Load())
	}
	if err := deployer.Validate(context.Background(), target, localCertFingerprint("CERT")); err != nil {
		t.Fatalf("local cert not restored: %v", err)
	}
}

func TestManagerMigratesLocalStateToAliyunALB(t *testing.T) {
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "NEW-CERT", KeyPEM: "NEW-KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"alb-new"}}
	alb := newFakeALB("alb-old")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": {
			Domains:        defaultTarget().Domains,
			CertIdentifier: "local:deadbeef",
			NotAfter:       testNow.Add(60 * 24 * time.Hour),
			IssuedAt:       testNow.Add(-24 * time.Hour),
			DeployDriver:   "local",
		},
	})
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/1", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	st := mustLoadState(t, m)
	got := st.Certificates["guizhouxinfu/website"]
	if got.CertIdentifier != "alb-new" || got.DeployDriver != "aliyun-alb" || got.DeployRegion != "cn-hangzhou" {
		t.Fatalf("state = %#v", got)
	}
}

func TestManagerRegionChangeReissues(t *testing.T) {
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "NEW-CERT", KeyPEM: "NEW-KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}}
	certs := &fakeCertStore{certIDs: []string{"beijing-cert"}}
	alb := newFakeALB("hangzhou-cert")
	target := defaultTarget()
	target.Deploy.Region = "cn-beijing"
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{target})
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": {
			Domains:        target.Domains,
			CertIdentifier: "hangzhou-cert",
			NotAfter:       testNow.Add(60 * 24 * time.Hour),
			IssuedAt:       testNow.Add(-24 * time.Hour),
			DeployDriver:   "aliyun-alb",
			DeployRegion:   "cn-hangzhou",
		},
	})
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("ensure: %v", err)
	}
	if issuer.calls.Load() != 1 || certs.calls.Load() != 1 || alb.updateCalls.Load() != 1 {
		t.Fatalf("calls issuer=%d upload=%d update=%d, want 1/1/1", issuer.calls.Load(), certs.calls.Load(), alb.updateCalls.Load())
	}
	st := mustLoadState(t, m)
	if got := st.Certificates["guizhouxinfu/website"]; got.CertIdentifier != "beijing-cert" || got.DeployRegion != "cn-beijing" {
		t.Fatalf("state = %#v", got)
	}
}

func TestManagerMissingDNSPodCredsIsolated(t *testing.T) {
	cert := IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}
	issuer := &fakeIssuer{cert: cert}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	env := map[string]string{
		"ALIBABA_CLOUD_ACCESS_KEY_ID":     "id",
		"ALIBABA_CLOUD_ACCESS_KEY_SECRET": "secret",
	}
	getenv := func(key string) string { return env[key] }
	dataDir := t.TempDir()
	targetDNSPod := SSLCertTarget{
		SiteID:  "sitea",
		Name:    "dnspod",
		Domains: []string{"dnspod.example.com"},
		DNSZone: "example.com",
		DNS:     SSLCertDNS{Type: "dnspod"},
		Deploy:  SSLCertDeploy{Driver: "local"},
	}
	targetAliyun := SSLCertTarget{
		SiteID:  "siteb",
		Name:    "aliyun",
		Domains: []string{"aliyun.example.com"},
		DNSZone: "example.com",
		DNS:     SSLCertDNS{Type: "aliyun"},
		Deploy:  SSLCertDeploy{Driver: "local"},
	}
	cfg := SSLConfig{DataDir: dataDir, Certificates: []SSLCertTarget{targetDNSPod, targetAliyun}}
	m := newSSLManager(cfg, log, issuer, newDNSProviderResolver(getenv), newDeployerResolver(dataDir, getenv, log))
	m.now = func() time.Time { return testNow }
	err := m.ensure(context.Background())
	if err == nil || !strings.Contains(err.Error(), "sitea/dnspod") || !strings.Contains(err.Error(), "TENCENTCLOUD_SECRET_ID") {
		t.Fatalf("ensure error = %v", err)
	}
	st := mustLoadState(t, m)
	if _, ok := st.Certificates["sitea/dnspod"]; ok {
		t.Fatalf("dnspod target should not have state: %#v", st.Certificates)
	}
	if got := st.Certificates["siteb/aliyun"]; got.CertIdentifier != localCertFingerprint("CERT") {
		t.Fatalf("aliyun target should succeed independently: %#v", st.Certificates)
	}
}

func TestManagerLocalProvisionFailureKeepsOldState(t *testing.T) {
	target := localTestTarget()
	dataDir := t.TempDir()
	issuer := &fakeIssuer{cert: IssuedCertificate{CertPEM: "OLD-CERT", KeyPEM: "OLD-KEY", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}}
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	deployer := newLocalDeployer(dataDir)
	cfg := SSLConfig{DataDir: dataDir, Certificates: []SSLCertTarget{target}}
	m := newSSLManager(cfg, log, issuer,
		func(SSLCertTarget) (dnsProvider, error) { return &fakeDNS{}, nil },
		func(SSLCertTarget) (certificateDeployer, error) { return deployer, nil })
	m.now = func() time.Time { return testNow }
	if err := m.ensure(context.Background()); err != nil {
		t.Fatalf("seed ensure: %v", err)
	}
	oldState := mustLoadState(t, m).Certificates[target.ID()]
	// Force re-issuance by expiring the old state; old certificate pair remains on disk.
	expired := oldState
	expired.NotAfter = testNow.Add(-time.Hour)
	mustSaveState(t, m, map[string]sslCertState{target.ID(): expired})
	deployer.renameFile = func(oldPath, newPath string) error {
		if strings.Contains(filepath.Base(oldPath), ".cert-privkey-") && strings.HasSuffix(newPath, "privkey.pem") {
			return os.ErrPermission
		}
		return os.Rename(oldPath, newPath)
	}
	if err := m.ensure(context.Background()); err == nil {
		t.Fatal("expected provision failure")
	}
	st := mustLoadState(t, m)
	got := st.Certificates[target.ID()]
	if got.CertIdentifier != oldState.CertIdentifier || !got.NotAfter.Equal(expired.NotAfter) {
		t.Fatalf("failed provision changed state: %#v", got)
	}
	if err := deployer.Validate(context.Background(), target, oldState.CertIdentifier); err != nil {
		t.Fatalf("old local pair not preserved: %v", err)
	}
}

func TestRunStopsOnContextCancel(t *testing.T) {
	issuer := &fakeIssuer{}
	certs := &fakeCertStore{}
	alb := newFakeALB("111-cn-hangzhou")
	m := newTestManager(t, issuer, certs, alb, []SSLCertTarget{defaultTarget()})
	m.checkInterval = 10 * time.Millisecond
	mustSaveState(t, m, map[string]sslCertState{
		"guizhouxinfu/website": stateFor(defaultTarget().Domains, "111-cn-hangzhou", testNow.Add(60*24*time.Hour)),
	})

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
