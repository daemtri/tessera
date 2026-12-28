package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestProxyMatchingPriorityMethodsAndPrecedence(t *testing.T) {
	var hitsA, hitsB, hitsC atomic.Int32
	mk := func(name string, counter *atomic.Int32) *httptest.Server {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			counter.Add(1)
			_, _ = io.WriteString(w, name)
		}))
		t.Cleanup(srv.Close)
		return srv
	}
	upA := mk("A", &hitsA)
	upB := mk("B", &hitsB)
	upC := mk("C", &hitsC)
	script := fmt.Sprintf(`
var hits = 0;
var nf = 0;
app.get("/api/x", function () { hits++; return { hits: hits }; });
app.get("/counters", function () { return { hits: hits, nf: nf }; });
app.notFound(function () { nf++; return { nf: nf }; });
app.proxy("/api", { upstreams: [%q] });
app.proxy("/api/exact", { match: "exact", upstreams: [%q] });
app.proxy("/api/deep", { match: "prefix", upstreams: [%q] });
app.proxy("/m", { match: "prefix", methods: ["GET"], upstreams: [%q] });
app.proxy("/m/exact", { match: "exact", methods: ["POST"], upstreams: [%q] });
app.proxy("/re/[0-9]+$", { match: "regex", upstreams: [%q] });
app.proxy("/re/", { match: "regex", upstreams: [%q] });
`, upA.URL, upB.URL, upC.URL, upA.URL, upB.URL, upA.URL, upB.URL)
	rt := loadProxySite(t, script, nil, 0)
	cases := []struct {
		method string
		path   string
		want   string
		code   int
	}{
		{"GET", "/api/x", "A", 200},
		{"GET", "/api", "A", 200},
		{"GET", "/api2", "", 200},
		{"GET", "/api/exact", "B", 200},
		{"GET", "/api/exact/more", "A", 200},
		{"GET", "/api/deep/x", "C", 200},
		{"GET", "/m", "A", 200},
		{"GET", "/m/exact", "A", 200},
		{"POST", "/m/exact", "B", 200},
		{"PUT", "/m/exact", "", 405},
		{"GET", "/re/123", "A", 200},
		{"GET", "/re/abc", "B", 200},
		{"DELETE", "/api/x", "A", 200},
	}
	for _, tc := range cases {
		rec := runtimeRequest(rt, tc.method, tc.path, "", "")
		if tc.want != "" {
			if rec.Code != 200 || rec.Body.String() != tc.want {
				t.Fatalf("%s %s => %d %q, want %s", tc.method, tc.path, rec.Code, rec.Body.String(), tc.want)
			}
		} else if rec.Code != tc.code {
			t.Fatalf("%s %s => %d %q, want code %d", tc.method, tc.path, rec.Code, rec.Body.String(), tc.code)
		}
	}
	if hitsA.Load() == 0 || hitsB.Load() == 0 || hitsC.Load() == 0 {
		t.Fatalf("upstream hits A=%d B=%d C=%d", hitsA.Load(), hitsB.Load(), hitsC.Load())
	}
	rec := runtimeRequest(rt, "GET", "/counters", "", "")
	got := decodeRuntimeJSON(t, rec)
	if got["hits"] != float64(0) {
		t.Fatalf("JS route under proxy executed: %#v", got)
	}
	if got["nf"] != float64(1) {
		t.Fatalf("notFound count = %v, want 1 (only /api2)", got["nf"])
	}
}

func TestProxyWorksFromFrozenSettings(t *testing.T) {
	up := upstreamServer(t, "settings-upstream")
	settings := map[string]any{
		"proxy": map[string]any{
			"upstreams": []any{up.URL},
			"rewrite":   map[string]any{"stripPrefix": "/api"},
		},
	}
	rt := loadProxySite(t, `app.proxy("/api", app.settings.proxy);`, settings, 0)
	rec := runtimeRequest(rt, "GET", "/api/hello", "", "")
	if rec.Code != 200 || rec.Body.String() != "settings-upstream" {
		t.Fatalf("frozen settings proxy => %d %q", rec.Code, rec.Body.String())
	}
}

type capturedProxyRequest struct {
	Method  string              `json:"method"`
	Path    string              `json:"path"`
	Query   map[string][]string `json:"query"`
	Host    string              `json:"host"`
	Headers map[string][]string `json:"headers"`
	Body    string              `json:"body"`
}

func TestProxyRewriteHeadersHostAndForwarding(t *testing.T) {
	var mu sync.Mutex
	var captured capturedProxyRequest
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		mu.Lock()
		captured = capturedProxyRequest{
			Method: r.Method,
			Path:   r.URL.Path,
			Query:  r.URL.Query(),
			Host:   r.Host,
			Headers: map[string][]string{
				"Authorization":     r.Header.Values("Authorization"),
				"Cookie":            r.Header.Values("Cookie"),
				"X-Custom":          r.Header.Values("X-Custom"),
				"X-Added":           r.Header.Values("X-Added"),
				"X-Forwarded-For":   r.Header.Values("X-Forwarded-For"),
				"X-Forwarded-Proto": r.Header.Values("X-Forwarded-Proto"),
				"X-Forwarded-Host":  r.Header.Values("X-Forwarded-Host"),
				"X-Hop":             r.Header.Values("X-Hop"),
				"Proxy-Custom":      r.Header.Values("Proxy-Custom"),
				"Connection":        r.Header.Values("Connection"),
			},
			Body: string(body),
		}
		mu.Unlock()
		w.Header().Add("X-Multi", "one")
		w.Header().Add("X-Multi", "two")
		w.Header().Set("X-Remove-Me", "gone")
		w.Header().Set("X-Set-Me", "old")
		w.Header().Set("X-Add-Me", "base")
		w.Header().Set("Proxy-Custom-Resp", "leak")
		w.WriteHeader(http.StatusCreated)
		_, _ = io.WriteString(w, "upstream-body")
	}))
	t.Cleanup(up.Close)
	cfg := map[string]any{
		"match":     "prefix",
		"upstreams": []any{up.URL + "/base"},
		"rewrite": map[string]any{
			"stripPrefix": "/api",
			"pathRegex":   "^/v1/(.*)$",
			"replacement": "/$1",
			"addPrefix":   "/pre",
			"query": map[string]any{
				"remove": []any{"debug"},
				"set":    map[string]any{"keep": "new"},
				"add":    map[string]any{"multi": "b", "extra": "e"},
			},
		},
		"host": "backend.internal",
		"headers": map[string]any{
			"request": map[string]any{
				"remove": []any{"Authorization", "Cookie"},
				"set":    map[string]any{"X-Custom": []any{"set1", "set2"}},
				"add":    map[string]any{"X-Added": "yes"},
			},
			"response": map[string]any{
				"remove": []any{"X-Remove-Me"},
				"set":    map[string]any{"X-Set-Me": "new"},
				"add":    map[string]any{"X-Add-Me": "extra"},
			},
		},
	}
	rt := loadProxyScript(t, "/api", cfg, "")
	req := httptest.NewRequest("POST", "http://test.example.com/api/v1/items?debug=1&keep=old&multi=a&other=z", strings.NewReader("hello-body"))
	req.Host = "Test.Example.com:8080"
	req.Header.Set("Authorization", "Bearer secret")
	req.Header.Set("Cookie", "session=secret")
	req.Header.Set("X-Custom", "client")
	req.Header.Set("X-Added", "base")
	req.Header.Set("X-Forwarded-For", "203.0.113.9")
	req.Header.Set("Connection", "X-Hop")
	req.Header.Set("X-Hop", "secret-hop")
	req.Header.Set("Proxy-Custom", "leak")
	rec := httptest.NewRecorder()
	rt.ServeHTTP(rec, req)
	if rec.Code != http.StatusCreated || rec.Body.String() != "upstream-body" {
		t.Fatalf("response => %d %q", rec.Code, rec.Body.String())
	}
	if rec.Header().Get("X-Remove-Me") != "" || rec.Header().Get("X-Set-Me") != "new" || rec.Header().Get("Proxy-Custom-Resp") != "" {
		t.Fatalf("response headers = %#v", rec.Header())
	}
	if got := rec.Header().Values("X-Add-Me"); len(got) != 2 || got[0] != "base" || got[1] != "extra" {
		t.Fatalf("response add header = %#v", got)
	}
	if got := rec.Header().Values("X-Multi"); len(got) != 2 || got[0] != "one" || got[1] != "two" {
		t.Fatalf("multi response header = %#v", got)
	}
	mu.Lock()
	got := captured
	mu.Unlock()
	if got.Method != "POST" || got.Path != "/base/pre/items" {
		t.Fatalf("upstream method/path = %s %s", got.Method, got.Path)
	}
	if got.Host != "backend.internal" {
		t.Fatalf("upstream host = %q", got.Host)
	}
	if got.Body != "hello-body" {
		t.Fatalf("upstream body = %q", got.Body)
	}
	wantQuery := map[string][]string{"keep": {"new"}, "multi": {"a", "b"}, "extra": {"e"}, "other": {"z"}}
	if fmt.Sprint(got.Query) != fmt.Sprint(wantQuery) {
		t.Fatalf("upstream query = %#v, want %#v", got.Query, wantQuery)
	}
	if len(got.Headers["Authorization"]) != 0 || len(got.Headers["Cookie"]) != 0 || len(got.Headers["X-Hop"]) != 0 || len(got.Headers["Connection"]) != 0 || len(got.Headers["Proxy-Custom"]) != 0 {
		t.Fatalf("sensitive/hop headers leaked: %#v", got.Headers)
	}
	if fmt.Sprint(got.Headers["X-Custom"]) != "[set1 set2]" {
		t.Fatalf("X-Custom = %#v", got.Headers["X-Custom"])
	}
	if fmt.Sprint(got.Headers["X-Added"]) != "[base yes]" {
		t.Fatalf("X-Added = %#v", got.Headers["X-Added"])
	}
	xff := strings.Join(got.Headers["X-Forwarded-For"], ",")
	if xff != "203.0.113.9, 192.0.2.1" {
		t.Fatalf("X-Forwarded-For = %q", xff)
	}
	if fmt.Sprint(got.Headers["X-Forwarded-Proto"]) != "[http]" || fmt.Sprint(got.Headers["X-Forwarded-Host"]) != "[Test.Example.com:8080]" {
		t.Fatalf("forwarded proto/host = %#v / %#v", got.Headers["X-Forwarded-Proto"], got.Headers["X-Forwarded-Host"])
	}
}

func TestProxyRejectsUnsafePaths(t *testing.T) {
	var hits atomic.Int32
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hits.Add(1)
		_, _ = io.WriteString(w, "bad")
	}))
	t.Cleanup(up.Close)
	rt := loadProxyScript(t, "/api", map[string]any{
		"upstreams": []any{up.URL},
		"rewrite":   map[string]any{"stripPrefix": "/api"},
	}, "")
	for _, target := range []string{"/api/../admin", "/api/%2e%2e/admin", "/api/a/../b", "/api/..%5cadmin", "/api/%2e%2e%2fadmin"} {
		req := httptest.NewRequest("GET", "http://test.local"+target, nil)
		rec := httptest.NewRecorder()
		rt.ServeHTTP(rec, req)
		if hits.Load() != 0 {
			t.Fatalf("unsafe path %q was forwarded to upstream", target)
		}
		if rec.Code == http.StatusOK && rec.Body.String() == "bad" {
			t.Fatalf("unsafe path %q returned upstream response", target)
		}
	}
}

func TestProxyHostModesAndBasePath(t *testing.T) {
	var mu sync.Mutex
	seen := map[string]string{}
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		seen[r.URL.Path] = r.Host
		mu.Unlock()
		_, _ = io.WriteString(w, r.Host)
	}))
	t.Cleanup(up.Close)
	script := fmt.Sprintf(`
app.proxy("/default", { upstreams: [%q] });
app.proxy("/preserve", { upstreams: [%q], preserveHost: true });
app.proxy("/named", { upstreams: [%q], host: "named.internal" });
`, up.URL+"/base", up.URL, up.URL)
	rt := loadProxySite(t, script, nil, 0)
	upHost := strings.TrimPrefix(up.URL, "http://")
	rec := runtimeRequest(rt, "GET", "/default/x", "", "")
	if rec.Body.String() != upHost {
		t.Fatalf("default host = %q, want %q", rec.Body.String(), upHost)
	}
	mu.Lock()
	basePathHost, ok := seen["/base/default/x"]
	mu.Unlock()
	if !ok || basePathHost != upHost {
		t.Fatalf("upstream base path not applied: seen=%#v", seen)
	}
	rec = runtimeRequest(rt, "GET", "/preserve/x", "", "")
	if rec.Body.String() != "Test.Example.com:8080" {
		t.Fatalf("preserve host = %q", rec.Body.String())
	}
	rec = runtimeRequest(rt, "GET", "/named/x", "", "")
	if rec.Body.String() != "named.internal" {
		t.Fatalf("named host = %q", rec.Body.String())
	}
}

func TestProxyErrorResponseAndLogSafety(t *testing.T) {
	closed := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
	closedURL := closed.URL
	closed.Close()

	var logBuf bytes.Buffer
	logger := slog.New(slog.NewTextHandler(&logBuf, nil))
	script := fmt.Sprintf(`
app.proxy("/def", { upstreams: [%q] });
app.proxy("/custom", {
  upstreams: [%q],
  errorResponse: { status: 503, body: "down", headers: { "X-Err": "1", "Content-Type": "application/json" } }
});
`, closedURL, closedURL)
	meta := SiteRuntimeMeta{ID: "testsite", Hosts: []string{"test.local"}}
	metaRaw, _ := json.Marshal(meta)
	dir := writeRuntimeSite(t, map[string]string{"index.js": script, "site.json": string(metaRaw)})
	cfg := runtimeConfig{SiteID: "testsite", SiteDir: dir, Logger: logger}
	rt := newSiteRuntime(cfg)
	t.Cleanup(rt.Stop)
	if err := rt.Load(); err != nil {
		t.Fatalf("Load: %v", err)
	}
	rec := runtimeRequest(rt, "GET", "/def/x", "", "")
	if rec.Code != http.StatusBadGateway || rec.Body.String() != "Bad Gateway" || !strings.HasPrefix(rec.Header().Get("Content-Type"), "text/plain") {
		t.Fatalf("default error => %d %q %q", rec.Code, rec.Body.String(), rec.Header().Get("Content-Type"))
	}
	rec = runtimeRequest(rt, "GET", "/custom/x", "", "")
	if rec.Code != http.StatusServiceUnavailable || rec.Body.String() != "down" || rec.Header().Get("X-Err") != "1" || rec.Header().Get("Content-Type") != "application/json" {
		t.Fatalf("custom error => %d %q %#v", rec.Code, rec.Body.String(), rec.Header())
	}
	req := httptest.NewRequest("POST", "http://test.local/def/secret?token=querysecret", strings.NewReader("bodysecret"))
	req.Header.Set("Authorization", "Bearer topsecret")
	req.Header.Set("Cookie", "cookie=secretcookie")
	r2 := httptest.NewRecorder()
	rt.ServeHTTP(r2, req)
	if r2.Code != http.StatusBadGateway {
		t.Fatalf("expected 502, got %d", r2.Code)
	}
	logs := logBuf.String()
	if logs == "" {
		t.Fatal("expected proxy error log")
	}
	for _, secret := range []string{"topsecret", "querysecret", "bodysecret", "secretcookie"} {
		if strings.Contains(logs, secret) {
			t.Fatalf("log leaked secret %q: %s", secret, logs)
		}
	}
	if !strings.Contains(logs, "/def/secret") {
		t.Fatalf("log missing request path: %s", logs)
	}
}

func TestProxyBodyLimit(t *testing.T) {
	var calls atomic.Int32
	var lastBody atomic.Int64
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		b, _ := io.ReadAll(r.Body)
		lastBody.Store(int64(len(b)))
		_, _ = io.WriteString(w, fmt.Sprintf("len=%d", len(b)))
	}))
	t.Cleanup(up.Close)
	rt := loadProxyScript(t, "/api", map[string]any{
		"upstreams":    []any{up.URL},
		"maxBodyBytes": 10,
	}, "")
	rec := runtimeRequest(rt, "POST", "/api/x", "0123456789A", "text/plain")
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("known-length too large => %d %q", rec.Code, rec.Body.String())
	}
	var bodyErr map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &bodyErr); err != nil || bodyErr["error"] != "请求内容过大" || bodyErr["ok"] != false {
		t.Fatalf("413 body = %q", rec.Body.String())
	}
	if calls.Load() != 0 {
		t.Fatalf("oversized request reached upstream")
	}
	rec = runtimeRequest(rt, "POST", "/api/x", "0123456789", "text/plain")
	if rec.Code != 200 || rec.Body.String() != "len=10" {
		t.Fatalf("exact limit => %d %q", rec.Code, rec.Body.String())
	}
	req := httptest.NewRequest("POST", "http://test.local/api/chunked", strings.NewReader("0123456789A"))
	req.ContentLength = -1
	rec = httptest.NewRecorder()
	rt.ServeHTTP(rec, req)
	if rec.Code != http.StatusRequestEntityTooLarge || !strings.Contains(rec.Body.String(), "请求内容过大") {
		t.Fatalf("chunked too large => %d %q", rec.Code, rec.Body.String())
	}
	if lastBody.Load() >= 11 {
		t.Fatalf("oversized chunked body reached upstream: len=%d", lastBody.Load())
	}
}

func proxyTestRequest(t *testing.T, rt *siteRuntime, method, target string) *httptest.ResponseRecorder {
	t.Helper()
	return runtimeRequest(rt, method, target, "", "")
}

func TestProxyLoadBalancerAlgorithms(t *testing.T) {
	mk := func(name string) (*httptest.Server, *atomic.Int32) {
		var n atomic.Int32
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			n.Add(1)
			_, _ = io.WriteString(w, name)
		}))
		t.Cleanup(srv.Close)
		return srv, &n
	}
	t.Run("roundRobin", func(t *testing.T) {
		a, _ := mk("A")
		b, _ := mk("B")
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "roundRobin",
		}, "")
		var got strings.Builder
		for i := 0; i < 6; i++ {
			got.WriteString(proxyTestRequest(t, rt, "GET", "/api/x").Body.String())
		}
		if got.String() != "ABABAB" {
			t.Fatalf("roundRobin sequence = %q", got.String())
		}
	})
	t.Run("weightedRoundRobin", func(t *testing.T) {
		a, _ := mk("A")
		b, _ := mk("B")
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{
				map[string]any{"url": a.URL, "weight": 1},
				map[string]any{"url": b.URL, "weight": 2},
			},
		}, "")
		counts := map[string]int{}
		for i := 0; i < 6; i++ {
			counts[proxyTestRequest(t, rt, "GET", "/api/x").Body.String()]++
		}
		if counts["A"] != 2 || counts["B"] != 4 {
			t.Fatalf("weighted counts = %#v", counts)
		}
	})
	t.Run("leastConn", func(t *testing.T) {
		entered := make(chan struct{})
		release := make(chan struct{})
		var once sync.Once
		a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			once.Do(func() { close(entered) })
			<-release
			_, _ = io.WriteString(w, "A")
		}))
		t.Cleanup(a.Close)
		b, _ := mk("B")
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "leastConn",
		}, "")
		firstDone := make(chan *httptest.ResponseRecorder, 1)
		go func() { firstDone <- proxyTestRequest(t, rt, "GET", "/api/x") }()
		select {
		case <-entered:
		case <-time.After(2 * time.Second):
			t.Fatal("first request never reached upstream A")
		}
		second := proxyTestRequest(t, rt, "GET", "/api/x")
		if second.Body.String() != "B" {
			t.Fatalf("second request should use B, got %q", second.Body.String())
		}
		close(release)
		first := <-firstDone
		if first.Body.String() != "A" {
			t.Fatalf("first request = %q", first.Body.String())
		}
	})
	t.Run("random", func(t *testing.T) {
		a, _ := mk("A")
		b, _ := mk("B")
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{
				map[string]any{"url": a.URL, "weight": 1},
				map[string]any{"url": b.URL, "weight": 3},
			},
			"loadBalancer": "random",
		}, "")
		counts := map[string]int{}
		for i := 0; i < 200; i++ {
			counts[proxyTestRequest(t, rt, "GET", "/api/x").Body.String()]++
		}
		if counts["A"] < 10 || counts["B"] < 50 || counts["B"] <= counts["A"] {
			t.Fatalf("random weighted counts = %#v", counts)
		}
	})
}
