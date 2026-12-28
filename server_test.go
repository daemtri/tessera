package main

import (
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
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
	all := make(map[string]string, len(files)+1)
	for k, v := range files {
		all[k] = v
	}
	if _, ok := all["index.js"]; !ok {
		all["index.js"] = `app.static("/", "public");`
	}
	for rel, content := range all {
		full := filepath.Join(dir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", rel, err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatalf("write %s: %v", rel, err)
		}
	}
}

func newTestServer(t *testing.T, root string, modify ...func(*ServerConfig)) *SiteServer {
	t.Helper()
	cfg := ServerConfig{
		SitesRoot:    root,
		Version:      "test-ver",
		Logger:       slog.New(slog.NewTextHandler(io.Discard, nil)),
		scanInterval: time.Nanosecond,
	}
	for _, fn := range modify {
		fn(&cfg)
	}
	srv := NewSiteServer(cfg)
	t.Cleanup(srv.Stop)
	return srv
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

func doJSONRequest(h http.Handler, method, host, target, body string, headers map[string]string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, target, strings.NewReader(body))
	req.Host = host
	for k, v := range headers {
		req.Header.Set(k, v)
	}
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	return rec
}

func decodeServerJSON(t *testing.T, rec *httptest.ResponseRecorder) map[string]any {
	t.Helper()
	var out map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("response is not JSON (code=%d): %v body=%q", rec.Code, err, rec.Body.String())
	}
	return out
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
	h := newTestServer(t, root).Handler()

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

	root2 := t.TempDir()
	writeSite(t, root2, "only-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "A-only",
	})
	h2 := newTestServer(t, root2).Handler()
	if rec := doRequest(h2, http.MethodGet, "unknown.example.com", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("unknown host without default = %d, want 404", rec.Code)
	}
	if rec := doRequest(h2, http.MethodGet, "unknown.example.com", "/api/x", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("unknown API host without default = %d, want 404", rec.Code)
	}
	if body := decodeServerJSON(t, doRequest(h2, http.MethodGet, "unknown.example.com", "/api/x", nil)); body["ok"] != false || body["error"] != "接口不存在" {
		t.Fatalf("unknown API host body = %#v", body)
	}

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
	h := newTestServer(t, root).Handler()

	if rec := doRequest(h, http.MethodGet, "a.com", "/", nil); rec.Code != 200 || rec.Body.String() != "home" {
		t.Fatalf("/ => %d %q", rec.Code, rec.Body.String())
	}
	if rec := doRequest(h, http.MethodGet, "a.com", "/", nil); rec.Header().Get("Cache-Control") != "no-cache" || !strings.Contains(rec.Header().Get("Content-Type"), "text/html") {
		t.Fatalf("html headers cache=%q content-type=%q", rec.Header().Get("Cache-Control"), rec.Header().Get("Content-Type"))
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
	if rec := doRequest(h, http.MethodPost, "a.com", "/", nil); rec.Code != http.StatusMethodNotAllowed || rec.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST static => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}

	root2 := t.TempDir()
	writeSite(t, root2, "site-b", SiteRuntimeMeta{Hosts: []string{"b.com"}}, map[string]string{
		"public/index.html": "home-b",
	})
	rec = doRequest(newTestServer(t, root2).Handler(), http.MethodGet, "b.com", "/missing", nil)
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
		"lib/contact.js":      "module.exports = { secret: 'server-code' };",
	})
	h := newTestServer(t, root).Handler()
	for _, target := range []string{
		"/server/contact.js",
		"/site.json",
		"/index.js",
		"/lib/contact.js",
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
	h := newTestServer(t, root, func(c *ServerConfig) {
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

func TestSiteServerAPIRouting(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "home",
		"index.js": `
app.static("/", "public");
app.get("/api/hello", function (ctx) { return { method: ctx.method, path: ctx.path, q: ctx.query.q }; });
app.post("/api/hello", function (ctx) { return ctx.json(201, { got: ctx.body }); });
app.any("/api/any", function (ctx) { return { any: ctx.method }; });`,
		"server/healthz.js": `module.exports = {};`,
	})
	h := newTestServer(t, root, func(c *ServerConfig) { c.Version = "1.2.3" }).Handler()

	rec := doRequest(h, http.MethodGet, "a.com", "/api/hello?q=x", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/hello => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeServerJSON(t, rec); got["method"] != "GET" || got["path"] != "/api/hello" || got["q"] != "x" {
		t.Fatalf("GET /api/hello body = %#v", got)
	}

	rec = doJSONRequest(h, http.MethodPost, "a.com", "/api/hello", `{"a":1}`, map[string]string{"Content-Type": "application/json"})
	if rec.Code != http.StatusCreated {
		t.Fatalf("POST /api/hello => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeServerJSON(t, rec); got["got"].(map[string]any)["a"] != float64(1) {
		t.Fatalf("POST /api/hello body = %#v", got)
	}

	rec = doRequest(h, http.MethodPut, "a.com", "/api/hello", nil)
	if rec.Code != http.StatusMethodNotAllowed || rec.Header().Get("Allow") != "GET, HEAD, POST" {
		t.Fatalf("PUT /api/hello => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}
	if body := decodeServerJSON(t, rec); body["ok"] != false {
		t.Fatalf("PUT /api/hello body = %#v", body)
	}

	rec = doRequest(h, http.MethodDelete, "a.com", "/api/any", nil)
	if rec.Code != http.StatusOK || decodeServerJSON(t, rec)["any"] != "DELETE" {
		t.Fatalf("DELETE /api/any => %d %q", rec.Code, rec.Body.String())
	}

	for _, target := range []string{"/api/x", "/api"} {
		rec = doRequest(h, http.MethodGet, "a.com", target, nil)
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404", target, rec.Code)
		}
		if body := decodeServerJSON(t, rec); body["ok"] != false || body["error"] != "接口不存在" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}
	rec = doRequest(h, http.MethodGet, "a.com", "/api/healthz", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"version":"1.2.3"`) {
		t.Fatalf("healthz => %d %q", rec.Code, rec.Body.String())
	}
}

func TestSiteServerPreservesRuntimeStateOnRescan(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "home",
		"index.js": `
var starts = 0;
starts++;
var hits = 0;
app.static("/", "public");
app.get("/api/state", function () { hits++; return { starts: starts, hits: hits }; });`,
	})
	h := newTestServer(t, root).Handler()
	if got := decodeServerJSON(t, doRequest(h, http.MethodGet, "a.com", "/api/state", nil)); got["hits"] != float64(1) || got["starts"] != float64(1) {
		t.Fatalf("first state = %#v", got)
	}

	writeSite(t, root, "site-c", SiteRuntimeMeta{Hosts: []string{"c.com"}}, map[string]string{
		"public/index.html": "C-home",
	})
	if rec := doRequest(h, http.MethodGet, "c.com", "/", nil); rec.Code != http.StatusOK || rec.Body.String() != "C-home" {
		t.Fatalf("rescan c.com => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeServerJSON(t, doRequest(h, http.MethodGet, "a.com", "/api/state", nil)); got["hits"] != float64(2) || got["starts"] != float64(1) {
		t.Fatalf("state after rescan = %#v, want preserved hits=2 starts=1", got)
	}
}

func TestSiteServerMissingIndexReturns500(t *testing.T) {
	root := t.TempDir()
	dir := filepath.Join(root, "broken")
	if err := os.MkdirAll(filepath.Join(dir, "public"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "site.json"), []byte(`{"id":"broken","hosts":["broken.local"],"default":false}`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "public", "index.html"), []byte("home"), 0o644); err != nil {
		t.Fatal(err)
	}
	h := newTestServer(t, root).Handler()
	rec := doRequest(h, http.MethodGet, "broken.local", "/", nil)
	if rec.Code != http.StatusInternalServerError || !strings.Contains(rec.Body.String(), "站点服务暂不可用") {
		t.Fatalf("missing index / => %d %q", rec.Code, rec.Body.String())
	}
	rec = doRequest(h, http.MethodGet, "broken.local", "/api/x", nil)
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("missing index /api/x => %d", rec.Code)
	}
	if body := decodeServerJSON(t, rec); body["ok"] != false || body["error"] != "站点服务不可用" {
		t.Fatalf("missing index api body = %#v", body)
	}
}

func TestSiteServerHotReloadThroughServer(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "home",
		"index.js":          `app.static("/", "public"); app.get("/api/v", function () { return { version: "v1" }; });`,
	})
	h := newTestServer(t, root, func(c *ServerConfig) { c.watchInterval = 20 * time.Millisecond }).Handler()
	if got := decodeServerJSON(t, doRequest(h, http.MethodGet, "a.com", "/api/v", nil)); got["version"] != "v1" {
		t.Fatalf("initial /api/v = %#v", got)
	}
	writeRuntimeFileChanged(t, filepath.Join(root, "site-a"), "index.js",
		`app.static("/", "public"); app.get("/api/v", function () { return { version: "v2" }; });`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := doRequest(h, http.MethodGet, "a.com", "/api/v", nil)
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		return json.Unmarshal(rec.Body.Bytes(), &got) == nil && got["version"] == "v2"
	})

	root2 := t.TempDir()
	writeSite(t, root2, "broken", SiteRuntimeMeta{Hosts: []string{"broken.local"}}, map[string]string{
		"public/index.html": "home",
		"index.js":          `app.get("/api/x", function () {`,
	})
	h2 := newTestServer(t, root2, func(c *ServerConfig) { c.watchInterval = 20 * time.Millisecond }).Handler()
	if rec := doRequest(h2, http.MethodGet, "broken.local", "/api/x", nil); rec.Code != http.StatusInternalServerError {
		t.Fatalf("broken site /api/x => %d, want 500", rec.Code)
	}
	writeRuntimeFileChanged(t, filepath.Join(root2, "broken"), "index.js",
		`app.get("/api/x", function () { return { ok: true }; });`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := doRequest(h2, http.MethodGet, "broken.local", "/api/x", nil)
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		return json.Unmarshal(rec.Body.Bytes(), &got) == nil && got["ok"] == true
	})
}

func TestSiteRegistryRescanThrottleAndRemoval(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "A-home",
	})
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	srv := newTestServer(t, root, func(c *ServerConfig) {
		c.scanInterval = time.Hour
		c.Logger = logger
	})
	h := srv.Handler()

	fakeNow := time.Date(2026, 12, 27, 12, 0, 0, 0, time.Local)
	srv.registry.mu.Lock()
	srv.registry.now = func() time.Time { return fakeNow }
	srv.registry.lastScan = fakeNow
	srv.registry.mu.Unlock()

	writeSite(t, root, "site-c", SiteRuntimeMeta{Hosts: []string{"c.com"}}, map[string]string{
		"public/index.html": "C-home",
	})
	if rec := doRequest(h, http.MethodGet, "c.com", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("immediate unknown host should not rescan within interval: %d %q", rec.Code, rec.Body.String())
	}
	fakeNow = fakeNow.Add(2 * time.Hour)
	if rec := doRequest(h, http.MethodGet, "c.com", "/", nil); rec.Code != http.StatusOK || rec.Body.String() != "C-home" {
		t.Fatalf("rescan after interval => %d %q", rec.Code, rec.Body.String())
	}

	writeSite(t, root, "site-d", SiteRuntimeMeta{Hosts: []string{"d.com"}}, map[string]string{
		"public/index.html": "D-home",
		"index.js":          `app.static("/", "public"); app.every(10, function () { console.log("d-tick"); });`,
	})
	fakeNow = fakeNow.Add(2 * time.Hour)
	if rec := doRequest(h, http.MethodGet, "d.com", "/", nil); rec.Code != http.StatusOK || rec.Body.String() != "D-home" {
		t.Fatalf("discover d.com => %d %q", rec.Code, rec.Body.String())
	}
	waitFor(t, 2*time.Second, func() bool { return strings.Contains(logBuf.String(), "d-tick") })
	if err := os.Remove(filepath.Join(root, "site-d", "site.json")); err != nil {
		t.Fatal(err)
	}
	fakeNow = fakeNow.Add(2 * time.Hour)
	if rec := doRequest(h, http.MethodGet, "trigger.invalid", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("trigger rescan unknown host => %d, want 404", rec.Code)
	}
	if err := os.RemoveAll(filepath.Join(root, "site-d")); err != nil {
		t.Fatalf("remove site-d after rescan: %v", err)
	}
	if rec := doRequest(h, http.MethodGet, "d.com", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("removed site host => %d, want 404", rec.Code)
	}
	time.Sleep(30 * time.Millisecond)
	before := strings.Count(logBuf.String(), "d-tick")
	time.Sleep(60 * time.Millisecond)
	after := strings.Count(logBuf.String(), "d-tick")
	if after != before {
		t.Fatalf("removed site timer kept firing: before=%d after=%d", before, after)
	}
}

func TestSiteRegistryDuplicateIDAndInvalidMeta(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "a", SiteRuntimeMeta{ID: "dup", Hosts: []string{"dup-a.local"}}, map[string]string{
		"public/index.html": "dup-a-home",
	})
	writeSite(t, root, "b", SiteRuntimeMeta{ID: "dup", Hosts: []string{"dup-b.local"}}, map[string]string{
		"public/index.html": "dup-b-home",
		"index.js":          `app.static("/", "public"); app.every(10, function () { console.log("dup-b-tick"); });`,
	})
	writeSite(t, root, "c-empty-hosts", SiteRuntimeMeta{ID: "emptyhosts", Hosts: []string{}}, map[string]string{
		"public/index.html": "bad",
		"index.js":          `app.every(10, function () { console.log("bad-emptyhosts-tick"); });`,
	})
	writeSite(t, root, "d-wildcard", SiteRuntimeMeta{ID: "wildcard", Hosts: []string{"*.example.com"}}, map[string]string{
		"public/index.html": "bad",
		"index.js":          `app.every(10, function () { console.log("bad-wildcard-tick"); });`,
	})
	writeSite(t, root, "e-bad-id", SiteRuntimeMeta{ID: "Bad ID", Hosts: []string{"badid.local"}}, map[string]string{
		"public/index.html": "bad",
		"index.js":          `app.every(10, function () { console.log("bad-id-tick"); });`,
	})
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	srv := newTestServer(t, root, func(c *ServerConfig) { c.Logger = logger })
	h := srv.Handler()

	if rec := doRequest(h, http.MethodGet, "dup-a.local", "/", nil); rec.Code != http.StatusOK || rec.Body.String() != "dup-a-home" {
		t.Fatalf("dup-a host => %d %q", rec.Code, rec.Body.String())
	}
	for _, host := range []string{"dup-b.local", "emptyhosts.local", "wildcard.example.com", "badid.local"} {
		if rec := doRequest(h, http.MethodGet, host, "/", nil); rec.Code != http.StatusNotFound {
			t.Fatalf("invalid/skipped host %s => %d, want 404", host, rec.Code)
		}
	}
	time.Sleep(60 * time.Millisecond)
	out := logBuf.String()
	for _, badTick := range []string{"dup-b-tick", "bad-emptyhosts-tick", "bad-wildcard-tick", "bad-id-tick"} {
		if strings.Contains(out, badTick) {
			t.Fatalf("skipped site timer %q ran:\n%s", badTick, out)
		}
	}
	for _, wantLog := range []string{"站点 id 重复", "站点 Host 无效", "站点 id 无效"} {
		if !strings.Contains(out, wantLog) {
			t.Fatalf("log missing %q:\n%s", wantLog, out)
		}
	}
	srv.Stop()
	if err := os.RemoveAll(root); err != nil {
		t.Fatalf("runtime/handle leaked after Stop: %v", err)
	}
}

func TestSiteRegistryConcurrentRescanDoesNotBlockKnownHost(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{Hosts: []string{"a.com"}}, map[string]string{
		"public/index.html": "home",
		"index.js":          `app.static("/", "public"); app.get("/api/ok", function () { return { ok: true }; });`,
	})
	h := newTestServer(t, root, func(c *ServerConfig) {
		c.runtimeTimeout = 300 * time.Millisecond
	}).Handler()

	writeSite(t, root, "slow", SiteRuntimeMeta{Hosts: []string{"slow.local"}}, map[string]string{
		"public/index.html": "slow",
		"index.js":          `while (true) {}`,
	})
	slowDone := make(chan int, 1)
	go func() {
		rec := doRequest(h, http.MethodGet, "slow.local", "/", nil)
		slowDone <- rec.Code
	}()
	time.Sleep(40 * time.Millisecond)
	start := time.Now()
	rec := doRequest(h, http.MethodGet, "a.com", "/api/ok", nil)
	elapsed := time.Since(start)
	if rec.Code != http.StatusOK {
		t.Fatalf("known host during slow rescan => %d %q", rec.Code, rec.Body.String())
	}
	if elapsed > 120*time.Millisecond {
		t.Fatalf("known host blocked by slow rescan for %v", elapsed)
	}
	select {
	case code := <-slowDone:
		if code != http.StatusInternalServerError {
			t.Fatalf("slow site request => %d, want 500", code)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("slow rescan request did not finish")
	}
}

func TestSiteRegistryScanFailureThrottled(t *testing.T) {
	root := t.TempDir()
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	srv := newTestServer(t, root, func(c *ServerConfig) {
		c.scanInterval = time.Hour
		c.Logger = logger
	})
	h := srv.Handler()
	if err := os.RemoveAll(root); err != nil {
		t.Fatal(err)
	}
	fakeNow := time.Date(2026, 12, 28, 12, 0, 0, 0, time.Local)
	srv.registry.mu.Lock()
	srv.registry.now = func() time.Time { return fakeNow }
	srv.registry.lastScan = fakeNow.Add(-2 * time.Hour)
	srv.registry.mu.Unlock()

	if rec := doRequest(h, http.MethodGet, "unknown.local", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("unknown host with missing root => %d, want 404", rec.Code)
	}
	if got := strings.Count(logBuf.String(), "扫描站点目录失败"); got != 1 {
		t.Fatalf("scan failure log count = %d, want 1:\n%s", got, logBuf.String())
	}
	if rec := doRequest(h, http.MethodGet, "unknown2.local", "/", nil); rec.Code != http.StatusNotFound {
		t.Fatalf("second unknown host => %d", rec.Code)
	}
	if got := strings.Count(logBuf.String(), "扫描站点目录失败"); got != 1 {
		t.Fatalf("failed scan not throttled: log count = %d, want 1:\n%s", got, logBuf.String())
	}
	fakeNow = fakeNow.Add(2 * time.Hour)
	_ = doRequest(h, http.MethodGet, "unknown3.local", "/", nil)
	if got := strings.Count(logBuf.String(), "扫描站点目录失败"); got != 2 {
		t.Fatalf("scan should retry after interval: log count = %d, want 2:\n%s", got, logBuf.String())
	}
}

func TestSiteRegistryRescanRefreshesSiteJSON(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{
		ID:           "site-a",
		Hosts:        []string{"a.com"},
		BaseURL:      "https://old.example",
		AssetVersion: "v1",
		Data:         map[string]any{"Company": map[string]any{"Name": "old"}},
	}, map[string]string{
		"templates/info.html": `{{.Company.Name}}|{{.AssetVersion}}|{{.BaseURL}}`,
		"index.js": `
app.get("/", function (ctx) { return ctx.render("info.html", { Title: "t" }); });
app.get("/api/data", function () {
  return { company: app.data.Company.Name, base: app.baseURL, asset: app.assetVersion };
});`,
	})
	srv := newTestServer(t, root)
	h := srv.Handler()
	if rec := doRequest(h, http.MethodGet, "a.com", "/", nil); rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "old|v1|https://old.example") {
		t.Fatalf("initial / => %d %q", rec.Code, rec.Body.String())
	}
	meta := SiteRuntimeMeta{
		ID:           "site-a",
		Hosts:        []string{"a.com"},
		BaseURL:      "https://new.example",
		AssetVersion: "v2",
		Data:         map[string]any{"Company": map[string]any{"Name": "new"}},
	}
	raw, err := json.MarshalIndent(meta, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "site-a", "site.json"), append(raw, '\n'), 0o644); err != nil {
		t.Fatal(err)
	}
	srv.registry.mu.Lock()
	srv.registry.lastScan = time.Time{}
	srv.registry.mu.Unlock()
	_ = doRequest(h, http.MethodGet, "unknown.local", "/", nil) // trigger rescan
	rec := doRequest(h, http.MethodGet, "a.com", "/", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "new|v2|https://new.example") {
		t.Fatalf("after site.json change / => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeServerJSON(t, doRequest(h, http.MethodGet, "a.com", "/api/data", nil))
	if got["company"] != "new" || got["base"] != "https://new.example" || got["asset"] != "v2" {
		t.Fatalf("/api/data after site.json change = %#v", got)
	}
}

func TestSiteRegistryRescanRefreshesDatabaseConfig(t *testing.T) {
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{
		ID:    "site-a",
		Hosts: []string{"a.com"},
		Databases: map[string]*SiteDatabaseConfig{
			"main": {
				Driver:          "sqlite",
				DSNEnv:          "XINFU_DB_DSN",
				Default:         true,
				MaxOpenConns:    10,
				MaxIdleConns:    5,
				ConnMaxLifetime: "30m",
				ConnMaxIdleTime: "5m",
			},
		},
	}, map[string]string{
		"index.js": `app.get("/", function () { return { ok: true }; });`,
	})
	srv := newTestServer(t, root)
	h := srv.Handler()
	if rec := doRequest(h, http.MethodGet, "a.com", "/", nil); rec.Code != http.StatusOK {
		t.Fatalf("initial / => %d", rec.Code)
	}
	oldRT := srv.registry.sites["site-a"].rt
	if oldRT == nil {
		t.Fatal("missing initial runtime")
	}

	// Unchanged site.json keeps the existing runtime and state.
	srv.registry.mu.Lock()
	srv.registry.lastScan = time.Time{}
	srv.registry.mu.Unlock()
	_ = doRequest(h, http.MethodGet, "unknown.local", "/", nil)
	if got := srv.registry.sites["site-a"].rt; got != oldRT {
		t.Fatal("unchanged database config should keep runtime")
	}

	meta := SiteRuntimeMeta{
		ID:    "site-a",
		Hosts: []string{"a.com"},
		Databases: map[string]*SiteDatabaseConfig{
			"main": {
				Driver:          "sqlite",
				DSNEnv:          "OTHER_DB_DSN",
				ReadDSNEnvs:     []string{"READ_DSN_1", "READ_DSN_2"},
				Default:         true,
				MaxOpenConns:    3,
				MaxIdleConns:    1,
				ConnMaxLifetime: "1h",
				ConnMaxIdleTime: "1m",
			},
		},
	}
	raw, err := json.MarshalIndent(meta, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "site-a", "site.json"), raw, 0o644); err != nil {
		t.Fatal(err)
	}
	srv.registry.mu.Lock()
	srv.registry.lastScan = time.Time{}
	srv.registry.mu.Unlock()
	_ = doRequest(h, http.MethodGet, "unknown.local", "/", nil)
	newRT := srv.registry.sites["site-a"].rt
	if newRT == nil || newRT == oldRT {
		t.Fatal("changed database config should recreate runtime")
	}
	if rec := doRequest(h, http.MethodGet, "a.com", "/", nil); rec.Code != http.StatusOK {
		t.Fatalf("after database config change / => %d", rec.Code)
	}
}

func TestXinfuTemplateHotReloadThroughServer(t *testing.T) {
	root := t.TempDir()
	siteDir := filepath.Join(root, "guizhouxinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), siteDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	h := newTestServer(t, root, func(c *ServerConfig) {
		c.watchInterval = 20 * time.Millisecond
		c.Logger = logger
	}).Handler()

	if rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", "/", nil); rec.Code != http.StatusOK {
		t.Fatalf("initial GET / => %d", rec.Code)
	}
	tplPath := filepath.Join(siteDir, "templates", "home.html")
	baseTpl, err := os.ReadFile(tplPath)
	if err != nil {
		t.Fatal(err)
	}
	writeRuntimeFileChanged(t, siteDir, "templates/home.html", string(baseTpl)+"\n<div data-tpl=\"v1\"></div>", 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", "/", nil)
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), `data-tpl="v1"`)
	})

	writeRuntimeFileChanged(t, siteDir, "templates/home.html", `{{if .Title}}unclosed`, 2)
	waitFor(t, 3*time.Second, func() bool { return strings.Contains(logBuf.String(), "热重载失败") })
	rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", "/", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `data-tpl="v1"`) {
		t.Fatalf("failed template reload should keep old page: %d", rec.Code)
	}

	writeRuntimeFileChanged(t, siteDir, "templates/home.html", string(baseTpl)+"\n<div data-tpl=\"v2\"></div>", 3)
	waitFor(t, 3*time.Second, func() bool {
		rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", "/", nil)
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), `data-tpl="v2"`)
	})
}
