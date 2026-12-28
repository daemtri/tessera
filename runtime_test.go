package main

import (
	"bytes"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

func writeRuntimeSite(t *testing.T, files map[string]string) string {
	t.Helper()
	dir := t.TempDir()
	writeRuntimeSiteAt(t, dir, files)
	return dir
}

func writeRuntimeSiteAt(t *testing.T, dir string, files map[string]string) {
	t.Helper()
	converted := make(map[string]string, len(files)+1)
	hasConfig := false
	for rel, content := range files {
		if rel == "site.json" {
			if _, hasTOML := files["site.toml"]; hasTOML {
				continue
			}
			var meta SiteRuntimeMeta
			if err := json.Unmarshal([]byte(content), &meta); err == nil {
				if meta.ID == "" {
					meta.ID = "testsite"
				}
				if len(meta.Hosts) == 0 && len(meta.Certificates) == 0 {
					meta.Hosts = []string{"test.example.com"}
				}
				meta = prepareTestSiteMeta(meta, "testsite")
				converted["site.toml"] = siteMetaTOML(meta)
			} else {
				converted["site.toml"] = content
			}
			hasConfig = true
			continue
		}
		if rel == "site.toml" {
			hasConfig = true
		}
		converted[rel] = content
	}
	if !hasConfig {
		if _, err := os.Stat(filepath.Join(dir, "site.toml")); os.IsNotExist(err) {
			converted["site.toml"] = siteMetaTOML(SiteRuntimeMeta{
				ID:      "testsite",
				Hosts:   []string{"test.example.com"},
				BaseURL: "https://test.example.com",
			})
		}
	}
	for rel, content := range converted {
		full := filepath.Join(dir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatalf("mkdir %s: %v", rel, err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatalf("write %s: %v", rel, err)
		}
	}
}

func syncTestRuntimeConfigToSiteTOML(t *testing.T, dir string, cfg runtimeConfig) {
	t.Helper()
	meta, err := loadSiteRuntimeMeta(dir)
	if err != nil {
		return
	}
	changed := false
	if cfg.SiteID != "" && cfg.SiteID != meta.ID {
		meta.ID = cfg.SiteID
		changed = true
	}
	if cfg.BaseURL != "" && cfg.BaseURL != meta.BaseURL {
		meta.BaseURL = cfg.BaseURL
		if host := runtimeBaseURLHost(cfg.BaseURL); host != "" {
			found := false
			for _, h := range meta.Hosts {
				if h == host {
					found = true
					break
				}
			}
			if !found {
				meta.Hosts = append(meta.Hosts, host)
			}
		}
		changed = true
	}
	if cfg.Settings != nil {
		meta.Settings = cfg.Settings
		changed = true
	}
	if cfg.Databases != nil {
		meta.Databases = cfg.Databases
		meta.Database = nil
		changed = true
	} else if cfg.Database != nil {
		meta.Database = cfg.Database
		meta.Databases = nil
		changed = true
	}
	if changed {
		writeSiteTOMLMeta(t, dir, meta)
	}
}

func loadTestRuntime(t *testing.T, dir string, modify ...func(*runtimeConfig)) *siteRuntime {
	t.Helper()
	cfg := runtimeConfig{
		SiteID:  "testsite",
		SiteDir: dir,
		Logger:  slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
	for _, fn := range modify {
		fn(&cfg)
	}
	syncTestRuntimeConfigToSiteTOML(t, dir, cfg)
	rt := newSiteRuntime(cfg)
	t.Cleanup(rt.Stop)
	if err := rt.Load(); err != nil {
		t.Fatalf("Load: %v", err)
	}
	return rt
}

func runtimeRequest(rt *siteRuntime, method, target, body, contentType string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, target, nil)
	if body != "" {
		req.Body = io.NopCloser(strings.NewReader(body))
		req.ContentLength = int64(len(body))
	}
	req.Host = "Test.Example.com:8080"
	if contentType != "" {
		req.Header.Set("Content-Type", contentType)
	}
	rec := httptest.NewRecorder()
	rt.ServeHTTP(rec, req)
	return rec
}

func decodeRuntimeJSON(t *testing.T, rec *httptest.ResponseRecorder) map[string]any {
	t.Helper()
	var out map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("response is not JSON (code %d): %v body=%q", rec.Code, err, rec.Body.String())
	}
	return out
}

func TestRuntimeStatePersistsAcrossRequests(t *testing.T) {
	script := `
var starts = 0;
starts++;
var hits = 0;
app.get("/api/state", function () {
  hits++;
  return { starts: starts, hits: hits };
});`
	rtA := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{"index.js": script}))
	rtB := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{"index.js": script}))
	for i, rt := range []*siteRuntime{rtA, rtA, rtB} {
		rec := runtimeRequest(rt, http.MethodGet, "/api/state", "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("request %d => %d %q", i, rec.Code, rec.Body.String())
		}
		got := decodeRuntimeJSON(t, rec)
		if got["starts"] != float64(1) {
			t.Fatalf("request %d starts=%v, want 1", i, got["starts"])
		}
		wantHits := float64(1)
		if i == 1 {
			wantHits = 2
		}
		if got["hits"] != wantHits {
			t.Fatalf("request %d hits=%v, want %v", i, got["hits"], wantHits)
		}
	}
}

func TestRuntimeRoutesAndMethods(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/a", function (ctx) { return ctx.json(200, { m: "get" }, { "X-Method": "get" }); });
app.post("/api/a", function (ctx) { return { m: "post" }; });
app.put("/api/a", function () { return { m: "put" }; });
app.patch("/api/a", function () { return { m: "patch" }; });
app.delete("/api/a", function () { return { m: "delete" }; });
app.options("/api/a", function () { return { m: "options" }; });
app.get("/api/head", function (ctx) { return ctx.json(200, { m: "get" }, { "X-Method": "get" }); });
app.head("/api/head", function (ctx) { return ctx.json(200, { m: "head" }, { "X-Method": "head" }); });
app.any("/api/any", function (ctx) { return { from: "any", method: ctx.method }; });
app.get("/api/any", function () { return { from: "get" }; });
app.any("/api/onlyany", function (ctx) { return { from: "any", method: ctx.method }; });
app.get("/page", function () { return { page: true }; });
`,
		"public/index.html": "home",
	})
	rt := loadTestRuntime(t, dir)

	for _, tc := range []struct {
		method string
		path   string
		want   string
	}{
		{http.MethodGet, "/api/a", "get"},
		{http.MethodPost, "/api/a", "post"},
		{http.MethodPut, "/api/a", "put"},
		{http.MethodPatch, "/api/a", "patch"},
		{http.MethodDelete, "/api/a", "delete"},
		{http.MethodOptions, "/api/a", "options"},
	} {
		rec := runtimeRequest(rt, tc.method, tc.path, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s %s => %d %q", tc.method, tc.path, rec.Code, rec.Body.String())
		}
		if got := decodeRuntimeJSON(t, rec); got["m"] != tc.want {
			t.Fatalf("%s %s body = %#v", tc.method, tc.path, got)
		}
	}

	rec := runtimeRequest(rt, http.MethodHead, "/api/a", "", "")
	if rec.Code != http.StatusOK || rec.Body.Len() != 0 || rec.Header().Get("X-Method") != "get" {
		t.Fatalf("HEAD fallback to GET => code=%d len=%d X-Method=%q", rec.Code, rec.Body.Len(), rec.Header().Get("X-Method"))
	}
	rec = runtimeRequest(rt, http.MethodHead, "/api/head", "", "")
	if rec.Code != http.StatusOK || rec.Body.Len() != 0 || rec.Header().Get("X-Method") != "head" {
		t.Fatalf("HEAD handler => code=%d len=%d X-Method=%q", rec.Code, rec.Body.Len(), rec.Header().Get("X-Method"))
	}

	rec = runtimeRequest(rt, "TRACE", "/api/a", "", "")
	if rec.Code != http.StatusMethodNotAllowed {
		t.Fatalf("TRACE /api/a => %d, want 405 (body %q)", rec.Code, rec.Body.String())
	}
	if allow := rec.Header().Get("Allow"); allow != "GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS" {
		t.Fatalf("TRACE Allow = %q", allow)
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false {
		t.Fatalf("405 body = %#v", body)
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/any", "", "")
	if got := decodeRuntimeJSON(t, rec); got["from"] != "get" {
		t.Fatalf("GET /api/any = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodPost, "/api/any", "", "")
	if got := decodeRuntimeJSON(t, rec); got["from"] != "any" || got["method"] != "POST" {
		t.Fatalf("POST /api/any = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodPut, "/api/onlyany", "", "")
	if rec.Code != http.StatusOK || decodeRuntimeJSON(t, rec)["from"] != "any" {
		t.Fatalf("PUT /api/onlyany => %d %q", rec.Code, rec.Body.String())
	}

	if rec = runtimeRequest(rt, http.MethodGet, "/api/a/b", "", ""); rec.Code != http.StatusNotFound {
		t.Fatalf("GET /api/a/b => %d, want 404", rec.Code)
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口不存在" {
		t.Fatalf("unknown API body = %#v", body)
	}

	if rec = runtimeRequest(rt, http.MethodGet, "/page", "", ""); rec.Code != http.StatusOK || decodeRuntimeJSON(t, rec)["page"] != true {
		t.Fatalf("GET /page => %d %q", rec.Code, rec.Body.String())
	}
	rec = runtimeRequest(rt, http.MethodPost, "/page", "", "")
	if rec.Code != http.StatusMethodNotAllowed {
		t.Fatalf("POST /page => %d, want 405", rec.Code)
	}
	if allow := rec.Header().Get("Allow"); allow != "GET, HEAD" {
		t.Fatalf("POST /page Allow = %q, want GET, HEAD", allow)
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "不支持的请求方法" {
		t.Fatalf("POST /page body = %#v", body)
	}
	if rec = runtimeRequest(rt, http.MethodGet, "/nope", "", ""); rec.Code != http.StatusNotFound {
		t.Fatalf("GET /nope => %d, want 404", rec.Code)
	}
}

func TestRuntimeRegisterErrors(t *testing.T) {
	cases := []struct {
		name string
		js   string
	}{
		{"duplicate-route", `app.get("/x", function () {}); app.get("/x", function () {});`},
		{"duplicate-any", `app.any("/x", function () {}); app.any("/x", function () {});`},
		{"invalid-handler", `app.get("/x", "nope");`},
		{"invalid-path-empty", `app.get("", function () {});`},
		{"invalid-path-relative", `app.get("x", function () {});`},
		{"invalid-path-query", `app.get("/x?y=1", function () {});`},
		{"invalid-path-traversal", `app.get("/x/../y", function () {});`},
		{"reserved-healthz", `app.get("/api/healthz", function () {});`},
		{"invalid-method", `app.route("GET", "/x", function () {});`},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			dir := writeRuntimeSite(t, map[string]string{
				"index.js":          tc.js,
				"public/index.html": "home",
			})
			rt := newSiteRuntime(runtimeConfig{SiteID: "testsite", SiteDir: dir, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
			t.Cleanup(rt.Stop)
			if err := rt.Load(); err == nil {
				t.Fatalf("%s: Load succeeded, want error", tc.name)
			}
		})
	}
}

func TestRuntimeResponseHelpersAndCtx(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.post("/api/json", function (ctx) { return ctx.json(201, { created: true }, { "X-Test": "1" }); });
app.get("/api/text", function (ctx) { return ctx.text(202, "hi"); });
app.get("/api/obj", function () { return { a: 1 }; });
app.get("/api/empty", function () {});
app.post("/api/null", function () { return null; });
app.get("/api/override", function (ctx) {
  return ctx.text(200, "x", { "cache-control": "public, max-age=60", "content-type": "text/csv" });
});
app.get("/api/badstatus", function (ctx) { return ctx.json(600, { x: 1 }); });
app.get("/api/badstatus2", function (ctx) { return ctx.text(99, "x"); });
app.any("/api/echo", function (ctx) {
  return {
    method: ctx.method, path: ctx.path, host: ctx.host,
    headers: ctx.headers["x-test"], multi: ctx.headers["x-multi"],
    query: ctx.query,
    body: ctx.body, bodyText: ctx.bodyText, bodyError: ctx.bodyError
  };
});`,
	})
	rt := loadTestRuntime(t, dir)

	rec := runtimeRequest(rt, http.MethodPost, "/api/json", "", "")
	if rec.Code != http.StatusCreated || rec.Body.String() != `{"created":true}` {
		t.Fatalf("POST /api/json => %d %q", rec.Code, rec.Body.String())
	}
	if ct := rec.Header().Get("Content-Type"); ct != "application/json; charset=utf-8" {
		t.Fatalf("json content-type = %q", ct)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" || rec.Header().Get("X-Test") != "1" {
		t.Fatalf("json headers cache=%q X-Test=%q", cc, rec.Header().Get("X-Test"))
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/text", "", "")
	if rec.Code != http.StatusAccepted || rec.Body.String() != "hi" || rec.Header().Get("Content-Type") != "text/plain; charset=utf-8" || rec.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("GET /api/text => %d %q headers=%v", rec.Code, rec.Body.String(), rec.Header())
	}
	rec = runtimeRequest(rt, http.MethodGet, "/api/obj", "", "")
	if rec.Code != http.StatusOK || rec.Body.String() != `{"a":1}` || !strings.Contains(rec.Header().Get("Content-Type"), "application/json") || rec.Header().Get("Cache-Control") != "no-store" {
		t.Fatalf("GET /api/obj => %d %q headers=%v", rec.Code, rec.Body.String(), rec.Header())
	}
	for _, tc := range []struct{ method, target string }{{http.MethodGet, "/api/empty"}, {http.MethodPost, "/api/null"}} {
		rec = runtimeRequest(rt, tc.method, tc.target, "", "")
		if rec.Code != http.StatusNoContent || rec.Body.Len() != 0 {
			t.Fatalf("%s %s => %d body=%q", tc.method, tc.target, rec.Code, rec.Body.String())
		}
		if rec.Header().Get("Cache-Control") != "no-store" {
			t.Fatalf("%s %s cache-control = %q", tc.method, tc.target, rec.Header().Get("Cache-Control"))
		}
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/override", "", "")
	if rec.Code != http.StatusOK || rec.Body.String() != "x" || rec.Header().Get("Cache-Control") != "public, max-age=60" || rec.Header().Get("Content-Type") != "text/csv" {
		t.Fatalf("GET /api/override => %d %q headers=%v", rec.Code, rec.Body.String(), rec.Header())
	}
	for _, target := range []string{"/api/badstatus", "/api/badstatus2"} {
		rec = runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("%s => %d, want 500 (body %q)", target, rec.Code, rec.Body.String())
		}
		if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理失败" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}

	req := httptest.NewRequest(http.MethodGet, "/api/echo?x=1&x=2&y=hello", nil)
	req.Host = "TEST.Example.com:8080"
	req.Header.Set("X-Test", "v1")
	req.Header.Add("X-Multi", "a")
	req.Header.Add("X-Multi", "b")
	rec = httptest.NewRecorder()
	rt.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/echo => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["method"] != "GET" || got["path"] != "/api/echo" || got["host"] != "test.example.com" || got["headers"] != "v1" || got["multi"] != "a, b" {
		t.Fatalf("echo meta = %#v", got)
	}
	query, _ := got["query"].(map[string]any)
	if query["x"] != "1" || query["y"] != "hello" {
		t.Fatalf("echo query = %#v", got["query"])
	}
	if got["body"] != nil || got["bodyText"] != "" || got["bodyError"] != "" {
		t.Fatalf("echo empty body = %#v", got)
	}

	rec = runtimeRequest(rt, http.MethodPost, "/api/echo", `{"a":1,"b":"x"}`, "application/json; charset=utf-8")
	got = decodeRuntimeJSON(t, rec)
	bodyMap, _ := got["body"].(map[string]any)
	if bodyMap["a"] != float64(1) || bodyMap["b"] != "x" || got["bodyText"] != `{"a":1,"b":"x"}` || got["bodyError"] != "" {
		t.Fatalf("echo JSON = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodPost, "/api/echo", `{bad`, "application/json")
	got = decodeRuntimeJSON(t, rec)
	if got["body"] != nil || got["bodyText"] != "{bad" || got["bodyError"] == "" || got["bodyError"] == nil {
		t.Fatalf("echo bad JSON = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodPost, "/api/echo", "hello plain", "text/plain")
	got = decodeRuntimeJSON(t, rec)
	if got["body"] != nil || got["bodyText"] != "hello plain" || got["bodyError"] != "" {
		t.Fatalf("echo text = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodPost, "/api/echo", "", "application/json")
	got = decodeRuntimeJSON(t, rec)
	if got["body"] != nil || got["bodyText"] != "" || got["bodyError"] != "" {
		t.Fatalf("echo empty JSON = %#v", got)
	}
}

func TestRuntimeErrorsLimitsAndTimeout(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var executed = 0;
app.get("/api/throw", function () { throw new Error("boom"); });
app.get("/api/loop", function () { while (true) {} });
app.get("/api/ok", function () { return { ok: true }; });
app.post("/api/limit", function () { executed += 1; return { executed: executed }; });
app.get("/api/executed", function () { return { executed: executed }; });
app.get("/api/circular", function () { var a = {}; a.self = a; return a; });
app.get("/api/jsoncirc", function (ctx) { var a = {}; a.self = a; return ctx.json(200, a); });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Timeout = 50 * time.Millisecond })

	rec := runtimeRequest(rt, http.MethodGet, "/api/throw", "", "")
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("throw => %d, want 500", rec.Code)
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理失败" {
		t.Fatalf("throw body = %#v", body)
	}
	start := time.Now()
	rec = runtimeRequest(rt, http.MethodGet, "/api/loop", "", "")
	elapsed := time.Since(start)
	if rec.Code != http.StatusGatewayTimeout || elapsed > time.Second {
		t.Fatalf("loop => code=%d elapsed=%v body=%q", rec.Code, elapsed, rec.Body.String())
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理超时" {
		t.Fatalf("loop body = %#v", body)
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("runtime unusable after timeout => %d %q", rec.Code, rec.Body.String())
	}
	for _, target := range []string{"/api/circular", "/api/jsoncirc"} {
		rec = runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("%s => %d, want 500 (body %q)", target, rec.Code, rec.Body.String())
		}
		if body := decodeRuntimeJSON(t, rec); body["error"] != "接口处理失败" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}

	big := strings.Repeat("a", 64*1024+1)
	rec = runtimeRequest(rt, http.MethodPost, "/api/limit", big, "text/plain")
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("oversized => %d, want 413 (body %q)", rec.Code, rec.Body.String())
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "请求内容过大" {
		t.Fatalf("oversized body = %#v", body)
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/executed", "", ""); decodeRuntimeJSON(t, rec)["executed"] != float64(0) {
		t.Fatalf("oversized request executed handler: %q", rec.Body.String())
	}
	rec = runtimeRequest(rt, http.MethodPost, "/api/limit", strings.Repeat("a", 64*1024), "text/plain")
	if rec.Code != http.StatusOK || decodeRuntimeJSON(t, rec)["executed"] != float64(1) {
		t.Fatalf("body at limit => %d %q", rec.Code, rec.Body.String())
	}
}

func TestRuntimeLoadErrors(t *testing.T) {
	cases := []struct {
		name  string
		files map[string]string
	}{
		{"missing-index", map[string]string{"public/index.html": "home"}},
		{"syntax-error", map[string]string{"index.js": `app.get("/x", function () {`}},
		{"top-level-throw", map[string]string{"index.js": `throw new Error("startup");`}},
		{"timeout", map[string]string{"index.js": `while (true) {}`}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			rt := newSiteRuntime(runtimeConfig{
				SiteID:  "testsite",
				SiteDir: writeRuntimeSite(t, tc.files),
				Logger:  slog.New(slog.NewTextHandler(io.Discard, nil)),
				Timeout: 50 * time.Millisecond,
			})
			t.Cleanup(rt.Stop)
			start := time.Now()
			if err := rt.Load(); err == nil {
				t.Fatalf("%s: Load succeeded, want error", tc.name)
			}
			if time.Since(start) > time.Second {
				t.Fatalf("%s: Load took too long", tc.name)
			}
			rec := runtimeRequest(rt, http.MethodGet, "/", "", "")
			if rec.Code != http.StatusInternalServerError || !strings.Contains(rec.Body.String(), "站点服务暂不可用") {
				t.Fatalf("unavailable / => %d %q", rec.Code, rec.Body.String())
			}
			rec = runtimeRequest(rt, http.MethodGet, "/api/x", "", "")
			if rec.Code != http.StatusInternalServerError {
				t.Fatalf("unavailable /api/x => %d", rec.Code)
			}
			if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "站点服务不可用" {
				t.Fatalf("unavailable api body = %#v", body)
			}
		})
	}
}

func TestRuntimeRegistrationOnlyDuringLoad(t *testing.T) {
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/badroute", function () { app.get("/api/new", function () {}); return { ok: true }; });
app.get("/api/badstatic", function () { app.static("/x", "public"); return { ok: true }; });
app.get("/api/badevery", function () { app.every(10, function () {}); return { ok: true }; });
`,
		"public/index.html": "home",
	}))
	for _, target := range []string{"/api/badroute", "/api/badstatic", "/api/badevery"} {
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("%s => %d, want 500 (body %q)", target, rec.Code, rec.Body.String())
		}
		if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理失败" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/new", "", ""); rec.Code != http.StatusNotFound {
		t.Fatalf("runtime registration should not add route, got %d", rec.Code)
	}
}

func TestRuntimeConsoleLogging(t *testing.T) {
	var buf bytes.Buffer
	logger := slog.New(slog.NewTextHandler(&buf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
console.log("load-log", 1);
app.post("/api/log", function (ctx) {
  console.log("request-log");
  return { ok: true };
});`,
	}), func(c *runtimeConfig) { c.Logger = logger })
	rec := runtimeRequest(rt, http.MethodPost, "/api/log", `{"secret":"body-secret"}`, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/log => %d %q", rec.Code, rec.Body.String())
	}
	out := buf.String()
	for _, want := range []string{"site=testsite", "load-log 1", "request-log"} {
		if !strings.Contains(out, want) {
			t.Fatalf("console log missing %q:\n%s", want, out)
		}
	}
	if strings.Contains(out, "body-secret") {
		t.Fatalf("console log should not include request body:\n%s", out)
	}
}

func TestRuntimeTimersEvery(t *testing.T) {
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
var count = 0;
app.every(20, function () {
  count += 1;
  if (count === 2) { throw new Error("task-boom"); }
});
app.get("/api/timer", function () { return { count: count }; });`,
	}))
	deadline := time.Now().Add(2 * time.Second)
	for {
		rec := runtimeRequest(rt, http.MethodGet, "/api/timer", "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("GET /api/timer => %d %q", rec.Code, rec.Body.String())
		}
		if got := decodeRuntimeJSON(t, rec); got["count"].(float64) >= 3 {
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("timer did not continue after error: last=%q", rec.Body.String())
		}
		time.Sleep(10 * time.Millisecond)
	}

	badCases := []struct {
		name string
		js   string
	}{
		{"zero", `app.every(0, function () {});`},
		{"negative", `app.every(-5, function () {});`},
		{"non-number", `app.every("20", function () {});`},
		{"fraction", `app.every(1.5, function () {});`},
		{"non-function", `app.every(20, "nope");`},
		{"bad-cron", `app.cron("bad", function () {});`},
	}
	for _, tc := range badCases {
		t.Run(tc.name, func(t *testing.T) {
			dir := writeRuntimeSite(t, map[string]string{"index.js": tc.js})
			rt := newSiteRuntime(runtimeConfig{SiteID: "testsite", SiteDir: dir, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
			t.Cleanup(rt.Stop)
			if err := rt.Load(); err == nil {
				t.Fatalf("%s: Load succeeded, want error", tc.name)
			}
		})
	}
	loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `app.cron("*/5 * * * *", function () {});`,
	}))
}

func TestRuntimeStaticMounts(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.static("/", "public");
app.static("/assets", "extra");`,
		"site.json":                    `{"id":"testsite","hosts":["test.example.com"],"default":true}`,
		"lib/secret.js":                `module.exports = { secret: true };`,
		"public/index.html":            "home",
		"public/services/index.html":   "services-page",
		"public/static/site.css":       "body{color:red}",
		"public/sitemap.xml":           "<urlset/>",
		"public/404.html":              "custom-404",
		"public/api/file.txt":          "api-static",
		"public/static/empty/keep.txt": "keep",
		"extra/a.css":                  "extra-css",
		"extra/nested/index.html":      "extra-nested",
	})
	rt := loadTestRuntime(t, dir)

	for _, tc := range []struct{ target, want string }{
		{"/", "home"},
		{"/services", "services-page"},
		{"/services/", "services-page"},
		{"/assets/a.css", "extra-css"},
		{"/assets/nested", "extra-nested"},
	} {
		rec := runtimeRequest(rt, http.MethodGet, tc.target, "", "")
		if rec.Code != http.StatusOK || rec.Body.String() != tc.want {
			t.Fatalf("%s => %d %q, want 200 %q", tc.target, rec.Code, rec.Body.String(), tc.want)
		}
	}
	rec := runtimeRequest(rt, http.MethodGet, "/assets2/x", "", "")
	if rec.Code != http.StatusNotFound || rec.Body.String() != "custom-404" {
		t.Fatalf("/assets2/x => %d %q (should fall through to root mount and custom 404)", rec.Code, rec.Body.String())
	}
	rec = runtimeRequest(rt, http.MethodGet, "/static/site.css", "", "")
	if rec.Code != http.StatusOK || rec.Header().Get("Content-Type") != "text/css; charset=utf-8" || rec.Header().Get("Cache-Control") != "public, max-age=31536000, immutable" {
		t.Fatalf("css => %d type=%q cache=%q", rec.Code, rec.Header().Get("Content-Type"), rec.Header().Get("Cache-Control"))
	}
	rec = runtimeRequest(rt, http.MethodGet, "/sitemap.xml", "", "")
	if rec.Code != http.StatusOK || rec.Header().Get("Cache-Control") != "public, max-age=3600" || !strings.Contains(rec.Header().Get("Content-Type"), "xml") {
		t.Fatalf("sitemap => %d type=%q cache=%q", rec.Code, rec.Header().Get("Content-Type"), rec.Header().Get("Cache-Control"))
	}
	rec = runtimeRequest(rt, http.MethodGet, "/", "", "")
	if rec.Code != http.StatusOK || rec.Header().Get("Cache-Control") != "no-cache" || !strings.Contains(rec.Header().Get("Content-Type"), "text/html") {
		t.Fatalf("html => %d type=%q cache=%q", rec.Code, rec.Header().Get("Content-Type"), rec.Header().Get("Cache-Control"))
	}
	if rec = runtimeRequest(rt, http.MethodHead, "/", "", ""); rec.Code != http.StatusOK || rec.Body.Len() != 0 {
		t.Fatalf("HEAD / => %d len=%d", rec.Code, rec.Body.Len())
	}
	rec = runtimeRequest(rt, http.MethodPost, "/", "", "")
	if rec.Code != http.StatusMethodNotAllowed || rec.Header().Get("Allow") != "GET, HEAD" {
		t.Fatalf("POST / => %d allow=%q", rec.Code, rec.Header().Get("Allow"))
	}
	for _, target := range []string{"/static/", "/assets/", "/static/empty/"} {
		rec = runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404 (no directory listing)", target, rec.Code)
		}
	}
	rec = runtimeRequest(rt, http.MethodGet, "/missing", "", "")
	if rec.Code != http.StatusNotFound || rec.Body.String() != "custom-404" || rec.Header().Get("Content-Type") != "text/html; charset=utf-8" || rec.Header().Get("Cache-Control") != "no-cache" {
		t.Fatalf("custom 404 => %d %q type=%q cache=%q", rec.Code, rec.Body.String(), rec.Header().Get("Content-Type"), rec.Header().Get("Cache-Control"))
	}
	if rec = runtimeRequest(rt, http.MethodHead, "/missing", "", ""); rec.Code != http.StatusNotFound || rec.Body.Len() != 0 {
		t.Fatalf("HEAD missing => %d len=%d", rec.Code, rec.Body.Len())
	}
	for _, target := range []string{"/api/file.txt", "/api/x", "/api"} {
		rec = runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404", target, rec.Code)
		}
		if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口不存在" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}
	for _, target := range []string{"/../site.toml", "/%2e%2e/site.toml", "/..%5Csite.toml", "/a%5Cb", "/%00", "/site.toml", "/index.js", "/lib/secret.js"} {
		rec = runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404 (body %q)", target, rec.Code, rec.Body.String())
		}
		for _, leak := range []string{"module.exports", `"hosts"`, "secret"} {
			if strings.Contains(rec.Body.String(), leak) {
				t.Fatalf("%s leaked %q: %q", target, leak, rec.Body.String())
			}
		}
	}

	// symlink escape within public must be blocked by os.Root (skip if platform can't create symlink)
	if err := os.Symlink(filepath.Join(dir, "site.toml"), filepath.Join(dir, "public", "escape.txt")); err == nil {
		if rec = runtimeRequest(rt, http.MethodGet, "/escape.txt", "", ""); rec.Code != http.StatusNotFound {
			t.Fatalf("symlink escape => %d, want 404 (body %q)", rec.Code, rec.Body.String())
		}
	}

	// No root mount: plain 404 and no custom 404 lookup.
	rt2 := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js":          `app.static("/data", "data");`,
		"data/ok.txt":       "ok",
		"public/index.html": "home",
		"public/404.html":   "custom-404",
	}))
	if rec = runtimeRequest(rt2, http.MethodGet, "/", "", ""); rec.Code != http.StatusNotFound || rec.Body.String() == "custom-404" {
		t.Fatalf("no root mount / => %d %q", rec.Code, rec.Body.String())
	}
	if rec = runtimeRequest(rt2, http.MethodGet, "/data/ok.txt", "", ""); rec.Code != http.StatusOK || rec.Body.String() != "ok" {
		t.Fatalf("/data/ok.txt => %d %q", rec.Code, rec.Body.String())
	}

	// Registering "." as static must still block site.json, index.js and server modules.
	rt3 := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js":          `app.static("/", ".");`,
		"site.json":         `{"id":"testsite","hosts":["test.example.com"],"default":true}`,
		"lib/secret.js":     `module.exports = { secret: true };`,
		"public/index.html": "home",
	}))
	for _, target := range []string{"/site.toml", "/index.js", "/lib/secret.js"} {
		if rec = runtimeRequest(rt3, http.MethodGet, target, "", ""); rec.Code != http.StatusNotFound {
			t.Fatalf("root-registered %s => %d, want 404", target, rec.Code)
		}
	}
	if rec = runtimeRequest(rt3, http.MethodGet, "/public/index.html", "", ""); rec.Code != http.StatusOK || rec.Body.String() != "home" {
		t.Fatalf("root-registered /public/index.html => %d %q", rec.Code, rec.Body.String())
	}
}

func TestRuntimeStaticRegistrationErrors(t *testing.T) {
	base := t.TempDir()
	writeRuntimeSiteAt(t, base, map[string]string{
		"site/index.js":          "",
		"site/public/index.html": "home",
		"outside/file.txt":       "outside",
	})
	siteDir := filepath.Join(base, "site")
	cases := []struct {
		name string
		js   string
	}{
		{"duplicate-prefix", `app.static("/", "public"); app.static("/", "public");`},
		{"escape", `app.static("/x", "../outside");`},
		{"absolute", `app.static("/x", "/tmp");`},
		{"missing", `app.static("/x", "nope");`},
		{"not-directory", `app.static("/x", "index.js");`},
		{"bad-prefix-relative", `app.static("x", "public");`},
		{"bad-prefix-query", `app.static("/x?y=1", "public");`},
		{"bad-prefix-traversal", `app.static("/x/../y", "public");`},
		{"bad-dir-type", `app.static("/x", 1);`},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			if err := os.WriteFile(filepath.Join(siteDir, "index.js"), []byte(tc.js), 0o644); err != nil {
				t.Fatal(err)
			}
			rt := newSiteRuntime(runtimeConfig{SiteID: "testsite", SiteDir: siteDir, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
			t.Cleanup(rt.Stop)
			if err := rt.Load(); err == nil {
				t.Fatalf("%s: Load succeeded, want error", tc.name)
			}
		})
	}
}

func TestRuntimeLoadFailureKeepsOld(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `var hits = 0; app.get("/api/x", function () { hits += 1; return { hits: hits }; });`,
	})
	rt := newSiteRuntime(runtimeConfig{SiteID: "testsite", SiteDir: dir, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))})
	t.Cleanup(rt.Stop)
	if err := rt.Load(); err != nil {
		t.Fatalf("initial Load: %v", err)
	}
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/x", "", "")); got["hits"] != float64(1) {
		t.Fatalf("first hits = %#v", got)
	}
	if err := os.WriteFile(filepath.Join(dir, "index.js"), []byte(`app.get("/api/x", function () {`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := rt.Load(); err == nil {
		t.Fatal("Load with syntax error succeeded, want error")
	}
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/x", "", "")); got["hits"] != float64(2) {
		t.Fatalf("old runtime state after failed Load = %#v", got)
	}
	if err := os.WriteFile(filepath.Join(dir, "index.js"), []byte(`var starts = 0; starts++; app.get("/api/x", function () { return { starts: starts }; });`), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := rt.Load(); err != nil {
		t.Fatalf("Load after fix: %v", err)
	}
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/x", "", "")); got["starts"] != float64(1) || got["hits"] != nil {
		t.Fatalf("new runtime state after fix = %#v", got)
	}
	rt.Stop()
	rt.Stop()
}

type syncBuffer struct {
	mu sync.Mutex
	b  bytes.Buffer
}

func (s *syncBuffer) Write(p []byte) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.b.Write(p)
}

func (s *syncBuffer) String() string {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.b.String()
}

func waitFor(t *testing.T, timeout time.Duration, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(timeout)
	for {
		if cond() {
			return
		}
		if time.Now().After(deadline) {
			t.Fatal("condition not met before timeout")
		}
		time.Sleep(10 * time.Millisecond)
	}
}

func writeRuntimeFileChanged(t *testing.T, dir, rel, content string, tick int) {
	t.Helper()
	path := filepath.Join(dir, filepath.FromSlash(rel))
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
	future := time.Now().Add(time.Duration(tick+1) * time.Minute)
	if err := os.Chtimes(path, future, future); err != nil {
		t.Fatal(err)
	}
}

func TestRuntimeWatcherHotReload(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var starts = 0;
starts++;
app.every(10, function () { console.log("old-tick"); });
app.get("/api/v", function () { return { version: "v1", starts: starts }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/v", "", "")); got["version"] != "v1" || got["starts"] != float64(1) {
		t.Fatalf("initial version = %#v", got)
	}
	waitFor(t, 2*time.Second, func() bool { return strings.Contains(logBuf.String(), "old-tick") })

	writeRuntimeFileChanged(t, dir, "index.js", `
var starts = 0;
starts++;
app.get("/api/v", function () { return { version: "v2", starts: starts }; });`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/v", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		if json.Unmarshal(rec.Body.Bytes(), &got) != nil {
			return false
		}
		return got["version"] == "v2" && got["starts"] == float64(1)
	})
	time.Sleep(30 * time.Millisecond)
	before := strings.Count(logBuf.String(), "old-tick")
	time.Sleep(60 * time.Millisecond)
	after := strings.Count(logBuf.String(), "old-tick")
	if after != before {
		t.Fatalf("old runtime timer kept firing after reload: before=%d after=%d", before, after)
	}
}

func TestRuntimeWatcherModuleChangeAndFailureRetainsOld(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var hits = 0;
var msg = require("./lib/msg");
app.get("/api/msg", function () { hits++; return { msg: msg, hits: hits }; });`,
		"lib/msg.js": `module.exports = "one";`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/msg", "", "")); got["msg"] != "one" {
		t.Fatalf("initial msg = %#v", got)
	}

	writeRuntimeFileChanged(t, dir, "lib/msg.js", `module.exports = "two";`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/msg", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		return json.Unmarshal(rec.Body.Bytes(), &got) == nil && got["msg"] == "two"
	})
	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/msg", "", ""))
	if got["msg"] != "two" || got["hits"] != float64(2) {
		t.Fatalf("module reload state = %#v", got)
	}

	writeRuntimeFileChanged(t, dir, "index.js", `app.get("/api/msg", function () {`, 2)
	waitFor(t, 3*time.Second, func() bool { return strings.Contains(logBuf.String(), "热重载失败") })
	got = decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/msg", "", ""))
	if got["msg"] != "two" || got["hits"] != float64(3) {
		t.Fatalf("failed reload should keep old runtime state: %#v", got)
	}

	writeRuntimeFileChanged(t, dir, "index.js", `
var hits = 0;
var msg = require("./lib/msg");
app.get("/api/msg", function () { hits++; return { msg: msg, hits: hits, fixed: true }; });`, 3)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/msg", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		return json.Unmarshal(rec.Body.Bytes(), &got) == nil && got["fixed"] == true && got["hits"] == float64(1)
	})

	if err := os.Remove(filepath.Join(dir, "lib", "msg.js")); err != nil {
		t.Fatal(err)
	}
	waitFor(t, 3*time.Second, func() bool {
		return strings.Count(logBuf.String(), "热重载失败") >= 2
	})
	got = decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/msg", "", ""))
	if got["fixed"] != true {
		t.Fatalf("deleted module should keep old runtime: %#v", got)
	}
	writeRuntimeFileChanged(t, dir, "lib/msg.js", `module.exports = "three";`, 4)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/msg", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		return json.Unmarshal(rec.Body.Bytes(), &got) == nil && got["msg"] == "three"
	})
}

func TestRuntimeWatcherMissingModuleAppears(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.get("/api/old", function () { return { old: true }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	if rec := runtimeRequest(rt, http.MethodGet, "/api/old", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("initial /api/old => %d", rec.Code)
	}
	writeRuntimeFileChanged(t, dir, "index.js", `
var m = require("./lib/newmod");
app.get("/api/new", function () { return { value: m }; });`, 1)
	waitFor(t, 3*time.Second, func() bool { return strings.Contains(logBuf.String(), "热重载失败") })
	if rec := runtimeRequest(rt, http.MethodGet, "/api/old", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("old runtime should stay after missing module failure: %d", rec.Code)
	}
	writeRuntimeFileChanged(t, dir, "lib/newmod.js", `module.exports = "created";`, 2)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/new", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		var got map[string]any
		return json.Unmarshal(rec.Body.Bytes(), &got) == nil && got["value"] == "created"
	})
}

func TestRuntimeStopStopsWatcherAndTimers(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.every(10, function () { console.log("tick-log"); });
app.get("/api/x", function () { return { ok: true }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.WatchInterval = 20 * time.Millisecond
		c.Logger = logger
	})
	rt.StartWatcher()
	waitFor(t, 2*time.Second, func() bool { return strings.Contains(logBuf.String(), "tick-log") })
	rt.Stop()
	before := strings.Count(logBuf.String(), "tick-log")
	writeRuntimeFileChanged(t, dir, "index.js", `app.get("/api/x", function () { return { ok: false }; });`, 1)
	time.Sleep(80 * time.Millisecond)
	after := strings.Count(logBuf.String(), "tick-log")
	if after != before {
		t.Fatalf("timer fired after Stop: before=%d after=%d", before, after)
	}
}
