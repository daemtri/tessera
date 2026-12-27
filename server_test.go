package main

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func writeSite(t *testing.T, root, id string, meta SiteRuntimeMeta, files map[string]string) {
	t.Helper()
	dir := filepath.Join(root, id)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatalf("mkdir site: %v", err)
	}
	if meta.ID == "" {
		meta.ID = id
	}
	b, err := json.Marshal(meta)
	if err != nil {
		t.Fatalf("marshal site meta: %v", err)
	}
	if err := os.WriteFile(filepath.Join(dir, "site.json"), b, 0o644); err != nil {
		t.Fatalf("write site.json: %v", err)
	}
	for rel, content := range files {
		full := filepath.Join(dir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", rel, err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatalf("write %s: %v", rel, err)
		}
	}
}

func newTestServer(root string, modify ...func(*ServerConfig)) *SiteServer {
	cfg := ServerConfig{SitesRoot: root, Version: "test-ver"}
	for _, fn := range modify {
		fn(&cfg)
	}
	return NewSiteServer(cfg)
}

func doRequest(h http.Handler, method, host, target string, headers map[string]string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, target, nil)
	req.Host = host
	for k, v := range headers {
		req.Header.Set(k, v)
	}
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	return rec
}

func TestNormalizeRequestHost(t *testing.T) {
	cases := map[string]string{
		"Example.COM":         "example.com",
		"WWW.A.COM:8080":      "www.a.com",
		" example.com. ":      "example.com",
		"[::1]:8080":          "::1",
		"sub.example.com:443": "sub.example.com",
		"":                    "",
	}
	for in, want := range cases {
		if got := normalizeRequestHost(in); got != want {
			t.Fatalf("normalizeRequestHost(%q) = %q, want %q", in, got, want)
		}
	}
}

func TestSiteServerHostRouting(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com", "www.a.com"}}, map[string]string{
		"public/index.html": "A-home",
	})
	writeSite(t, root, "site-b", SiteRuntimeMeta{Hosts: []string{"b.com"}, Default: true}, map[string]string{
		"public/index.html": "B-home",
	})
	srv := newTestServer(root)
	h := srv.Handler()

	cases := []struct {
		host string
		want string
	}{
		{"a.com", "A-home"},
		{"WWW.A.COM:8080", "A-home"},
		{"b.com", "B-home"},
		{"unknown.example.com", "B-home"},
	}
	for _, tc := range cases {
		rec := doRequest(h, http.MethodGet, tc.host, "/", nil)
		if rec.Code != http.StatusOK || rec.Body.String() != tc.want {
			t.Fatalf("host %q => code=%d body=%q, want 200 %q", tc.host, rec.Code, rec.Body.String(), tc.want)
		}
	}

	// 无默认站点时未知 Host 返回 404。
	root2 := t.TempDir()
	writeSite(t, root2, "only-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "A-only",
	})
	h2 := newTestServer(root2).Handler()
	if rec := doRequest(h2, http.MethodGet, "unknown.example.com", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("unknown host without default = %d, want 404", rec.Code)
	}

	// 新增站点目录后，未知 Host 触发重扫即可访问，无需重建 server。
	writeSite(t, root, "site-c", SiteRuntimeMeta{Hosts: []string{"c.com"}}, map[string]string{
		"public/index.html": "C-home",
	})
	if rec := doRequest(h, http.MethodGet, "c.com", "/", nil); rec.Code != http.StatusOK || rec.Body.String() != "C-home" {
		t.Fatalf("rescan host c.com => code=%d body=%q", rec.Code, rec.Body.String())
	}
}

func TestSiteServerStaticCleanURLsAnd404(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html":          "home",
		"public/services/index.html": "services-page",
		"public/static/css/site.css": "body{color:red}",
		"public/sitemap.xml":         "<urlset/>",
		"public/404.html":            "custom-404",
		"public/static/img/logo.svg": "<svg/>",
	})
	h := newTestServer(root).Handler()

	if rec := doRequest(h, http.MethodGet, "a.com", "/", nil); rec.Code != 200 || rec.Body.String() != "home" {
		t.Fatalf("/ => %d %q", rec.Code, rec.Body.String())
	}
	for _, target := range []string{"/services", "/services/"} {
		if rec := doRequest(h, http.MethodGet, "a.com", target, nil); rec.Code != 200 || rec.Body.String() != "services-page" {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
	}
	rec := doRequest(h, http.MethodGet, "a.com", "/static/css/site.css", nil)
	if rec.Code != 200 || !strings.Contains(rec.Header().Get("Content-Type"), "text/css") || rec.Header().Get("Cache-Control") != "public, max-age=31536000, immutable" {
		t.Fatalf("css => %d type=%q cache=%q", rec.Code, rec.Header().Get("Content-Type"), rec.Header().Get("Cache-Control"))
	}
	rec = doRequest(h, http.MethodGet, "a.com", "/sitemap.xml", nil)
	if rec.Code != 200 || rec.Header().Get("Cache-Control") != "public, max-age=3600" || !strings.Contains(rec.Header().Get("Content-Type"), "xml") {
		t.Fatalf("sitemap => %d type=%q cache=%q", rec.Code, rec.Header().Get("Content-Type"), rec.Header().Get("Cache-Control"))
	}
	if rec := doRequest(h, http.MethodGet, "a.com", "/missing", nil); rec.Code != 404 || rec.Body.String() != "custom-404" {
		t.Fatalf("missing => %d %q", rec.Code, rec.Body.String())
	}
	if rec := doRequest(h, http.MethodHead, "a.com", "/missing", nil); rec.Code != 404 || rec.Body.Len() != 0 {
		t.Fatalf("HEAD missing => %d len=%d", rec.Code, rec.Body.Len())
	}

	// 无 404.html 的站点回退到默认 404。
	root2 := t.TempDir()
	writeSite(t, root2, "site-b", SiteRuntimeMeta{Hosts: []string{"b.com"}}, map[string]string{
		"public/index.html": "home-b",
	})
	rec = doRequest(newTestServer(root2).Handler(), http.MethodGet, "b.com", "/missing", nil)
	if rec.Code != 404 || strings.Contains(rec.Body.String(), "home-b") {
		t.Fatalf("no-404-file => %d %q", rec.Code, rec.Body.String())
	}
}

func TestSiteServerBlocksServerAndTraversal(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html":   "home",
		"public/404.html":     "not-found",
		"public/static/a.svg": "<svg/>",
		"server/contact.js":   "module.exports = { secret: 'server-code' };",
	})
	// 在站点根目录放 site.json 已在 writeSite 中写入。
	h := newTestServer(root).Handler()
	for _, target := range []string{
		"/server/contact.js",
		"/site.json",
		"/../site.json",
		"/%2e%2e/site.json",
		"/..%5Csite.json",
		"/static/",
	} {
		rec := doRequest(h, http.MethodGet, "a.com", target, nil)
		body := rec.Body.String()
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => code %d, want 404 (body %q)", target, rec.Code, body)
		}
		for _, leak := range []string{"module.exports", `"hosts"`, "<svg/>"} {
			if strings.Contains(body, leak) {
				t.Fatalf("%s leaked %q in body %q", target, leak, body)
			}
		}
	}
}

func TestSiteServerSecurityGzipRedirectHealthz(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html":          "<html><body>" + strings.Repeat("hello ", 100) + "</body></html>",
		"public/services/index.html": "services",
	})
	h := newTestServer(root, func(c *ServerConfig) {
		c.BaseURL = "https://example.com"
		c.Version = "9.9.9"
	}).Handler()

	rec := doRequest(h, http.MethodGet, "a.com", "/", map[string]string{"Accept-Encoding": "gzip"})
	if rec.Code != 200 || rec.Header().Get("Content-Encoding") != "gzip" {
		t.Fatalf("gzip response code=%d encoding=%q", rec.Code, rec.Header().Get("Content-Encoding"))
	}
	for header, want := range map[string]string{
		"X-Content-Type-Options": "nosniff",
		"X-Frame-Options":        "DENY",
		"Referrer-Policy":        "strict-origin-when-cross-origin",
		"Permissions-Policy":     "camera=(), microphone=(), geolocation=()",
	} {
		if got := rec.Header().Get(header); got != want {
			t.Fatalf("header %s = %q, want %q", header, got, want)
		}
	}
	if csp := rec.Header().Get("Content-Security-Policy"); !strings.Contains(csp, "default-src 'self'") {
		t.Fatalf("CSP = %q", csp)
	}

	rec = doRequest(h, http.MethodGet, "a.com", "/services?x=1", map[string]string{"X-Forwarded-Proto": "http"})
	if rec.Code != http.StatusMovedPermanently || rec.Header().Get("Location") != "https://example.com/services?x=1" {
		t.Fatalf("redirect GET => %d %q", rec.Code, rec.Header().Get("Location"))
	}
	rec = doRequest(h, http.MethodPost, "a.com", "/api/contact", map[string]string{"X-Forwarded-Proto": "http"})
	if rec.Code != http.StatusPermanentRedirect || rec.Header().Get("Location") != "https://example.com/api/contact" {
		t.Fatalf("redirect POST => %d %q", rec.Code, rec.Header().Get("Location"))
	}

	rec = doRequest(h, http.MethodGet, "a.com", "/api/healthz", map[string]string{"X-Forwarded-Proto": "http"})
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"version":"9.9.9"`) {
		t.Fatalf("healthz => %d %q", rec.Code, rec.Body.String())
	}
	rec = doRequest(h, http.MethodPost, "a.com", "/api/healthz", nil)
	if rec.Code != http.StatusMethodNotAllowed || !strings.Contains(rec.Header().Get("Allow"), "GET") {
		t.Fatalf("POST healthz => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}
	rec = doRequest(h, http.MethodPost, "a.com", "/", nil)
	if rec.Code != http.StatusMethodNotAllowed || rec.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST static => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}
}

func TestSiteServerAPIPlaceholder(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "home",
	})
	h := newTestServer(root).Handler()
	for _, target := range []string{"/api/x", "/api"} {
		rec := doRequest(h, http.MethodGet, "a.com", target, nil)
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404", target, rec.Code)
		}
		var body map[string]any
		if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil || body["ok"] != false {
			t.Fatalf("%s body = %q, err=%v", target, rec.Body.String(), err)
		}
	}
	rec := doRequest(h, http.MethodGet, "a.com", "/api/healthz", nil)
	if rec.Code != 200 {
		t.Fatalf("healthz => %d", rec.Code)
	}
}

func TestResolveStaticFile(t *testing.T) {
	public := t.TempDir()
	if err := os.MkdirAll(filepath.Join(public, "services"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(public, "index.html"), []byte("i"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(public, "services", "index.html"), []byte("s"), 0o644); err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		target string
		ok     bool
		want   string
	}{
		{"/", true, "index.html"},
		{"/services", true, filepath.Join("services", "index.html")},
		{"/services/", true, filepath.Join("services", "index.html")},
		{"/../index.html", false, ""},
		{"/missing", false, ""},
		{"/static/", false, ""},
		{"/..\\index.html", false, ""},
	}
	for _, tc := range cases {
		got, ok := resolveStaticFile(public, tc.target)
		if ok != tc.ok {
			t.Fatalf("resolveStaticFile(%q) ok=%v, want %v (path=%q)", tc.target, ok, tc.ok, got)
		}
		if ok {
			rel, _ := filepath.Rel(public, got)
			if rel != tc.want {
				t.Fatalf("resolveStaticFile(%q) = %q, want rel %q", tc.target, rel, tc.want)
			}
		}
	}
}
