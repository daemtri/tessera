package main

import (
	"os"
	"path/filepath"
	"reflect"
	"regexp"
	"runtime"
	"strconv"
	"strings"
	"testing"
)

const validTestSiteTOML = `
[site]
id = "testsite"
base_url = "https://test.example.com"
default = true

[[site.domains]]
host = "test.example.com"

[[site.domains]]
host = "WWW.Test.Example.com."
`

var validTestSiteFiles = map[string]string{
	"templates/layout.html": `{{define "head"}}<head><title>{{.Title}}</title></head>{{end}}{{define "footer"}}</body></html>{{end}}`,
	"templates/home.html":   `{{template "head" .}}<body class="{{.BodyClass}}"><h1>{{.Company.Name}}</h1>{{range .Services}}<span>{{.Title}}</span>{{end}}{{template "footer" .}}`,
	"static/css/site.css":   "body{color:red}",
	"static/img/a.png":      "PNGDATA",
	"public/robots.txt":     "User-agent: *\nAllow: /\n",
	"public/extra.txt":      "extra",
	"index.js":              `app.static("/static", "public/static");`,
	"lib/helper.js":         "module.exports = {};",
}

func writeFiles(t *testing.T, root string, files map[string]string) {
	t.Helper()
	for rel, content := range files {
		full := filepath.Join(root, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", rel, err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatalf("write %s: %v", rel, err)
		}
	}
}

func makeValidTestSite(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	files := map[string]string{"site.toml": validTestSiteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	return dir
}

func readFile(t *testing.T, path string) string {
	t.Helper()
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read %s: %v", path, err)
	}
	return string(b)
}

func TestGenerateSiteOutputs(t *testing.T) {
	siteDir := makeValidTestSite(t)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(siteDir, outDir); err != nil {
		t.Fatalf("generateSite: %v", err)
	}

	for _, rel := range []string{
		"site.toml",
		"index.js",
		"lib/helper.js",
		"templates/layout.html",
		"templates/home.html",
		"public/static/css/site.css",
		"public/static/img/a.png",
		"public/robots.txt",
		"public/extra.txt",
	} {
		if _, err := os.Stat(filepath.Join(outDir, filepath.FromSlash(rel))); err != nil {
			t.Fatalf("missing output %s: %v", rel, err)
		}
	}
	for _, rel := range []string{"public/index.html", "public/sitemap.xml", "server/contact.js"} {
		if _, err := os.Stat(filepath.Join(outDir, filepath.FromSlash(rel))); !os.IsNotExist(err) {
			t.Fatalf("unexpected output %s, err=%v", rel, err)
		}
	}
	tpl := readFile(t, filepath.Join(outDir, "templates", "home.html"))
	if !strings.Contains(tpl, `{{.Company.Name}}`) {
		t.Fatalf("template should be copied raw without rendering:\n%s", tpl)
	}

	meta := mustLoadSiteMeta(t, outDir)
	if meta.ID != "testsite" || !meta.Default || len(meta.Hosts) != 2 || meta.Hosts[0] != "test.example.com" || meta.Hosts[1] != "www.test.example.com" {
		t.Fatalf("generated meta = %#v", meta)
	}
	if meta.BaseURL != "https://test.example.com" {
		t.Fatalf("generated base_url = %q", meta.BaseURL)
	}
	versionRe := regexp.MustCompile(`^[0-9a-f]{10}$`)
	if !versionRe.MatchString(meta.AssetVersion) {
		t.Fatalf("asset_version = %q", meta.AssetVersion)
	}
	if readFile(t, filepath.Join(outDir, "site.toml")) != readFile(t, filepath.Join(siteDir, "site.toml")) {
		t.Fatal("generated site.toml should be a verbatim copy of source site.toml")
	}
	if _, err := os.Stat(filepath.Join(outDir, "site.json")); !os.IsNotExist(err) {
		t.Fatalf("site.json should not be generated, err=%v", err)
	}

	// 再次生成会清理旧输出中的额外文件。
	if err := os.WriteFile(filepath.Join(outDir, "public", "stale.txt"), []byte("old"), 0o644); err != nil {
		t.Fatalf("write stale: %v", err)
	}
	if err := generateSite(siteDir, outDir); err != nil {
		t.Fatalf("second generateSite: %v", err)
	}
	if _, err := os.Stat(filepath.Join(outDir, "public", "stale.txt")); !os.IsNotExist(err) {
		t.Fatalf("stale file not removed, err=%v", err)
	}
}

func TestGenerateSiteDomainsAndCertificates(t *testing.T) {
	certTOML := `
[site]
id = "testsite"
base_url = "https://TEST.Example.com.:8443"
default = true

[[site.domains]]
host = "test.example.com"
certificate = "website"

[[site.domains]]
host = "WWW.Test.Example.com."
certificate = "website"

[[site.domains]]
host = "plain.example.com"

[site.certificates.website]
zone = "test.example.com"
extra_domains = ["*.test.example.com"]

[site.certificates.website.dns]
type = "aliyun"

[site.certificates.website.deploy]
driver = "aliyun-alb"
listener_id = "lsn-test"
default = true
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": certTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite with certificates: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	wantHosts := []string{"test.example.com", "www.test.example.com", "plain.example.com"}
	if !reflect.DeepEqual(meta.Hosts, wantHosts) {
		t.Fatalf("hosts = %#v, want %#v", meta.Hosts, wantHosts)
	}
	wantCerts := []SiteCertificateMeta{{
		Name:    "website",
		Zone:    "test.example.com",
		Domains: []string{"test.example.com", "www.test.example.com", "*.test.example.com"},
		DNS:     mustTestDNS(t, "aliyun"),
		Deploy: SiteCertificateDeployMeta{
			Driver:     "aliyun-alb",
			ListenerID: "lsn-test",
			Region:     "cn-hangzhou",
			Default:    true,
		},
	}}
	if !reflect.DeepEqual(meta.Certificates, wantCerts) {
		t.Fatalf("certificates = %#v, want %#v", meta.Certificates, wantCerts)
	}
	rawMeta := readFile(t, filepath.Join(outDir, "site.toml"))
	if !strings.Contains(rawMeta, "[site.certificates.website.dns]") || !strings.Contains(rawMeta, "[site.certificates.website.deploy]") {
		t.Fatalf("site.toml missing provider/deploy metadata: %s", rawMeta)
	}

	plainDir := makeValidTestSite(t)
	plainOut := filepath.Join(t.TempDir(), "out")
	if err := generateSite(plainDir, plainOut); err != nil {
		t.Fatalf("generateSite without certificates: %v", err)
	}
	if plainMeta := mustLoadSiteMeta(t, plainOut); len(plainMeta.Certificates) != 0 {
		t.Fatalf("site without certificates should have no certificates: %#v", plainMeta.Certificates)
	}
}

func TestGenerateSiteMultipleCertificates(t *testing.T) {
	siteTOML := `
[site]
id = "testsite"
base_url = "https://a.test.example.com"

[[site.domains]]
host = "a.test.example.com"
certificate = "a"

[[site.domains]]
host = "b.test.example.com"
certificate = "b"

[[site.domains]]
host = "c.test.example.com"
certificate = "local"

[site.certificates.a]
zone = "test.example.com"
extra_domains = ["*.a.test.example.com"]

[site.certificates.a.dns]
type = "aliyun"

[site.certificates.a.deploy]
driver = "aliyun-alb"
listener_id = "lsn-a"
default = true

[site.certificates.b]
zone = "test.example.com"

[site.certificates.b.dns]
type = "aliyun"

[site.certificates.b.deploy]
driver = "aliyun-alb"
listener_id = "lsn-a"
region = "cn-beijing"

[site.certificates.local]
zone = "test.example.com"

[site.certificates.local.dns]
type = "dnspod"

[site.certificates.local.deploy]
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
		t.Fatalf("generateSite multi-cert: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	wantCerts := []SiteCertificateMeta{
		{
			Name:    "a",
			Zone:    "test.example.com",
			Domains: []string{"a.test.example.com", "*.a.test.example.com"},
			DNS:     mustTestDNS(t, "aliyun"),
			Deploy:  SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: "lsn-a", Region: "cn-hangzhou", Default: true},
		},
		{
			Name:    "b",
			Zone:    "test.example.com",
			Domains: []string{"b.test.example.com"},
			DNS:     mustTestDNS(t, "aliyun"),
			Deploy:  SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: "lsn-a", Region: "cn-beijing"},
		},
		{
			Name:    "local",
			Zone:    "test.example.com",
			Domains: []string{"c.test.example.com"},
			DNS:     mustTestDNS(t, "dnspod"),
			Deploy:  SiteCertificateDeployMeta{Driver: "local"},
		},
	}
	if !reflect.DeepEqual(meta.Certificates, wantCerts) {
		t.Fatalf("certificates = %#v, want %#v", meta.Certificates, wantCerts)
	}
	raw := readFile(t, filepath.Join(outDir, "site.toml"))
	if strings.Contains(raw, `listener_id = ""`) {
		t.Fatalf("site.toml should omit empty deploy fields: %s", raw)
	}
}

func TestGenerateSiteAllowsDefaultOwnedByAnotherSite(t *testing.T) {
	siteTOML := `
[site]
id = "testsite"
base_url = "https://a.test.example.com"

[[site.domains]]
host = "a.test.example.com"
certificate = "website"

[site.certificates.website]
zone = "test.example.com"

[site.certificates.website.dns]
type = "aliyun"

[site.certificates.website.deploy]
driver = "aliyun-alb"
listener_id = "lsn-shared"
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": siteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite shared-listener non-default cert: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	if len(meta.Certificates) != 1 || meta.Certificates[0].Deploy.Default {
		t.Fatalf("certificates = %#v", meta.Certificates)
	}
}

func TestGenerateSiteDomainAndCertificateInvalid(t *testing.T) {
	baseSite := func(domains, certs string) string {
		return "[site]\nid = \"testsite\"\nbase_url = \"https://test.example.com\"\n" + domains + "\n" + certs
	}
	website := func(body, deploy string) string {
		return "[site.certificates.website]\nzone = \"test.example.com\"\n" + body + "\n" + deploy
	}
	albDeploy := func(extra string) string {
		return "[site.certificates.website.deploy]\ndriver = \"aliyun-alb\"\nlistener_id = \"lsn-test\"\n" + extra
	}
	validALB := "[site.certificates.website.dns]\ntype = \"aliyun\"\n" + albDeploy("")
	boundOne := "[[site.domains]]\nhost = \"test.example.com\"\ncertificate = \"website\"\n"
	manyExtras := make([]string, 0, 100)
	for i := 0; i < 100; i++ {
		manyExtras = append(manyExtras, `"d`+strconv.Itoa(i)+`.test.example.com"`)
	}
	cases := []struct {
		name string
		toml string
	}{
		{"legacy-hosts", "[site]\nid = \"testsite\"\nhosts = [\"test.example.com\"]\nbase_url = \"https://test.example.com\"\n"},
		{"empty-domains", baseSite("domains = []\n", "")},
		{"non-array-domains", baseSite("domains = \"test.example.com\"\n", "")},
		{"missing-host", baseSite("[[site.domains]]\ncertificate = \"website\"\n", website(validALB, ""))},
		{"empty-host", baseSite("[[site.domains]]\nhost = \"\"\n", "")},
		{"non-string-host", baseSite("[[site.domains]]\nhost = 123\n", "")},
		{"wildcard-host", baseSite("[[site.domains]]\nhost = \"*.test.example.com\"\n", "")},
		{"scheme-host", baseSite("[[site.domains]]\nhost = \"https://test.example.com\"\n", "")},
		{"port-host", baseSite("[[site.domains]]\nhost = \"test.example.com:8443\"\n", "")},
		{"ip-host", baseSite("[[site.domains]]\nhost = \"1.2.3.4\"\n", "")},
		{"duplicate-host", baseSite("[[site.domains]]\nhost = \"test.example.com\"\n[[site.domains]]\nhost = \"TEST.example.com.\"\n", "")},
		{"base-url-host-mismatch", "[site]\nid = \"testsite\"\nbase_url = \"https://other.example.com\"\n[[site.domains]]\nhost = \"test.example.com\"\n"},
		{"unknown-domain-key", baseSite("[[site.domains]]\nhost = \"test.example.com\"\nfoo = 1\n", "")},
		{"unknown-cert-ref", baseSite("[[site.domains]]\nhost = \"test.example.com\"\ncertificate = \"missing\"\n", "")},
		{"unused-certificate", baseSite("[[site.domains]]\nhost = \"test.example.com\"\n", website(validALB, ""))},
		{"invalid-cert-name", baseSite("[[site.domains]]\nhost = \"test.example.com\"\ncertificate = \"Bad\"\n", "[site.certificates.Bad]\nzone = \"test.example.com\"\n[site.certificates.Bad.dns]\ntype = \"aliyun\"\n[site.certificates.Bad.deploy]\ndriver = \"local\"\n")},
		{"missing-zone", baseSite(boundOne, "[site.certificates.website]\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+"[site.certificates.website.deploy]\ndriver = \"aliyun-alb\"\nlistener_id = \"lsn-test\"\n")},
		{"wildcard-zone", baseSite(boundOne, "[site.certificates.website]\nzone = \"*.test.example.com\"\n[site.certificates.website.dns]\ntype = \"aliyun\"\n[site.certificates.website.deploy]\ndriver = \"aliyun-alb\"\nlistener_id = \"lsn-test\"\n")},
		{"extra-non-array", baseSite(boundOne, website("extra_domains = \"*.test.example.com\"\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+albDeploy(""), ""))},
		{"extra-empty", baseSite(boundOne, website("extra_domains = []\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+albDeploy(""), ""))},
		{"extra-duplicates-bound", baseSite(boundOne, website("extra_domains = [\"test.example.com\"]\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+albDeploy(""), ""))},
		{"extra-outside-zone", baseSite(boundOne, website("extra_domains = [\"*.other.example.com\"]\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+albDeploy(""), ""))},
		{"extra-duplicate", baseSite(boundOne, website("extra_domains = [\"*.test.example.com\", \"*.test.example.com\"]\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+albDeploy(""), ""))},
		{"too-many-sans", baseSite(boundOne, website("extra_domains = ["+strings.Join(manyExtras, ", ")+"]\n[site.certificates.website.dns]\ntype = \"aliyun\"\n"+albDeploy(""), ""))},
		{"duplicate-domain-across-certs", baseSite("[[site.domains]]\nhost = \"a.test.example.com\"\ncertificate = \"a\"\n[[site.domains]]\nhost = \"b.test.example.com\"\ncertificate = \"b\"\n", "[site.certificates.a]\nzone = \"test.example.com\"\nextra_domains = [\"b.test.example.com\"]\n[site.certificates.a.dns]\ntype = \"aliyun\"\n[site.certificates.a.deploy]\ndriver = \"local\"\n[site.certificates.b]\nzone = \"test.example.com\"\n[site.certificates.b.dns]\ntype = \"aliyun\"\n[site.certificates.b.deploy]\ndriver = \"local\"\n")},
		{"missing-dns-provider", baseSite(boundOne, website("", albDeploy("")))},
		{"unknown-dns-provider", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"cloudflare\"\n", albDeploy("")))},
		{"missing-deploy", baseSite(boundOne, "[site.certificates.website]\nzone = \"test.example.com\"\n[site.certificates.website.dns]\ntype = \"aliyun\"\n")},
		{"non-table-deploy", baseSite(boundOne, "[site.certificates.website]\nzone = \"test.example.com\"\n[site.certificates.website.dns]\ntype = \"aliyun\"\ndeploy = \"aliyun-alb\"\n")},
		{"missing-deploy-driver", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\nlistener_id = \"lsn-test\"\n"))},
		{"unknown-deploy-driver", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"nginx\"\n"))},
		{"alb-missing-listener", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"aliyun-alb\"\n"))},
		{"alb-empty-listener", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"aliyun-alb\"\nlistener_id = \"\"\n"))},
		{"alb-bad-default", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", albDeploy("default = \"yes\"\n")))},
		{"alb-bad-region", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", albDeploy("region = 123\n")))},
		{"alb-unknown-key", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", albDeploy("foo = true\n")))},
		{"local-listener", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"local\"\nlistener_id = \"lsn-test\"\n"))},
		{"local-region", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"local\"\nregion = \"cn-hangzhou\"\n"))},
		{"local-default", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"local\"\ndefault = true\n"))},
		{"local-credentials", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", "[site.certificates.website.deploy]\ndriver = \"local\"\naccess_key_id = \"id\"\naccess_key_secret = \"secret\"\n"))},
		{"alb-newline-credential", baseSite(boundOne, website("[site.certificates.website.dns]\ntype = \"aliyun\"\n", albDeploy("access_key_id = \"bad\\nvalue\"\n")))},
		{"old-alb-default", baseSite(boundOne, website("alb_default = true\n"+validALB, ""))},
		{"unknown-cert-key", baseSite(boundOne, website("foo = true\n"+validALB, ""))},
		{"duplicate-listener-defaults", baseSite("[[site.domains]]\nhost = \"a.test.example.com\"\ncertificate = \"a\"\n[[site.domains]]\nhost = \"b.test.example.com\"\ncertificate = \"b\"\n", "[site.certificates.a]\nzone = \"test.example.com\"\n[site.certificates.a.dns]\ntype = \"aliyun\"\n[site.certificates.a.deploy]\ndriver = \"aliyun-alb\"\nlistener_id = \"lsn-test\"\ndefault = true\n[site.certificates.b]\nzone = \"test.example.com\"\n[site.certificates.b.dns]\ntype = \"aliyun\"\n[site.certificates.b.deploy]\ndriver = \"aliyun-alb\"\nlistener_id = \"lsn-test\"\ndefault = true\n")},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			files := map[string]string{"site.toml": tc.toml}
			for k, v := range validTestSiteFiles {
				files[k] = v
			}
			writeFiles(t, dir, files)
			if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
				t.Fatalf("expected error for %s", tc.name)
			}
		})
	}
}

func TestGenerateSiteStaticOnly(t *testing.T) {
	dir := t.TempDir()
	files := map[string]string{
		"site.toml":         validTestSiteTOML,
		"index.js":          `app.static("/", "public");`,
		"public/index.html": "static-home",
		"public/about.html": "static-about",
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite static-only: %v", err)
	}
	if got := readFile(t, filepath.Join(outDir, "public", "index.html")); got != "static-home" {
		t.Fatalf("public/index.html = %q", got)
	}
	if _, err := os.Stat(filepath.Join(outDir, "templates")); !os.IsNotExist(err) {
		t.Fatalf("templates dir should not exist for static-only site, err=%v", err)
	}
	if meta := mustLoadSiteMeta(t, outDir); meta.AssetVersion == "" {
		t.Fatalf("asset version empty: %#v", meta)
	}
}

func TestGenerateSiteNoPublic(t *testing.T) {
	dir := t.TempDir()
	files := map[string]string{
		"site.toml":           validTestSiteTOML,
		"index.js":            `app.get("/", function () { return { ok: true }; });`,
		"templates/home.html": `hello`,
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite no-public: %v", err)
	}
	if _, err := os.Stat(filepath.Join(outDir, "templates", "home.html")); err != nil {
		t.Fatalf("missing template: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	if !regexp.MustCompile(`^[0-9a-f]{10}$`).MatchString(meta.AssetVersion) {
		t.Fatalf("asset_version = %q", meta.AssetVersion)
	}
	if entries, err := os.ReadDir(filepath.Join(outDir, "public")); err == nil && len(entries) != 0 {
		t.Fatalf("public should be empty when no static/public source, got %d entries", len(entries))
	}
}

func TestGenerateSiteAssetVersionChanges(t *testing.T) {
	dir := makeValidTestSite(t)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generate: %v", err)
	}
	first := mustLoadSiteMeta(t, outDir)
	if err := os.WriteFile(filepath.Join(dir, "public", "robots.txt"), []byte("changed"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("regenerate: %v", err)
	}
	second := mustLoadSiteMeta(t, outDir)
	if first.AssetVersion == second.AssetVersion {
		t.Fatalf("asset_version did not change: %q", first.AssetVersion)
	}
}

func TestGenerateExampleSite(t *testing.T) {
	outDir := filepath.Join(t.TempDir(), "xinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), outDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	for _, rel := range []string{
		"site.toml",
		"index.js",
		"lib/contact.js",
		"lib/pages.js",
		"lib/site-data.js",
		"templates/layout.html",
		"templates/home.html",
		"templates/services.html",
		"templates/about.html",
		"templates/scope.html",
		"templates/contact.html",
		"templates/privacy.html",
		"templates/404.html",
		"public/static/css/site.css",
		"public/static/js/site.js",
	} {
		if _, err := os.Stat(filepath.Join(outDir, filepath.FromSlash(rel))); err != nil {
			t.Fatalf("missing xinfu output %s: %v", rel, err)
		}
	}
	for _, rel := range []string{
		"public/index.html",
		"public/services/index.html",
		"public/sitemap.xml",
		"public/robots.txt",
		"public/404.html",
		"server/contact.js",
	} {
		if _, err := os.Stat(filepath.Join(outDir, filepath.FromSlash(rel))); !os.IsNotExist(err) {
			t.Fatalf("xinfu output should not contain %s, err=%v", rel, err)
		}
	}
	homeTpl := readFile(t, filepath.Join(outDir, "templates", "home.html"))
	if !strings.Contains(homeTpl, `{{template "head" .}}`) {
		t.Fatalf("xinfu templates should be copied raw")
	}
	meta := mustLoadSiteMeta(t, outDir)
	if meta.ID != "guizhouxinfu" || !meta.Default || !reflect.DeepEqual(meta.Hosts, []string{"guizhouxinfu.com", "www.guizhouxinfu.com"}) {
		t.Fatalf("xinfu generated meta = %#v", meta)
	}
	if meta.BaseURL != "https://guizhouxinfu.com" || meta.AssetVersion == "" {
		t.Fatalf("xinfu base/asset = %#v", meta)
	}
	wantCert := SiteCertificateMeta{
		Name:    "website",
		Zone:    "guizhouxinfu.com",
		Domains: []string{"guizhouxinfu.com", "www.guizhouxinfu.com", "*.guizhouxinfu.com"},
		DNS:     mustTestDNS(t, "aliyun"),
		Deploy: SiteCertificateDeployMeta{
			Driver:     "aliyun-alb",
			ListenerID: "lsn-5rt44j9d9ib4xkqjse",
			Region:     "cn-hangzhou",
			Default:    true,
		},
	}
	if !reflect.DeepEqual(meta.Certificates, []SiteCertificateMeta{wantCert}) {
		t.Fatalf("xinfu certificates = %#v, want %#v", meta.Certificates, []SiteCertificateMeta{wantCert})
	}
	mainDB := meta.Databases["main"]
	if mainDB == nil || !mainDB.Default || mainDB.Driver != "sqlite" || mainDB.DSN != "" || len(mainDB.ReadDSNs) != 0 {
		t.Fatalf("xinfu databases = %#v", meta.Databases)
	}
	if meta.Database != nil {
		t.Fatalf("xinfu should not emit legacy database: %#v", meta.Database)
	}
	xinfuTOML := readFile(t, filepath.Join(outDir, "site.toml"))
	if strings.Contains(xinfuTOML, "file:") || strings.Contains(xinfuTOML, "Company") {
		t.Fatalf("example site.toml must not contain DSN value or content data: %s", xinfuTOML)
	}
	siteDataJS := readFile(t, filepath.Join(outDir, "lib", "site-data.js"))
	if !strings.Contains(siteDataJS, "module.exports") || !strings.Contains(siteDataJS, "贵州馨抚网络科技有限公司贵阳第二分公司") || !strings.Contains(siteDataJS, "软件定制与系统集成") {
		t.Fatalf("xinfu lib/site-data.js content missing")
	}
	xinfuIndex := readFile(t, filepath.Join(outDir, "index.js"))
	if !strings.Contains(xinfuIndex, "site-data") && !strings.Contains(readFile(t, filepath.Join(outDir, "lib", "pages.js")), `require("./site-data")`) {
		t.Fatal("xinfu pages should require site-data module")
	}
}

func TestXinfuContactAndPrivacyCopy(t *testing.T) {
	outDir := filepath.Join(t.TempDir(), "xinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), outDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	contact := readFile(t, filepath.Join(outDir, "templates", "contact.html"))
	for _, banned := range []string{"会尽快与您联系", "已记录", "不会保存", "不保存留言", "仅用于提交时的即时校验", "不会用于后续联系", "校验通过", "同意贵司使用上述信息与我联系", "收到留言后尽快联系", "欢迎直接提交留言"} {
		if strings.Contains(contact, banned) {
			t.Fatalf("contact template still contains misleading copy %q", banned)
		}
	}
	for _, want := range []string{"提交成功", "保存", "1 年", "自动删除", "隐私说明"} {
		if !strings.Contains(contact, want) {
			t.Fatalf("contact template missing updated copy %q", want)
		}
	}
	privacy := readFile(t, filepath.Join(outDir, "templates", "privacy.html"))
	for _, banned := range []string{`href="/contact"`, "提交项目咨询或隐私请求", `通过本网站<a href="/contact">`, `欢迎通过<a href="/contact">`, "不会保存", "不保存留言", "仅用于提交时的即时校验", "表单内容仅用于提交时的即时校验处理"} {
		if strings.Contains(privacy, banned) {
			t.Fatalf("privacy template still contains outdated copy: %q", banned)
		}
	}
	for _, want := range []string{"办公地址", "负责人", "1 年", "到期自动删除", "查阅", "更正", "删除", "保存期限"} {
		if !strings.Contains(privacy, want) {
			t.Fatalf("privacy template missing %q", want)
		}
	}
	pages := readFile(t, filepath.Join(outDir, "lib", "pages.js"))
	for _, banned := range []string{"不会保存", "不保存留言", "仅用于提交时的即时校验"} {
		if strings.Contains(pages, banned) {
			t.Fatalf("page metadata still contains outdated copy %q", banned)
		}
	}
	for _, want := range []string{"1 年", "到期自动删除", "保存"} {
		if !strings.Contains(pages, want) {
			t.Fatalf("page metadata missing updated copy %q", want)
		}
	}
}

func TestGenerateSiteDatabaseConfig(t *testing.T) {
	siteDir := t.TempDir()
	files := map[string]string{"site.toml": validTestSiteTOML + "\n[database]\ndriver = \"sqlite\"\n"}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, siteDir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(siteDir, outDir); err != nil {
		t.Fatalf("generateSite: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	dbCfg := meta.Databases["default"]
	if dbCfg == nil {
		t.Fatalf("site.json databases = %#v", meta.Databases)
	}
	want := SiteDatabaseConfig{
		Driver:          "sqlite",
		Default:         true,
		MaxOpenConns:    10,
		MaxIdleConns:    5,
		ConnMaxLifetime: "30m",
		ConnMaxIdleTime: "5m",
	}
	if !reflect.DeepEqual(*dbCfg, want) {
		t.Fatalf("database defaults = %#v, want %#v", *dbCfg, want)
	}
	if meta.Database != nil {
		t.Fatalf("legacy database field should not be emitted: %#v", meta.Database)
	}
	if strings.Contains(readFile(t, filepath.Join(outDir, "site.toml")), "Company") {
		t.Fatal("site.toml must not contain content data")
	}

	explicitDir := t.TempDir()
	explicitTOML := validTestSiteTOML + "\n[database]\ndriver = \"Postgres\"\ndsn = \"host=db user=app dbname=xinfu sslmode=require\"\nmax_open_conns = 4\nmax_idle_conns = 2\nconn_max_lifetime = \"1h\"\nconn_max_idle_time = \"2m\"\n"
	efiles := map[string]string{"site.toml": explicitTOML}
	for k, v := range validTestSiteFiles {
		efiles[k] = v
	}
	writeFiles(t, explicitDir, efiles)
	explicitOut := filepath.Join(t.TempDir(), "out")
	if err := generateSite(explicitDir, explicitOut); err != nil {
		t.Fatalf("generateSite explicit: %v", err)
	}
	emeta := mustLoadSiteMeta(t, explicitOut)
	wantExplicit := SiteDatabaseConfig{
		Driver:          "postgres",
		DSN:             "host=db user=app dbname=xinfu sslmode=require",
		Default:         true,
		MaxOpenConns:    4,
		MaxIdleConns:    2,
		ConnMaxLifetime: "1h",
		ConnMaxIdleTime: "2m",
	}
	if e := emeta.Databases["default"]; e == nil || !reflect.DeepEqual(*e, wantExplicit) {
		t.Fatalf("explicit database = %#v, want %#v", e, wantExplicit)
	}

	// Sites without [database] stay valid and expose no database metadata.
	plainDir := makeValidTestSite(t)
	plainOut := filepath.Join(t.TempDir(), "out")
	if err := generateSite(plainDir, plainOut); err != nil {
		t.Fatalf("generateSite plain: %v", err)
	}
	pmeta := mustLoadSiteMeta(t, plainOut)
	if pmeta.Databases != nil || pmeta.Database != nil {
		t.Fatalf("plain site databases = %#v / %#v, want nil", pmeta.Databases, pmeta.Database)
	}
	plainTOML := readFile(t, filepath.Join(plainOut, "site.toml"))
	if strings.Contains(plainTOML, "[database") {
		t.Fatal("plain site.toml should omit database/databases")
	}
}

func TestGenerateSiteMultipleDatabases(t *testing.T) {
	siteTOML := validTestSiteTOML + `
[databases.main]
driver = "sqlite"
dsn = "file:/tmp/main.db?_pragma=busy_timeout(5000)"
read_dsns = ["file:/tmp/read1.db", "file:/tmp/read2.db"]
default = true
max_open_conns = 6
max_idle_conns = 3

[databases.analytics]
driver = "Postgres"
dsn = "host=db user=app dbname=analytics sslmode=require"
`
	siteDir := t.TempDir()
	files := map[string]string{"site.toml": siteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, siteDir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(siteDir, outDir); err != nil {
		t.Fatalf("generateSite multi: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	if len(meta.Databases) != 2 || meta.Database != nil {
		t.Fatalf("multi databases = %#v legacy=%#v", meta.Databases, meta.Database)
	}
	main := meta.Databases["main"]
	if main == nil || !main.Default || main.Driver != "sqlite" || main.DSN != "file:/tmp/main.db?_pragma=busy_timeout(5000)" ||
		!reflect.DeepEqual(main.ReadDSNs, []string{"file:/tmp/read1.db", "file:/tmp/read2.db"}) ||
		main.MaxOpenConns != 6 || main.MaxIdleConns != 3 || main.ConnMaxLifetime != "30m" || main.ConnMaxIdleTime != "5m" {
		t.Fatalf("main config = %#v", main)
	}
	analytics := meta.Databases["analytics"]
	if analytics == nil || analytics.Default || analytics.Driver != "postgres" || analytics.DSN != "host=db user=app dbname=analytics sslmode=require" {
		t.Fatalf("analytics config = %#v", analytics)
	}
	raw := readFile(t, filepath.Join(outDir, "site.toml"))
	if !strings.Contains(raw, "dsn =") || strings.Contains(raw, "dsn_env") {
		t.Fatalf("site.toml should carry direct DSN config: %s", raw)
	}

	// Single named connection without default auto-becomes default.
	singleTOML := validTestSiteTOML + "\n[databases.only]\ndriver = \"sqlite\"\ndsn = \"file:/tmp/only.db\"\n"
	singleDir := t.TempDir()
	sfiles := map[string]string{"site.toml": singleTOML}
	for k, v := range validTestSiteFiles {
		sfiles[k] = v
	}
	writeFiles(t, singleDir, sfiles)
	singleOut := filepath.Join(t.TempDir(), "out")
	if err := generateSite(singleDir, singleOut); err != nil {
		t.Fatalf("generateSite single: %v", err)
	}
	smeta := mustLoadSiteMeta(t, singleOut)
	if smeta.Databases["only"] == nil || !smeta.Databases["only"].Default {
		t.Fatalf("single named database should auto default: %#v", smeta.Databases)
	}

	// Explicit default=false on a single connection is respected (no default shorthand).
	falseTOML := validTestSiteTOML + "\n[databases.only]\ndriver = \"sqlite\"\ndefault = false\n"
	falseDir := t.TempDir()
	ffiles := map[string]string{"site.toml": falseTOML}
	for k, v := range validTestSiteFiles {
		ffiles[k] = v
	}
	writeFiles(t, falseDir, ffiles)
	falseOut := filepath.Join(t.TempDir(), "out")
	if err := generateSite(falseDir, falseOut); err != nil {
		t.Fatalf("generateSite explicit false: %v", err)
	}
	fmeta := mustLoadSiteMeta(t, falseOut)
	if fmeta.Databases["only"] == nil || fmeta.Databases["only"].Default {
		t.Fatalf("explicit default=false should be respected: %#v", fmeta.Databases)
	}

	// Multiple named connections without default are allowed (no shorthand default).
	noDefaultTOML := validTestSiteTOML + "\n[databases.a]\ndriver = \"sqlite\"\ndsn = \"file:/tmp/a.db\"\n[databases.b]\ndriver = \"sqlite\"\ndsn = \"file:/tmp/b.db\"\n"
	ndDir := t.TempDir()
	ndfiles := map[string]string{"site.toml": noDefaultTOML}
	for k, v := range validTestSiteFiles {
		ndfiles[k] = v
	}
	writeFiles(t, ndDir, ndfiles)
	ndOut := filepath.Join(t.TempDir(), "out")
	if err := generateSite(ndDir, ndOut); err != nil {
		t.Fatalf("generateSite no-default: %v", err)
	}
	ndmeta := mustLoadSiteMeta(t, ndOut)
	if ndmeta.Databases["a"].Default || ndmeta.Databases["b"].Default {
		t.Fatalf("multiple no-default configs should not force default: %#v", ndmeta.Databases)
	}
}

func TestGenerateSiteDirectDatabaseDSN(t *testing.T) {
	siteTOML := validTestSiteTOML + `
[databases.main]
driver = "sqlite"
dsn = "file:/tmp/contact.db?_pragma=busy_timeout(5000)"
read_dsns = ["file:/tmp/read1.db", "file:/tmp/read2.db"]
default = true
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": siteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite direct dsn: %v", err)
	}
	meta := mustLoadSiteMeta(t, outDir)
	cfg := meta.Databases["main"]
	if cfg == nil || cfg.DSN != "file:/tmp/contact.db?_pragma=busy_timeout(5000)" ||
		!reflect.DeepEqual(cfg.ReadDSNs, []string{"file:/tmp/read1.db", "file:/tmp/read2.db"}) {
		t.Fatalf("direct database config = %#v", cfg)
	}
}

func TestGenerateSiteSecretErrorsDoNotLeakValues(t *testing.T) {
	base := validTestSiteTOML + `
[[site.domains]]
host = "cert.example.com"
certificate = "website"

[site.certificates.website]
zone = "example.com"
[site.certificates.website.dns]
type = "aliyun"
access_key_id = "AK-LEAK-CHECK\nvalue"
[site.certificates.website.deploy]
driver = "local"
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": base}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	err := generateSite(dir, filepath.Join(t.TempDir(), "out"))
	if err == nil {
		t.Fatal("expected invalid secret error")
	}
	if strings.Contains(err.Error(), "AK-LEAK-CHECK") {
		t.Fatalf("error leaked secret value: %v", err)
	}

	dsnTOML := validTestSiteTOML + "\n[database]\ndriver = \"sqlite\"\ndsn = \"file:DSN-LEAK-CHECK\\nvalue\"\n"
	dir2 := t.TempDir()
	files["site.toml"] = dsnTOML
	writeFiles(t, dir2, files)
	err = generateSite(dir2, filepath.Join(t.TempDir(), "out"))
	if err == nil {
		t.Fatal("expected invalid DSN error")
	}
	if strings.Contains(err.Error(), "DSN-LEAK-CHECK") {
		t.Fatalf("error leaked DSN value: %v", err)
	}
}

func TestGenerateSiteDatabaseInvalid(t *testing.T) {
	base := validTestSiteTOML
	cases := []struct {
		name string
		toml string
	}{
		{"unknown-driver", base + "\n[database]\ndriver = \"oracle\"\n"},
		{"missing-driver", base + "\n[database]\ndsn = \"file:a.db\"\n"},
		{"legacy-dsn-env", base + "\n[database]\ndriver = \"sqlite\"\ndsn_env = \"LEGACY_DB_DSN\"\n"},
		{"legacy-read-dsn-envs", base + "\n[databases.main]\ndriver = \"sqlite\"\nread_dsn_envs = [\"READ_DSN\"]\n"},
		{"empty-dsn", base + "\n[database]\ndriver = \"sqlite\"\ndsn = \"\"\n"},
		{"newline-dsn", base + "\n[database]\ndriver = \"sqlite\"\ndsn = \"bad\\nvalue\"\n"},
		{"zero-open", base + "\n[database]\ndriver = \"sqlite\"\nmax_open_conns = 0\n"},
		{"negative-idle", base + "\n[database]\ndriver = \"sqlite\"\nmax_idle_conns = -1\n"},
		{"idle-gt-open", base + "\n[database]\ndriver = \"sqlite\"\nmax_open_conns = 2\nmax_idle_conns = 3\n"},
		{"bad-duration", base + "\n[database]\ndriver = \"sqlite\"\nconn_max_lifetime = \"30\"\n"},
		{"negative-duration", base + "\n[database]\ndriver = \"sqlite\"\nconn_max_idle_time = \"-1m\"\n"},
		{"bad-dsn-type", base + "\n[database]\ndriver = \"sqlite\"\ndsn = 123\n"},
		{"empty-read-dsns", base + "\n[databases.main]\ndriver = \"sqlite\"\nread_dsns = []\n"},
		{"empty-read-dsn-item", base + "\n[databases.main]\ndriver = \"sqlite\"\nread_dsns = [\"\"]\n"},
		{"newline-read-dsn", base + "\n[databases.main]\ndriver = \"sqlite\"\nread_dsns = [\"bad\\nvalue\"]\n"},
		{"duplicate-read-dsns", base + "\n[databases.main]\ndriver = \"sqlite\"\nread_dsns = [\"file:a.db\", \"file:a.db\"]\n"},
		{"wrong-type-read-dsns", base + "\n[databases.main]\ndriver = \"sqlite\"\nread_dsns = \"file:a.db\"\n"},
		{"non-table", "database = \"x\"\n\n[site]\nid = \"testsite\"\nbase_url = \"https://test.example.com\"\n[[site.domains]]\nhost = \"test.example.com\"\n"},
		{"wrong-type-open", base + "\n[database]\ndriver = \"sqlite\"\nmax_open_conns = \"10\"\n"},
		{"legacy-default-field", base + "\n[database]\ndriver = \"sqlite\"\ndefault = true\n"},
		{"both-formats", base + "\n[database]\ndriver = \"sqlite\"\n[databases.main]\ndriver = \"sqlite\"\n"},
		{"databases-non-table", "databases = \"x\"\n\n[site]\nid = \"testsite\"\nbase_url = \"https://test.example.com\"\n[[site.domains]]\nhost = \"test.example.com\"\n"},
		{"databases-empty", base + "\n[databases]\n"},
		{"bad-name", base + "\n[databases.bad-name]\ndriver = \"sqlite\"\n"},
		{"reserved-name", base + "\n[databases.table]\ndriver = \"sqlite\"\n"},
		{"reserved-name-read", base + "\n[databases.read]\ndriver = \"sqlite\"\n"},
		{"two-defaults", base + "\n[databases.a]\ndriver = \"sqlite\"\ndefault = true\n[databases.b]\ndriver = \"sqlite\"\ndefault = true\n"},
		{"unknown-db-field", base + "\n[databases.main]\ndriver = \"sqlite\"\nfoo = 1\n"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			files := map[string]string{"site.toml": tc.toml}
			for k, v := range validTestSiteFiles {
				files[k] = v
			}
			writeFiles(t, dir, files)
			if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
				t.Fatalf("expected error for %s", tc.name)
			}
		})
	}
}

func TestGenerateSiteInvalid(t *testing.T) {
	base := validTestSiteTOML

	t.Run("missing-site-toml", func(t *testing.T) {
		dir := t.TempDir()
		writeFiles(t, dir, map[string]string{"templates/home.html": "ok", "static/a.css": "x", "index.js": ""})
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for missing site.toml")
		}
	})

	badTOML := []struct {
		name string
		toml string
	}{
		{"invalid-id", strings.Replace(base, `id = "testsite"`, `id = "Bad ID"`, 1)},
		{"base-url-scheme", strings.Replace(base, `base_url = "https://test.example.com"`, `base_url = "ftp://test.example.com"`, 1)},
		{"base-url-trailing-slash", strings.Replace(base, `base_url = "https://test.example.com"`, `base_url = "https://test.example.com/"`, 1)},
		{"reserved-data-key", base + "\nTitle = \"conflict\"\n"},
		{"unknown-site-field", strings.Replace(base, "default = true", "default = true\nfoo = \"bar\"", 1)},
		{"pages-rejected", base + "\n[[pages]]\npath = \"/\"\ntemplate = \"home.html\"\ntitle = \"t\"\ndescription = \"d\"\nbody_class = \"c\"\n"},
	}
	for _, tc := range badTOML {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			files := map[string]string{"site.toml": tc.toml}
			for k, v := range validTestSiteFiles {
				files[k] = v
			}
			writeFiles(t, dir, files)
			if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
				t.Fatalf("expected error for %s", tc.name)
			}
		})
	}

	t.Run("content-data-rejected", func(t *testing.T) {
		dir := t.TempDir()
		files := map[string]string{"site.toml": base + "\n[Company]\nName = \"测试公司\"\n"}
		for k, v := range validTestSiteFiles {
			files[k] = v
		}
		writeFiles(t, dir, files)
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for top-level content data in site.toml")
		}
	})

	t.Run("missing-index", func(t *testing.T) {
		dir := makeValidTestSite(t)
		if err := os.Remove(filepath.Join(dir, "index.js")); err != nil {
			t.Fatal(err)
		}
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for missing root index.js")
		}
	})

	t.Run("template-non-html", func(t *testing.T) {
		dir := makeValidTestSite(t)
		writeFiles(t, dir, map[string]string{"templates/extra.txt": "not html"})
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for non-html template")
		}
	})

	t.Run("template-symlink", func(t *testing.T) {
		dir := makeValidTestSite(t)
		target := filepath.Join(dir, "templates", "home.html")
		link := filepath.Join(dir, "templates", "link.html")
		if err := os.Symlink(target, link); err != nil {
			t.Skipf("symlinks unsupported: %v", err)
		}
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for template symlink")
		}
	})

	t.Run("static-public-conflict", func(t *testing.T) {
		dir := makeValidTestSite(t)
		writeFiles(t, dir, map[string]string{"public/static/css/site.css": "conflict"})
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for duplicate public output path")
		}
	})

	t.Run("copy-error-preserves-old-output", func(t *testing.T) {
		dir := makeValidTestSite(t)
		outDir := filepath.Join(t.TempDir(), "out")
		if err := generateSite(dir, outDir); err != nil {
			t.Fatalf("initial generateSite: %v", err)
		}
		oldIndex := readFile(t, filepath.Join(outDir, "index.js"))
		writeFiles(t, dir, map[string]string{"templates/extra.txt": "bad"})
		if err := generateSite(dir, outDir); err == nil {
			t.Fatal("expected template copy error")
		}
		if got := readFile(t, filepath.Join(outDir, "index.js")); got != oldIndex {
			t.Fatal("failed generation changed previous output")
		}
	})

	t.Run("bad-out-dirs", func(t *testing.T) {
		dir := makeValidTestSite(t)
		if err := generateSite(dir, ""); err == nil {
			t.Fatal("expected error for empty outDir")
		}
		if err := generateSite(dir, dir); err == nil {
			t.Fatal("expected error when outDir equals siteDir")
		}
		if err := generateSite(dir, filepath.Join(dir, "out")); err == nil {
			t.Fatal("expected error when outDir is inside siteDir")
		}
	})
}

func TestGenerateSiteOutputMode(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Unix directory mode check")
	}
	siteDir := makeValidTestSite(t)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(siteDir, outDir); err != nil {
		t.Fatalf("generateSite: %v", err)
	}
	info, err := os.Stat(outDir)
	if err != nil {
		t.Fatalf("stat outDir: %v", err)
	}
	if mode := info.Mode().Perm(); mode != 0o755 {
		t.Fatalf("outDir mode = %o, want 755", mode)
	}
}
