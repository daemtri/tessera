package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

func TestGenerateSiteInlineDNSConfig(t *testing.T) {
	siteTOML := `
[site]
id = "testsite"
base_url = "https://test.example.com"

[[site.domains]]
host = "test.example.com"
certificate = "website"

[site.certificates.website]
zone = "test.example.com"

[site.certificates.website.dns]
type = "dnspod"
secret_id_env = "CUSTOM_TENCENT_ID"
secret_key_env = "CUSTOM_TENCENT_KEY"
endpoint = "https://dnspod.example.com/"
ttl = 120

[site.certificates.website.deploy]
driver = "local"
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": siteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite inline dns: %v", err)
	}
	var meta SiteRuntimeMeta
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(outDir, "site.json"))), &meta); err != nil {
		t.Fatalf("parse site.json: %v", err)
	}
	want := SSLCertDNS{
		Type:         "dnspod",
		SecretIDEnv:  "CUSTOM_TENCENT_ID",
		SecretKeyEnv: "CUSTOM_TENCENT_KEY",
		Endpoint:     "https://dnspod.example.com",
		TTL:          120,
	}
	if len(meta.Certificates) != 1 || !reflect.DeepEqual(meta.Certificates[0].DNS, want) {
		t.Fatalf("dns = %#v, want %#v", meta.Certificates, want)
	}
}

func TestGenerateSiteInlineDNSInvalid(t *testing.T) {
	base := `
[site]
id = "testsite"
base_url = "https://test.example.com"

[[site.domains]]
host = "test.example.com"
certificate = "website"

[site.certificates.website]
zone = "test.example.com"
`
	deploy := `
[site.certificates.website.deploy]
driver = "local"
`
	cases := map[string]string{
		"old-flat-provider": base + "dns_provider = \"aliyun\"\n" + deploy,
		"missing-dns":       base + deploy,
		"unknown-type":      base + "[site.certificates.website.dns]\ntype = \"cloudflare\"\n" + deploy,
		"missing-type":      base + "[site.certificates.website.dns]\naccess_key_id_env = \"ID\"\n" + deploy,
		"cross-provider":    base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nsecret_id_env = \"ID\"\n" + deploy,
		"bad-env-name":      base + "[site.certificates.website.dns]\ntype = \"aliyun\"\naccess_key_id_env = \"1BAD\"\n" + deploy,
		"bad-endpoint":      base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nendpoint = \"ftp://alidns.example.com\"\n" + deploy,
		"bad-ttl-small":     base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nttl = 59\n" + deploy,
		"bad-ttl-large":     base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nttl = 86401\n" + deploy,
		"zero-ttl":          base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nttl = 0\n" + deploy,
		"empty-env":         base + "[site.certificates.website.dns]\ntype = \"aliyun\"\naccess_key_id_env = \"\"\n" + deploy,
		"empty-endpoint":    base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nendpoint = \"\"\n" + deploy,
		"unknown-dns-field": base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nfoo = \"bar\"\n" + deploy,
	}
	for name, siteTOML := range cases {
		t.Run(name, func(t *testing.T) {
			dir := t.TempDir()
			files := map[string]string{"site.toml": siteTOML}
			for k, v := range validTestSiteFiles {
				files[k] = v
			}
			writeFiles(t, dir, files)
			if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
				t.Fatalf("expected error for %s", name)
			}
		})
	}
}

func TestLoadSiteCertTargetsInlineDNSDefaults(t *testing.T) {
	root := t.TempDir()
	writeSiteMetaJSON(t, root, "sitea", SiteRuntimeMeta{
		ID: "sitea",
		Certificates: []SiteCertificateMeta{{
			Name:    "website",
			Zone:    "example.com",
			Domains: []string{"example.com"},
			DNS:     SSLCertDNS{Type: "aliyun"},
			Deploy:  SiteCertificateDeployMeta{Driver: "local"},
		}},
	})
	targets, err := loadSiteCertTargets(root)
	if err != nil {
		t.Fatalf("loadSiteCertTargets: %v", err)
	}
	if len(targets) != 1 {
		t.Fatalf("targets = %#v", targets)
	}
	want := SSLCertDNS{
		Type:               "aliyun",
		AccessKeyIDEnv:     "ALIBABA_CLOUD_ACCESS_KEY_ID",
		AccessKeySecretEnv: "ALIBABA_CLOUD_ACCESS_KEY_SECRET",
		Endpoint:           "https://alidns.aliyuncs.com",
		TTL:                600,
	}
	if !reflect.DeepEqual(targets[0].DNS, want) {
		t.Fatalf("dns = %#v, want %#v", targets[0].DNS, want)
	}
}

func TestLoadSiteCertTargetsRejectsExplicitZeroTTL(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, "sitea")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	raw := `{
  "id": "sitea",
  "hosts": ["example.com"],
  "certificates": [{
    "name": "website",
    "zone": "example.com",
    "domains": ["example.com"],
    "dns": {"type": "aliyun", "ttl": 0},
    "deploy": {"driver": "local"}
  }]
}`
	if err := os.WriteFile(filepath.Join(dir, "site.json"), []byte(raw), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := loadSiteCertTargets(root); err == nil {
		t.Fatal("expected explicit ttl=0 in site.json to be rejected")
	}
}

func TestDNSProviderResolverUsesPerTargetConfig(t *testing.T) {
	env := map[string]string{
		"CUSTOM_ID":     "id-value",
		"CUSTOM_SECRET": "secret-value",
	}
	resolver := newDNSProviderResolver(func(key string) string { return env[key] })
	target := SSLCertTarget{
		DNS: SSLCertDNS{
			Type:               "aliyun",
			AccessKeyIDEnv:     "CUSTOM_ID",
			AccessKeySecretEnv: "CUSTOM_SECRET",
			Endpoint:           "https://custom.alidns.example/",
			TTL:                120,
		},
	}
	p, err := resolver(target)
	if err != nil {
		t.Fatalf("resolver: %v", err)
	}
	ap, ok := p.(*aliyunDNSProvider)
	if !ok {
		t.Fatalf("provider type = %T", p)
	}
	if ap.ttl != 120 || ap.client.endpoints.alidns != "https://custom.alidns.example" ||
		ap.client.accessKeyID != "id-value" || ap.client.accessKeySecret != "secret-value" {
		t.Fatalf("aliyun provider = %#v endpoint=%q", ap, ap.client.endpoints.alidns)
	}
}

func mustTestDNS(t *testing.T, typ string) SSLCertDNS {
	t.Helper()
	d, err := normalizeSSLCertDNSConfig(SSLCertDNS{Type: typ})
	if err != nil {
		t.Fatalf("normalize DNS %q: %v", typ, err)
	}
	return d
}
