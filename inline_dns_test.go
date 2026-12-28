package main

import (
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
secret_id = "CUSTOM_TENCENT_ID"
secret_key = "CUSTOM_TENCENT_KEY"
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
	meta, err := loadSiteRuntimeMeta(outDir)
	if err != nil {
		t.Fatalf("loadSiteRuntimeMeta: %v", err)
	}
	want := SSLCertDNS{
		Type:      "dnspod",
		SecretID:  "CUSTOM_TENCENT_ID",
		SecretKey: "CUSTOM_TENCENT_KEY",
		Endpoint:  "https://dnspod.example.com",
		TTL:       120,
	}
	if len(meta.Certificates) != 1 || !reflect.DeepEqual(meta.Certificates[0].DNS, want) {
		t.Fatalf("dns = %#v, want %#v", meta.Certificates, want)
	}
}

func TestGenerateSiteInlineSecretsAndDeployCredentials(t *testing.T) {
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
type = "aliyun"
access_key_id = "AK-DIRECT-ID"
access_key_secret = "AK-DIRECT-SECRET"

[site.certificates.website.deploy]
driver = "aliyun-alb"
listener_id = "lsn-test"
access_key_id = "ALB-DIRECT-ID"
access_key_secret = "ALB-DIRECT-SECRET"
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": siteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite direct secrets: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	if len(meta.Certificates) != 1 {
		t.Fatalf("certificates = %#v", meta.Certificates)
	}
	cert := meta.Certificates[0]
	if cert.DNS.AccessKeyID != "AK-DIRECT-ID" || cert.DNS.AccessKeySecret != "AK-DIRECT-SECRET" {
		t.Fatalf("dns direct credentials = %#v", cert.DNS)
	}
	if cert.Deploy.AccessKeyID != "ALB-DIRECT-ID" || cert.Deploy.AccessKeySecret != "ALB-DIRECT-SECRET" {
		t.Fatalf("deploy direct credentials = %#v", cert.Deploy)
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
		"missing-type":      base + "[site.certificates.website.dns]\naccess_key_id = \"ID\"\n" + deploy,
		"cross-provider":    base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nsecret_id = \"ID\"\n" + deploy,
		"legacy-env-field":  base + "[site.certificates.website.dns]\ntype = \"aliyun\"\naccess_key_id_env = \"ID\"\n" + deploy,
		"newline-secret":    base + "[site.certificates.website.dns]\ntype = \"aliyun\"\naccess_key_id = \"bad\\nvalue\"\n" + deploy,
		"bad-endpoint":      base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nendpoint = \"ftp://alidns.example.com\"\n" + deploy,
		"bad-ttl-small":     base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nttl = 59\n" + deploy,
		"bad-ttl-large":     base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nttl = 86401\n" + deploy,
		"zero-ttl":          base + "[site.certificates.website.dns]\ntype = \"aliyun\"\nttl = 0\n" + deploy,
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
		Type:     "aliyun",
		Endpoint: "https://alidns.aliyuncs.com",
		TTL:      600,
	}
	if !reflect.DeepEqual(targets[0].DNS, want) {
		t.Fatalf("dns = %#v, want %#v", targets[0].DNS, want)
	}
}

func TestLoadSiteCertTargetsDirectCredentials(t *testing.T) {
	root := t.TempDir()
	writeSiteMetaJSON(t, root, "sitea", SiteRuntimeMeta{
		ID: "sitea",
		Certificates: []SiteCertificateMeta{{
			Name:    "website",
			Zone:    "example.com",
			Domains: []string{"example.com"},
			DNS:     SSLCertDNS{Type: "aliyun", AccessKeyID: "dns-id", AccessKeySecret: "dns-secret"},
			Deploy: SiteCertificateDeployMeta{
				Driver: "aliyun-alb", ListenerID: "lsn-test", Default: true,
				AccessKeyID: "alb-id", AccessKeySecret: "alb-secret",
			},
		}},
	})
	targets, err := loadSiteCertTargets(root)
	if err != nil {
		t.Fatalf("loadSiteCertTargets: %v", err)
	}
	if len(targets) != 1 {
		t.Fatalf("targets = %#v", targets)
	}
	target := targets[0]
	if target.DNS.AccessKeyID != "dns-id" || target.DNS.AccessKeySecret != "dns-secret" {
		t.Fatalf("dns credentials = %#v", target.DNS)
	}
	if target.Deploy.AccessKeyID != "alb-id" || target.Deploy.AccessKeySecret != "alb-secret" {
		t.Fatalf("deploy credentials = %#v", target.Deploy)
	}
}

func TestLoadSiteCertTargetsRejectsExplicitZeroTTL(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, "sitea")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	raw := `[site]
id = "sitea"
base_url = "https://example.com"

[[site.domains]]
host = "example.com"
certificate = "website"

[site.certificates.website]
zone = "example.com"

[site.certificates.website.dns]
type = "aliyun"
ttl = 0

[site.certificates.website.deploy]
driver = "local"
`
	if err := os.WriteFile(filepath.Join(dir, "site.toml"), []byte(raw), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := loadSiteCertTargets(root); err == nil {
		t.Fatal("expected explicit ttl=0 in site.toml to be rejected")
	}
}

func TestDNSProviderResolverUsesPerTargetConfig(t *testing.T) {
	resolver := newDNSProviderResolver()
	target := SSLCertTarget{
		DNS: SSLCertDNS{
			Type:            "aliyun",
			AccessKeyID:     "id-value",
			AccessKeySecret: "secret-value",
			Endpoint:        "https://custom.alidns.example/",
			TTL:             120,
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
