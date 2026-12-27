package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"testing"
)

const validTestSiteTOML = `
[site]
id = "testsite"
hosts = ["test.example.com", "WWW.Test.Example.com."]
base_url = "https://test.example.com"
default = true

[Company]
Name = "测试公司"

[[Services]]
Title = "服务一"

[[pages]]
path = "/"
template = "home.html"
title = "首页标题"
description = "首页描述"
body_class = "page-home"
jsonld = '''{"@type":"Organization","name":"测试公司"}'''

[[pages]]
path = "/services"
template = "services.html"
title = "服务标题"
description = "服务描述"
body_class = "page-services"

[[pages]]
path = "/404"
template = "404.html"
title = "未找到"
description = "404 描述"
body_class = "page-404"
`

var validTestSiteFiles = map[string]string{
	"templates/layout.html":   `{{define "head"}}<head><title>{{.Title}}</title><link rel="stylesheet" href="/static/css/site.css?v={{.AssetVersion}}">{{if .JSONLD}}<script type="application/ld+json">{{.JSONLD}}</script>{{end}}</head>{{end}}{{define "footer"}}</body></html>{{end}}`,
	"templates/home.html":     `{{template "head" .}}<body class="{{.BodyClass}}"><h1>{{.Company.Name}}</h1>{{range .Services}}<span>{{.Title}}</span>{{end}}{{template "footer" .}}`,
	"templates/services.html": `{{template "head" .}}<body class="{{.BodyClass}}"><p>{{.Path}}|{{.Canonical}}|{{.BaseURL}}|{{.OGImage}}|{{.Desc}}</p></body>`,
	"templates/404.html":      `{{template "head" .}}<body class="{{.BodyClass}}">not found {{.Year}}</body>`,
	"static/css/site.css":     "body{color:red}",
	"static/img/a.png":        "PNGDATA",
	"index.js":                `app.static("/", "public");`,
	"lib/helper.js":           "module.exports = {};",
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
		"public/index.html",
		"public/services/index.html",
		"public/404.html",
		"public/static/css/site.css",
		"public/static/img/a.png",
		"public/sitemap.xml",
		"public/robots.txt",
		"site.json",
		"index.js",
		"lib/helper.js",
	} {
		if _, err := os.Stat(filepath.Join(outDir, filepath.FromSlash(rel))); err != nil {
			t.Fatalf("missing output %s: %v", rel, err)
		}
	}
	if _, err := os.Stat(filepath.Join(outDir, "server", "contact.js")); !os.IsNotExist(err) {
		t.Fatalf("server/contact.js should not be generated, err=%v", err)
	}
	if _, err := os.Stat(filepath.Join(outDir, "public", "404", "index.html")); !os.IsNotExist(err) {
		t.Fatalf("404 page should not be written as directory index, err=%v", err)
	}

	home := readFile(t, filepath.Join(outDir, "public", "index.html"))
	for _, want := range []string{"<title>首页标题</title>", "测试公司", "服务一", `class="page-home"`, `"@type":"Organization"`} {
		if !strings.Contains(home, want) {
			t.Fatalf("home missing %q:\n%s", want, home)
		}
	}
	if strings.Contains(home, "{{") {
		t.Fatalf("home still contains template markers: %s", home)
	}
	versionRe := regexp.MustCompile(`/static/css/site\.css\?v=([0-9a-f]{10})`)
	m := versionRe.FindStringSubmatch(home)
	if m == nil {
		t.Fatalf("home missing 10-hex asset version:\n%s", home)
	}

	services := readFile(t, filepath.Join(outDir, "public", "services", "index.html"))
	for _, want := range []string{"/services|https://test.example.com/services|https://test.example.com|https://test.example.com/static/img/og-cover.png|服务描述", "?v=" + m[1]} {
		if !strings.Contains(services, want) {
			t.Fatalf("services page missing %q:\n%s", want, services)
		}
	}

	sitemap := readFile(t, filepath.Join(outDir, "public", "sitemap.xml"))
	if !strings.Contains(sitemap, "https://test.example.com/services") {
		t.Fatalf("sitemap missing services url:\n%s", sitemap)
	}
	if strings.Contains(sitemap, "/404") {
		t.Fatalf("sitemap should exclude /404:\n%s", sitemap)
	}
	robots := readFile(t, filepath.Join(outDir, "public", "robots.txt"))
	if !strings.Contains(robots, "Sitemap: https://test.example.com/sitemap.xml") || !strings.Contains(robots, "Disallow: /api/") {
		t.Fatalf("robots unexpected:\n%s", robots)
	}

	var meta SiteRuntimeMeta
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(outDir, "site.json"))), &meta); err != nil {
		t.Fatalf("parse site.json: %v", err)
	}
	if meta.ID != "testsite" || !meta.Default || len(meta.Hosts) != 2 || meta.Hosts[0] != "test.example.com" || meta.Hosts[1] != "www.test.example.com" {
		t.Fatalf("site.json = %#v", meta)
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

func TestGenerateXinfuSite(t *testing.T) {
	outDir := filepath.Join(t.TempDir(), "xinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), outDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	for _, rel := range []string{
		"public/index.html",
		"public/services/index.html",
		"public/about/index.html",
		"public/scope/index.html",
		"public/contact/index.html",
		"public/privacy/index.html",
		"public/404.html",
		"public/sitemap.xml",
		"public/robots.txt",
		"public/static/css/site.css",
		"site.json",
		"index.js",
		"lib/contact.js",
	} {
		if _, err := os.Stat(filepath.Join(outDir, filepath.FromSlash(rel))); err != nil {
			t.Fatalf("missing xinfu output %s: %v", rel, err)
		}
	}
	if _, err := os.Stat(filepath.Join(outDir, "server", "contact.js")); !os.IsNotExist(err) {
		t.Fatalf("xinfu output should not contain server/contact.js, err=%v", err)
	}
	home := readFile(t, filepath.Join(outDir, "public", "index.html"))
	if !strings.Contains(home, "黔ICP备2026025921号-1") {
		t.Fatalf("xinfu home missing ICP number")
	}
	if strings.Contains(home, "在登记范围内") {
		t.Fatalf("xinfu home should not contain removed compliance section")
	}
	if strings.Contains(home, "{{") {
		t.Fatalf("xinfu home still contains template markers")
	}
	for _, rel := range []string{"services/index.html", "about/index.html", "scope/index.html", "contact/index.html", "privacy/index.html", "404.html"} {
		if body := readFile(t, filepath.Join(outDir, "public", filepath.FromSlash(rel))); strings.Contains(body, "{{") {
			t.Fatalf("%s still contains template markers", rel)
		}
	}
	sitemap := readFile(t, filepath.Join(outDir, "public", "sitemap.xml"))
	if !strings.Contains(sitemap, "https://guizhouxinfu.com/scope") || strings.Contains(sitemap, "/404") {
		t.Fatalf("xinfu sitemap unexpected:\n%s", sitemap)
	}
	var meta SiteRuntimeMeta
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(outDir, "site.json"))), &meta); err != nil {
		t.Fatalf("parse xinfu site.json: %v", err)
	}
	if meta.ID != "guizhouxinfu" || !meta.Default || len(meta.Hosts) != 2 {
		t.Fatalf("xinfu site.json = %#v", meta)
	}
}

func TestGenerateXinfuContactCopy(t *testing.T) {
	outDir := filepath.Join(t.TempDir(), "xinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), outDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	contact := readFile(t, filepath.Join(outDir, "public", "contact", "index.html"))
	for _, banned := range []string{"会尽快与您联系", "已记录", "同意贵司使用上述信息与我联系", "收到留言后尽快联系", "欢迎直接提交留言"} {
		if strings.Contains(contact, banned) {
			t.Fatalf("contact page still contains misleading copy %q", banned)
		}
	}
	if !strings.Contains(contact, "不会保存") {
		t.Fatal("contact page should state form content is not saved")
	}

	src, err := loadSiteSource(filepath.Join("sites", "guizhouxinfu"))
	if err != nil {
		t.Fatalf("loadSiteSource: %v", err)
	}
	for _, page := range src.Pages {
		if page.Path == "/contact" {
			if strings.Contains(page.Description, "尽快与您联系") {
				t.Fatalf("contact page description still promises follow-up: %q", page.Description)
			}
			if !strings.Contains(page.Description, "不保存") {
				t.Fatalf("contact page description should mention not saving: %q", page.Description)
			}
			return
		}
	}
	t.Fatal("contact page not found in site.toml")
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

func TestGenerateSiteInvalid(t *testing.T) {
	base := validTestSiteTOML

	t.Run("missing-site-toml", func(t *testing.T) {
		dir := t.TempDir()
		writeFiles(t, dir, map[string]string{"templates/home.html": "ok", "static/a.css": "x"})
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for missing site.toml")
		}
	})

	badTOML := []struct {
		name string
		toml string
	}{
		{"invalid-id", strings.Replace(base, `id = "testsite"`, `id = "Bad ID"`, 1)},
		{"empty-hosts", strings.Replace(base, `hosts = ["test.example.com", "WWW.Test.Example.com."]`, `hosts = []`, 1)},
		{"host-scheme", strings.Replace(base, `hosts = ["test.example.com", "WWW.Test.Example.com."]`, `hosts = ["https://test.example.com"]`, 1)},
		{"host-port", strings.Replace(base, `hosts = ["test.example.com", "WWW.Test.Example.com."]`, `hosts = ["test.example.com:8080"]`, 1)},
		{"host-wildcard", strings.Replace(base, `hosts = ["test.example.com", "WWW.Test.Example.com."]`, `hosts = ["*.example.com"]`, 1)},
		{"host-duplicate", strings.Replace(base, `hosts = ["test.example.com", "WWW.Test.Example.com."]`, `hosts = ["test.example.com", "TEST.example.com"]`, 1)},
		{"base-url-scheme", strings.Replace(base, `base_url = "https://test.example.com"`, `base_url = "ftp://test.example.com"`, 1)},
		{"base-url-trailing-slash", strings.Replace(base, `base_url = "https://test.example.com"`, `base_url = "https://test.example.com/"`, 1)},
		{"no-pages", base[:strings.Index(base, "[[pages]]")]},
		{"duplicate-page-path", base + "\n[[pages]]\npath = \"/\"\ntemplate = \"home.html\"\ntitle = \"t\"\ndescription = \"d\"\nbody_class = \"c\"\n"},
		{"missing-template", strings.Replace(base, `template = "services.html"`, `template = "missing.html"`, 1)},
		{"missing-title", strings.Replace(base, "title = \"首页标题\"\n", "", 1)},
		{"missing-description", strings.Replace(base, "description = \"首页描述\"\n", "", 1)},
		{"missing-body-class", strings.Replace(base, "body_class = \"page-home\"\n", "", 1)},
		{"page-path-traversal", strings.Replace(base, `path = "/services"`, `path = "/../x"`, 1)},
		{"page-path-backslash", strings.Replace(base, `path = "/services"`, `path = "/a\\b"`, 1)},
		{"page-path-api", strings.Replace(base, `path = "/services"`, `path = "/api"`, 1)},
		{"page-path-api-prefix", strings.Replace(base, `path = "/services"`, `path = "/api/foo"`, 1)},
		{"reserved-data-key", base + "\nTitle = \"conflict\"\n"},
		{"unknown-site-field", strings.Replace(base, "default = true", "default = true\nfoo = \"bar\"", 1)},
		{"unknown-page-field", strings.Replace(base, "body_class = \"page-home\"", "body_class = \"page-home\"\nunknown = 1", 1)},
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
		if err := os.WriteFile(filepath.Join(dir, "site.toml"), []byte(strings.Replace(base, `template = "services.html"`, `template = "services.txt"`, 1)), 0o644); err != nil {
			t.Fatal(err)
		}
		writeFiles(t, dir, map[string]string{"templates/services.txt": "not html"})
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected error for non-html template")
		}
	})

	t.Run("template-exec-error-preserves-old-output", func(t *testing.T) {
		dir := makeValidTestSite(t)
		outDir := filepath.Join(t.TempDir(), "out")
		if err := generateSite(dir, outDir); err != nil {
			t.Fatalf("initial generateSite: %v", err)
		}
		oldHome := readFile(t, filepath.Join(outDir, "public", "index.html"))
		files := map[string]string{"templates/home.html": `{{len 5}}`}
		writeFiles(t, dir, files)
		if err := generateSite(dir, outDir); err == nil {
			t.Fatal("expected template exec error")
		}
		if got := readFile(t, filepath.Join(outDir, "public", "index.html")); got != oldHome {
			t.Fatal("failed generation changed previous output")
		}
	})

	t.Run("template-exec-error", func(t *testing.T) {
		dir := t.TempDir()
		files := map[string]string{"site.toml": base}
		for k, v := range validTestSiteFiles {
			files[k] = v
		}
		files["templates/home.html"] = `{{len 5}}`
		writeFiles(t, dir, files)
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatal("expected template exec error")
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
