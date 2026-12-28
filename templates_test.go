package main

import (
	"bytes"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"
)

func TestRenderTemplateMergeAndAutoVars(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"public/app.txt":      "asset-one",
		"templates/home.html": `<!doctype html><html><head><title>{{.Title}}</title><meta name="description" content="{{.Desc}}">{{if .JSONLD}}<script type="application/ld+json">{{.JSONLD}}</script>{{end}}</head><body>{{.Company.Name}}|{{.BaseURL}}|{{.AssetVersion}}|{{.Year}}|{{.Path}}|{{.Canonical}}|{{.OGImage}}|{{.Override}}</body></html>`,
		"index.js": `
app.get("/", function (ctx) {
  return ctx.render("home.html", {
    Title: "首页标题",
    Desc: "<desc>",
    Override: "passed",
    Company: { Name: "测试公司" },
    JSONLD: { "@type": "Organization", name: "X" }
  });
});
app.get("/override", function (ctx) {
  return ctx.render("home.html", { Title: "覆盖", Desc: "d", Path: "/custom", Canonical: "", Company: { Name: "测试公司" } });
});
app.get("/api/data", function () {
  return { hasAppData: typeof app.data, base: app.baseURL, asset: app.assetVersion };
});`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.BaseURL = "https://example.com"
	})
	asset := mustLoadSiteMeta(t, dir).AssetVersion

	rec := runtimeRequest(rt, http.MethodGet, "/", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("GET / => %d %q", rec.Code, rec.Body.String())
	}
	if ct := rec.Header().Get("Content-Type"); ct != "text/html; charset=utf-8" {
		t.Fatalf("GET / content-type = %q", ct)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-cache" {
		t.Fatalf("GET / cache-control = %q", cc)
	}
	body := rec.Body.String()
	for _, want := range []string{
		"<title>首页标题</title>",
		`content="&lt;desc&gt;"`,
		`<script type="application/ld+json">{"@type":"Organization","name":"X"}</script>`,
		"测试公司|https://example.com|" + asset + "|" + strconv.Itoa(time.Now().Year()) + "|/|https://example.com/|https://example.com/static/img/og-cover.png|passed",
	} {
		if !strings.Contains(body, want) {
			t.Fatalf("GET / body missing %q:\n%s", want, body)
		}
	}

	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/data", "", ""))
	if got["hasAppData"] != "undefined" || got["base"] != "https://example.com" || got["asset"] != asset {
		t.Fatalf("GET /api/data = %#v", got)
	}

	rec = runtimeRequest(rt, http.MethodGet, "/override", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /override => %d %q", rec.Code, rec.Body.String())
	}
	body = rec.Body.String()
	if !strings.Contains(body, "<title>覆盖</title>") || !strings.Contains(body, "测试公司|https://example.com|"+asset+"|") || !strings.Contains(body, "|/custom||https://example.com/static/img/og-cover.png|") {
		t.Fatalf("GET /override data/auto merge wrong:\n%s", body)
	}
}

func TestRenderTemplateErrorsAndValidation(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"templates/home.html": `{{.Title}}`,
		"templates/bad.html":  `{{len 5}}`,
		"index.js": `
app.get("/missing", function (ctx) { return ctx.render("missing.html", {}); });
app.get("/badname", function (ctx) { return ctx.render("../home.html", {}); });
app.get("/badname2", function (ctx) { return ctx.render("home.txt", {}); });
app.get("/baddata", function (ctx) { return ctx.render("home.html", "x"); });
app.get("/badstatus", function (ctx) { return ctx.render("home.html", {}, 600); });
app.get("/badexec", function (ctx) { return ctx.render("bad.html", {}); });
app.get("/ok404", function (ctx) { return ctx.render("home.html", { Title: "未找到" }, 404); });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })

	for _, target := range []string{"/missing", "/badname", "/badname2", "/baddata", "/badstatus", "/badexec"} {
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("%s => %d, want 500 (body %q)", target, rec.Code, rec.Body.String())
		}
		if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理失败" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}
	out := logBuf.String()
	for _, want := range []string{"site=testsite", "route=/missing", "route=/badexec"} {
		if !strings.Contains(out, want) {
			t.Fatalf("template error log missing %q:\n%s", want, out)
		}
	}

	rec := runtimeRequest(rt, http.MethodGet, "/ok404", "", "")
	if rec.Code != http.StatusNotFound || rec.Body.String() != "未找到" {
		t.Fatalf("GET /ok404 => %d %q", rec.Code, rec.Body.String())
	}
	if rec.Header().Get("Content-Type") != "text/html; charset=utf-8" || rec.Header().Get("Cache-Control") != "no-cache" {
		t.Fatalf("GET /ok404 headers = %v", rec.Header())
	}

	// 无 templates 目录的站点可以加载，但 ctx.render 返回 500。
	rt2 := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/only", function () { return { ok: true }; });
app.get("/render", function (ctx) { return ctx.render("home.html", {}); });`,
	}))
	if rec := runtimeRequest(rt2, http.MethodGet, "/api/only", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("no-template /api/only => %d", rec.Code)
	}
	if rec := runtimeRequest(rt2, http.MethodGet, "/render", "", ""); rec.Code != http.StatusInternalServerError {
		t.Fatalf("no-template render => %d, want 500", rec.Code)
	}
}

func TestRenderTemplateHotReload(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"templates/home.html": `v1 {{.Title}}`,
		"index.js":            `app.get("/", function (ctx) { return ctx.render("home.html", { Title: "t" }); });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	if rec := runtimeRequest(rt, http.MethodGet, "/", "", ""); rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "v1 t") {
		t.Fatalf("initial render => %d %q", rec.Code, rec.Body.String())
	}

	writeRuntimeFileChanged(t, dir, "templates/home.html", `v2 {{.Title}}`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/", "", "")
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), "v2 t")
	})

	writeRuntimeFileChanged(t, dir, "templates/home.html", `{{if .Title}}unclosed`, 2)
	waitFor(t, 3*time.Second, func() bool { return strings.Contains(logBuf.String(), "热重载失败") })
	if rec := runtimeRequest(rt, http.MethodGet, "/", "", ""); rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "v2 t") {
		t.Fatalf("failed template reload should keep old rendering => %d %q", rec.Code, rec.Body.String())
	}

	writeRuntimeFileChanged(t, dir, "templates/home.html", `v3 {{.Title}}`, 3)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/", "", "")
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), "v3 t")
	})
}

func TestNotFoundHandler(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"templates/404.html":  `custom-404 {{.Title}} {{.Path}}`,
		"public/index.html":   "home",
		"public/static/a.txt": "a",
		"index.js": `
app.static("/", "public");
app.get("/known", function () { return { ok: true }; });
app.notFound(function (ctx) {
  if (ctx.path === "/teapot") { return ctx.json(418, { teapot: true }); }
  return ctx.render("404.html", { Title: "未找到页面" }, 404);
});`,
	})
	rt := loadTestRuntime(t, dir)

	rec := runtimeRequest(rt, http.MethodGet, "/missing", "", "")
	if rec.Code != http.StatusNotFound || !strings.Contains(rec.Body.String(), "custom-404 未找到页面 /missing") {
		t.Fatalf("GET /missing => %d %q", rec.Code, rec.Body.String())
	}
	if rec.Header().Get("Content-Type") != "text/html; charset=utf-8" || rec.Header().Get("Cache-Control") != "no-cache" {
		t.Fatalf("notFound headers = %v", rec.Header())
	}
	if rec = runtimeRequest(rt, http.MethodHead, "/missing", "", ""); rec.Code != http.StatusNotFound || rec.Body.Len() != 0 {
		t.Fatalf("HEAD /missing => %d len=%d", rec.Code, rec.Body.Len())
	}
	if rec = runtimeRequest(rt, http.MethodGet, "/known", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("GET /known => %d", rec.Code)
	}
	if rec = runtimeRequest(rt, http.MethodGet, "/teapot", "", ""); rec.Code != http.StatusTeapot || decodeRuntimeJSON(t, rec)["teapot"] != true {
		t.Fatalf("GET /teapot => %d %q", rec.Code, rec.Body.String())
	}
	for _, target := range []string{"/api/unknown", "/api"} {
		rec = runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404", target, rec.Code)
		}
		if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口不存在" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}
	if rec = runtimeRequest(rt, http.MethodPost, "/missing", "", ""); rec.Code != http.StatusMethodNotAllowed || rec.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST /missing => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}
	if rec = runtimeRequest(rt, http.MethodPost, "/known", "", ""); rec.Code != http.StatusMethodNotAllowed || rec.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST /known => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}

	for _, tc := range []struct {
		name string
		js   string
	}{
		{"duplicate", `app.notFound(function () {}); app.notFound(function () {});`},
		{"non-function", `app.notFound("nope");`},
		{"runtime-register", `app.get("/api/bad", function () { app.notFound(function () {}); return { ok: true }; });`},
	} {
		t.Run(tc.name, func(t *testing.T) {
			site := writeRuntimeSite(t, map[string]string{"index.js": tc.js})
			rt := newSiteRuntime(runtimeConfig{SiteID: "testsite", SiteDir: site, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
			t.Cleanup(rt.Stop)
			err := rt.Load()
			if tc.name == "runtime-register" {
				if err != nil {
					t.Fatalf("Load: %v", err)
				}
				if rec := runtimeRequest(rt, http.MethodGet, "/api/bad", "", ""); rec.Code != http.StatusInternalServerError {
					t.Fatalf("runtime notFound register => %d, want 500", rec.Code)
				}
				return
			}
			if err == nil {
				t.Fatalf("%s: Load succeeded, want error", tc.name)
			}
		})
	}
}

func TestRuntimeGetterProxyErrorReturns500(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/getter", function () {
  return { get x() { throw new Error("boom"); } };
});
app.get("/api/jsongetter", function (ctx) {
  var o = {};
  Object.defineProperty(o, "x", { enumerable: true, get: function () { throw new Error("boom2"); } });
  return ctx.json(200, o);
});`,
	}), func(c *runtimeConfig) { c.Logger = logger })

	for _, target := range []string{"/api/getter", "/api/jsongetter"} {
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("%s => %d, want 500 (body %q)", target, rec.Code, rec.Body.String())
		}
		if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理失败" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}
	out := logBuf.String()
	for _, want := range []string{"site=testsite", "route=/api/getter", "route=/api/jsongetter"} {
		if !strings.Contains(out, want) {
			t.Fatalf("getter error log missing %q:\n%s", want, out)
		}
	}
}

func TestRenderTemplateHotReloadNewTemplate(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"templates/existing.html": `existing`,
		"index.js": `
app.get("/existing", function (ctx) { return ctx.render("existing.html", {}); });
app.get("/new", function (ctx) { return ctx.render("new.html", { Title: "N" }); });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	if rec := runtimeRequest(rt, http.MethodGet, "/new", "", ""); rec.Code != http.StatusInternalServerError {
		t.Fatalf("before new template exists /new => %d, want 500", rec.Code)
	}
	writeRuntimeFileChanged(t, dir, "templates/new.html", `new-template {{.Title}}`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/new", "", "")
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), "new-template N")
	})
	if err := os.Remove(filepath.Join(dir, "templates", "new.html")); err != nil {
		t.Fatal(err)
	}
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/new", "", "")
		return rec.Code == http.StatusInternalServerError
	})
}

func TestNotFoundHotReload(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.notFound(function (ctx) { return ctx.text(404, "nf1"); });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.WatchInterval = 20 * time.Millisecond })
	rt.StartWatcher()
	if rec := runtimeRequest(rt, http.MethodGet, "/missing", "", ""); rec.Code != http.StatusNotFound || rec.Body.String() != "nf1" {
		t.Fatalf("initial notFound => %d %q", rec.Code, rec.Body.String())
	}
	writeRuntimeFileChanged(t, dir, "index.js", `app.notFound(function (ctx) { return ctx.text(404, "nf2"); });`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/missing", "", "")
		return rec.Code == http.StatusNotFound && rec.Body.String() == "nf2"
	})
}

func TestRuntimeWatcherRefreshesSiteConfigAndAssetVersion(t *testing.T) {
	siteTOML := func(baseURL string) string {
		return "[site]\nid = \"testsite\"\nbase_url = \"" + baseURL + "\"\n\n[[site.domains]]\nhost = \"test.local\"\n\n[[site.domains]]\nhost = \"old.example\"\n\n[[site.domains]]\nhost = \"new.example\"\n"
	}
	dir := writeRuntimeSite(t, map[string]string{
		"site.toml":           siteTOML("https://old.example"),
		"public/app.txt":      "one",
		"templates/info.html": `{{.AssetVersion}}|{{.BaseURL}}|{{.Title}}`,
		"index.js": `
app.get("/", function (ctx) { return ctx.render("info.html", { Title: "t" }); });
app.get("/api/data", function () {
  return { base: app.baseURL, asset: app.assetVersion };
});`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
	})
	rt.StartWatcher()
	initialAsset := mustLoadSiteMeta(t, dir).AssetVersion
	if rec := runtimeRequest(rt, http.MethodGet, "/", "", ""); rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), initialAsset+"|https://old.example|t") {
		t.Fatalf("initial / => %d %q", rec.Code, rec.Body.String())
	}
	writeRuntimeFileChanged(t, dir, "site.toml", siteTOML("https://new.example"), 1)
	if err := os.WriteFile(filepath.Join(dir, "public", "app.txt"), []byte("two"), 0o644); err != nil {
		t.Fatal(err)
	}
	nextAsset := mustLoadSiteMeta(t, dir).AssetVersion
	if nextAsset == initialAsset {
		t.Fatalf("asset version did not change: %q", nextAsset)
	}
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/", "", "")
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), nextAsset+"|https://new.example|t")
	})
	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/data", "", ""))
	if got["base"] != "https://new.example" || got["asset"] != nextAsset {
		t.Fatalf("site.toml reload = %#v", got)
	}
}

type blockingResponseWriter struct {
	mu           sync.Mutex
	header       http.Header
	status       int
	body         bytes.Buffer
	writeStarted chan struct{}
	release      chan struct{}
	once         sync.Once
}

func newBlockingResponseWriter() *blockingResponseWriter {
	return &blockingResponseWriter{
		header:       make(http.Header),
		writeStarted: make(chan struct{}),
		release:      make(chan struct{}),
	}
}

func (w *blockingResponseWriter) Header() http.Header { return w.header }

func (w *blockingResponseWriter) WriteHeader(status int) {
	w.mu.Lock()
	if w.status == 0 {
		w.status = status
	}
	w.mu.Unlock()
}

func (w *blockingResponseWriter) Write(p []byte) (int, error) {
	w.once.Do(func() {
		close(w.writeStarted)
		<-w.release
	})
	w.mu.Lock()
	defer w.mu.Unlock()
	if w.status == 0 {
		w.status = http.StatusOK
	}
	return w.body.Write(p)
}

func TestRuntimeInFlightStaticRequestDuringStop(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js":          `app.static("/", "public");`,
		"public/index.html": "home-static",
	})
	rt := loadTestRuntime(t, dir)
	bw := newBlockingResponseWriter()
	done := make(chan struct{})
	go func() {
		defer close(done)
		req := httptest.NewRequest(http.MethodGet, "/", nil)
		req.Host = "test.example.com"
		rt.ServeHTTP(bw, req)
	}()
	select {
	case <-bw.writeStarted:
	case <-time.After(time.Second):
		t.Fatal("static request did not start writing")
	}
	stopDone := make(chan struct{})
	go func() {
		rt.Stop()
		close(stopDone)
	}()
	select {
	case <-stopDone:
		t.Fatal("Stop returned while an in-flight static request was still active")
	case <-time.After(30 * time.Millisecond):
	}
	close(bw.release)
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("static request did not complete")
	}
	bw.mu.Lock()
	status := bw.status
	body := bw.body.String()
	bw.mu.Unlock()
	if status != http.StatusOK || body != "home-static" {
		t.Fatalf("in-flight static response => %d %q", status, body)
	}
	select {
	case <-stopDone:
	case <-time.After(time.Second):
		t.Fatal("Stop did not finish after in-flight request completed")
	}
}

func TestRuntimeStopCancelsQueuedWorkQuickly(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/loop", function () { while (true) {} });
app.get("/api/ok", function () { return { ok: true }; });`,
	})
	rt := loadTestRuntime(t, dir) // default 2s timeout
	firstDone := make(chan int, 1)
	go func() {
		firstDone <- runtimeRequest(rt, http.MethodGet, "/api/loop", "", "").Code
	}()
	time.Sleep(50 * time.Millisecond)
	secondDone := make(chan int, 1)
	go func() {
		secondDone <- runtimeRequest(rt, http.MethodGet, "/api/ok", "", "").Code
	}()
	time.Sleep(20 * time.Millisecond)
	start := time.Now()
	rt.Stop()
	if elapsed := time.Since(start); elapsed > 800*time.Millisecond {
		t.Fatalf("Stop took too long: %v", elapsed)
	}
	for _, ch := range []chan int{firstDone, secondDone} {
		select {
		case <-ch:
		case <-time.After(time.Second):
			t.Fatal("queued request did not finish after Stop")
		}
	}
}

func TestRuntimeReloadStopsOldTimersBeforeNewTimers(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.every(5, function () { console.log("old-tick"); }); app.get("/api/state", function () { return { v: 1 }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	waitFor(t, 2*time.Second, func() bool { return strings.Contains(logBuf.String(), "old-tick") })
	writeRuntimeFileChanged(t, dir, "index.js", `app.every(5, function () { console.log("new-tick"); }); app.get("/api/state", function () { return { v: 2 }; });`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/state", "", "")
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), `"v":2`)
	})
	waitFor(t, 2*time.Second, func() bool { return strings.Contains(logBuf.String(), "new-tick") })
	time.Sleep(30 * time.Millisecond)
	out := logBuf.String()
	firstNew := strings.Index(out, "new-tick")
	if firstNew >= 0 && strings.Contains(out[firstNew:], "old-tick") {
		t.Fatalf("old timer kept firing after new timer started:\n%s", out)
	}
}

func TestRuntimeTimeoutHandshake(t *testing.T) {
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/busy", function () {
  var start = Date.now();
  while (Date.now() - start < 20) {}
  return { ok: true };
});
app.get("/api/loop", function () { while (true) {} });
app.get("/api/ok", function () { return { ok: true }; });`,
	}), func(c *runtimeConfig) { c.Timeout = 40 * time.Millisecond })

	for i := 0; i < 5; i++ {
		rec := runtimeRequest(rt, http.MethodGet, "/api/loop", "", "")
		if rec.Code != http.StatusGatewayTimeout {
			t.Fatalf("iteration %d loop => %d, want 504", i, rec.Code)
		}
		rec = runtimeRequest(rt, http.MethodGet, "/api/busy", "", "")
		if rec.Code != http.StatusOK && rec.Code != http.StatusGatewayTimeout {
			t.Fatalf("iteration %d busy => %d, want 200/504", i, rec.Code)
		}
		if rec = runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("iteration %d next ok => %d, want 200 (poisoned runtime)", i, rec.Code)
		}
	}
}
