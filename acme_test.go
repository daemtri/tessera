package main

import (
	"context"
	"crypto/ecdsa"
	"crypto/x509"
	"encoding/pem"
	"errors"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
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

func (f *fakeDNS) AddDomainRecord(ctx context.Context, domain, rr, recordType, value string, ttl int64) (string, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.addCount++
	if f.failOnAdd > 0 && f.addCount == f.failOnAdd {
		return "", errors.New("add failed")
	}
	f.addCalls = append(f.addCalls, domain+"|"+rr+"|"+recordType+"|"+value)
	return "rec-" + string(rune('0'+f.addCount)), nil
}

func (f *fakeDNS) DeleteDomainRecord(ctx context.Context, recordID string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.deleted = append(f.deleted, recordID)
	return nil
}

func (f *fakeDNS) DescribeDomainInfo(ctx context.Context, domain string) ([]string, error) {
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
