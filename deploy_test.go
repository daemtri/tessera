package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"io"
	"log/slog"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"
)

func localTestTarget() SSLCertTarget {
	return SSLCertTarget{
		SiteID:      "guizhouxinfu",
		Name:        "local",
		Domains:     []string{"local.example.com"},
		DNSZone:     "example.com",
		DNSProvider: "dnspod",
		Deploy:      SSLCertDeploy{Driver: "local"},
	}
}

func TestLocalDeployerProvisionValidate(t *testing.T) {
	dataDir := t.TempDir()
	d := newLocalDeployer(dataDir)
	target := localTestTarget()
	issued := IssuedCertificate{
		CertPEM:  "CERT-PEM-V1\n",
		KeyPEM:   "KEY-PEM-V1\n",
		NotAfter: testNow.Add(90 * 24 * time.Hour),
		IssuedAt: testNow,
	}
	ctx := context.Background()
	id, err := d.Provision(ctx, target, issued)
	if err != nil {
		t.Fatalf("Provision: %v", err)
	}
	sum := sha256.Sum256([]byte(issued.CertPEM))
	wantID := "local:" + hex.EncodeToString(sum[:])
	if id != wantID {
		t.Fatalf("Provision id = %q, want %q", id, wantID)
	}
	dir := filepath.Join(dataDir, "certs", "guizhouxinfu", "local")
	certPath := filepath.Join(dir, "fullchain.pem")
	keyPath := filepath.Join(dir, "privkey.pem")
	if got := readFile(t, certPath); got != issued.CertPEM {
		t.Fatalf("fullchain = %q", got)
	}
	if got := readFile(t, keyPath); got != issued.KeyPEM {
		t.Fatalf("privkey = %q", got)
	}
	if runtime.GOOS != "windows" {
		certInfo, err := os.Stat(certPath)
		if err != nil {
			t.Fatal(err)
		}
		keyInfo, err := os.Stat(keyPath)
		if err != nil {
			t.Fatal(err)
		}
		if certInfo.Mode().Perm() != 0o644 || keyInfo.Mode().Perm() != 0o600 {
			t.Fatalf("modes cert=%o key=%o, want 644/600", certInfo.Mode().Perm(), keyInfo.Mode().Perm())
		}
	}
	if err := d.Validate(ctx, target, id); err != nil {
		t.Fatalf("Validate: %v", err)
	}
	if err := d.Sync(ctx, target, id, "", nil); err != nil {
		t.Fatalf("Sync: %v", err)
	}

	// Re-provision with a new certificate atomically replaces files and clears temp files.
	issued2 := IssuedCertificate{CertPEM: "CERT-PEM-V2\n", KeyPEM: "KEY-PEM-V2\n"}
	id2, err := d.Provision(ctx, target, issued2)
	if err != nil || id2 == id {
		t.Fatalf("second Provision id=%q err=%v", id2, err)
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if entry.Name() != "fullchain.pem" && entry.Name() != "privkey.pem" {
			t.Fatalf("unexpected temp file left: %s", entry.Name())
		}
	}
	if err := d.Validate(ctx, target, id); err == nil {
		t.Fatal("old fingerprint should fail validation after replacement")
	}
	if err := d.Validate(ctx, target, id2); err != nil {
		t.Fatalf("Validate new: %v", err)
	}

	// Tampered cert file fails validation.
	if err := os.WriteFile(certPath, []byte("TAMPERED"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := d.Validate(ctx, target, id2); err == nil {
		t.Fatal("expected validation error for tampered cert")
	}
	// Restore cert, remove key -> validation error.
	if err := os.WriteFile(certPath, []byte(issued2.CertPEM), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(keyPath); err != nil {
		t.Fatal(err)
	}
	if err := d.Validate(ctx, target, id2); err == nil {
		t.Fatal("expected validation error for missing key")
	}
}

func TestLocalDeployerProvisionFailurePreservesOldPair(t *testing.T) {
	dataDir := t.TempDir()
	d := newLocalDeployer(dataDir)
	target := localTestTarget()
	ctx := context.Background()
	oldIssued := IssuedCertificate{CertPEM: "OLD-CERT\n", KeyPEM: "OLD-KEY\n"}
	oldID, err := d.Provision(ctx, target, oldIssued)
	if err != nil {
		t.Fatalf("seed Provision: %v", err)
	}
	if runtime.GOOS != "windows" {
		dir := filepath.Join(dataDir, "certs", "guizhouxinfu", "local")
		info, err := os.Stat(dir)
		if err != nil {
			t.Fatal(err)
		}
		if info.Mode().Perm() != 0o700 {
			t.Fatalf("cert dir mode = %o, want 700", info.Mode().Perm())
		}
	}

	d.renameFile = func(oldPath, newPath string) error {
		if strings.Contains(filepath.Base(oldPath), ".cert-privkey-") && strings.HasSuffix(newPath, "privkey.pem") {
			return os.ErrPermission
		}
		return os.Rename(oldPath, newPath)
	}
	if _, err := d.Provision(ctx, target, IssuedCertificate{CertPEM: "NEW-CERT\n", KeyPEM: "NEW-KEY\n"}); err == nil {
		t.Fatal("expected injected rename failure")
	}
	dir := filepath.Join(dataDir, "certs", "guizhouxinfu", "local")
	if got := readFile(t, filepath.Join(dir, "fullchain.pem")); got != oldIssued.CertPEM {
		t.Fatalf("fullchain changed after failed Provision: %q", got)
	}
	if got := readFile(t, filepath.Join(dir, "privkey.pem")); got != oldIssued.KeyPEM {
		t.Fatalf("privkey changed after failed Provision: %q", got)
	}
	if err := d.Validate(ctx, target, oldID); err != nil {
		t.Fatalf("old pair invalid after failed Provision: %v", err)
	}
	entries, err := os.ReadDir(dir)
	if err != nil {
		t.Fatal(err)
	}
	for _, entry := range entries {
		if entry.Name() != "fullchain.pem" && entry.Name() != "privkey.pem" {
			t.Fatalf("leftover temp/backup file: %s", entry.Name())
		}
	}
}

func TestLocalDeployerRejectsEmptyPrivkey(t *testing.T) {
	dataDir := t.TempDir()
	d := newLocalDeployer(dataDir)
	target := localTestTarget()
	issued := IssuedCertificate{CertPEM: "CERT", KeyPEM: "KEY"}
	id, err := d.Provision(context.Background(), target, issued)
	if err != nil {
		t.Fatalf("Provision: %v", err)
	}
	if err := os.WriteFile(filepath.Join(dataDir, "certs", "guizhouxinfu", "local", "privkey.pem"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := d.Validate(context.Background(), target, id); err == nil {
		t.Fatal("expected error for empty privkey.pem")
	}
}

func TestDeployerResolver(t *testing.T) {
	env := map[string]string{}
	resolver := newDeployerResolver(t.TempDir(), func(key string) string { return env[key] }, nil)
	if _, err := resolver(localTestTarget()); err != nil {
		t.Fatalf("local resolver: %v", err)
	}
	if _, err := resolver(defaultTarget()); err == nil || !strings.Contains(err.Error(), "ALIBABA_CLOUD_ACCESS_KEY_ID") {
		t.Fatalf("missing aliyun creds error = %v", err)
	}
	if _, err := resolver(SSLCertTarget{Deploy: SSLCertDeploy{Driver: "nginx"}}); err == nil {
		t.Fatal("expected unknown driver error")
	}
	env["ALIBABA_CLOUD_ACCESS_KEY_ID"] = "id"
	env["ALIBABA_CLOUD_ACCESS_KEY_SECRET"] = "secret"
	d, err := resolver(defaultTarget())
	if err != nil {
		t.Fatalf("aliyun resolver: %v", err)
	}
	if _, ok := d.(*aliyunALBDeployer); !ok {
		t.Fatalf("resolver returned %T, want *aliyunALBDeployer", d)
	}
}

func TestAliyunALBDeployerProvision(t *testing.T) {
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	certs := &fakeCertStore{certIDs: []string{"cert-new"}}
	alb := newFakeALB("old-cert")
	d := newAliyunALBDeployer(certs, alb, log)
	d.now = func() time.Time { return testNow }
	target := defaultTarget()
	issued := IssuedCertificate{CertPEM: "CERT-PEM", KeyPEM: "KEY-PEM", NotAfter: testNow.Add(90 * 24 * time.Hour), IssuedAt: testNow}
	id, err := d.Provision(context.Background(), target, issued)
	if err != nil {
		t.Fatalf("Provision: %v", err)
	}
	if id != "cert-new" || len(certs.names) != 1 || certs.names[0] != "guizhouxinfu-website-20261227T090000Z" {
		t.Fatalf("id=%q names=%#v", id, certs.names)
	}
	if certs.certPEM != "CERT-PEM" || certs.keyPEM != "KEY-PEM" {
		t.Fatalf("uploaded pem/key = %q/%q", certs.certPEM, certs.keyPEM)
	}
	if err := d.Validate(context.Background(), target, id); err != nil {
		t.Fatalf("Validate: %v", err)
	}
}
