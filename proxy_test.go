package main

import (
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func loadProxySite(t *testing.T, script string, settings map[string]any, timeoutMs int64) *siteRuntime {
	t.Helper()
	meta := SiteRuntimeMeta{
		ID:               "testsite",
		Hosts:            []string{"test.local"},
		BaseURL:          "https://test.example.com",
		AssetVersion:     "v1",
		Settings:         settings,
		RuntimeTimeoutMs: timeoutMs,
	}
	metaRaw, _ := json.Marshal(meta)
	return loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js":  script,
		"site.json": string(metaRaw),
	}))
}

func loadProxyScript(t *testing.T, pattern string, cfg map[string]any, extra string) *siteRuntime {
	t.Helper()
	cfgRaw, err := json.Marshal(cfg)
	if err != nil {
		t.Fatalf("marshal proxy config: %v", err)
	}
	patRaw, _ := json.Marshal(pattern)
	script := fmt.Sprintf("app.proxy(%s, %s);\n%s", patRaw, cfgRaw, extra)
	return loadProxySite(t, script, nil, 0)
}

func upstreamServer(t *testing.T, body string) *httptest.Server {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, body)
	}))
	t.Cleanup(srv.Close)
	return srv
}

func minimalProxyCfg(upstream string) map[string]any {
	return map[string]any{"upstreams": []any{upstream}}
}

func proxyLoadError(t *testing.T, script string) error {
	t.Helper()
	siteDir := writeRuntimeSite(t, map[string]string{"index.js": script})
	cfg := runtimeConfig{
		SiteID:  "testsite",
		SiteDir: siteDir,
		Logger:  slog.New(slog.NewTextHandler(io.Discard, nil)),
	}
	rt := newSiteRuntime(cfg)
	t.Cleanup(rt.Stop)
	return rt.Load()
}

func TestProxyConfigValidationAndLoadErrors(t *testing.T) {
	up := upstreamServer(t, "ok")
	validUp := up.URL
	base := func() map[string]any { return minimalProxyCfg(validUp) }
	cases := []struct {
		name    string
		pattern string
		mutate  func(cfg map[string]any)
		want    string
	}{
		{name: "bad pattern", pattern: "api", mutate: func(c map[string]any) {}, want: "pattern"},
		{name: "unknown field", pattern: "/api", mutate: func(c map[string]any) { c["nope"] = 1 }, want: "未知字段"},
		{name: "missing upstreams", pattern: "/api", mutate: func(c map[string]any) { delete(c, "upstreams") }, want: "upstreams"},
		{name: "empty upstreams", pattern: "/api", mutate: func(c map[string]any) { c["upstreams"] = []any{} }, want: "upstreams"},
		{name: "invalid upstream scheme", pattern: "/api", mutate: func(c map[string]any) { c["upstreams"] = []any{"ftp://x"} }, want: "http/https"},
		{name: "upstream userinfo", pattern: "/api", mutate: func(c map[string]any) { c["upstreams"] = []any{"http://u:p@x/"} }, want: "用户信息"},
		{name: "upstream query", pattern: "/api", mutate: func(c map[string]any) { c["upstreams"] = []any{"http://x/?a=1"} }, want: "查询"},
		{name: "upstream weight", pattern: "/api", mutate: func(c map[string]any) {
			c["upstreams"] = []any{map[string]any{"url": validUp, "weight": 0}}
		}, want: "weight"},
		{name: "upstream unknown field", pattern: "/api", mutate: func(c map[string]any) {
			c["upstreams"] = []any{map[string]any{"url": validUp, "x": 1}}
		}, want: "未知字段"},
		{name: "bad match", pattern: "/api", mutate: func(c map[string]any) { c["match"] = "glob" }, want: "match"},
		{name: "bad regex", pattern: "/api/[", mutate: func(c map[string]any) { c["match"] = "regex" }, want: "regex"},
		{name: "methods empty", pattern: "/api", mutate: func(c map[string]any) { c["methods"] = []any{} }, want: "methods"},
		{name: "methods invalid", pattern: "/api", mutate: func(c map[string]any) { c["methods"] = []any{"TRACE"} }, want: "方法"},
		{name: "methods duplicate", pattern: "/api", mutate: func(c map[string]any) { c["methods"] = []any{"GET", "get"} }, want: "重复"},
		{name: "bad loadBalancer", pattern: "/api", mutate: func(c map[string]any) { c["loadBalancer"] = "hash" }, want: "loadBalancer"},
		{name: "health unknown field", pattern: "/api", mutate: func(c map[string]any) {
			c["healthCheck"] = map[string]any{"enabled": true, "x": 1}
		}, want: "未知字段"},
		{name: "health expected empty", pattern: "/api", mutate: func(c map[string]any) {
			c["healthCheck"] = map[string]any{"enabled": true, "expectedStatus": []any{}}
		}, want: "expectedStatus"},
		{name: "health expected range", pattern: "/api", mutate: func(c map[string]any) {
			c["healthCheck"] = map[string]any{"enabled": true, "expectedStatus": []any{99}}
		}, want: "100"},
		{name: "health interval", pattern: "/api", mutate: func(c map[string]any) {
			c["healthCheck"] = map[string]any{"enabled": true, "intervalMs": 10}
		}, want: "intervalMs"},
		{name: "health interval overflow", pattern: "/api", mutate: func(c map[string]any) {
			c["healthCheck"] = map[string]any{"enabled": true, "intervalMs": 999999999999999}
		}, want: "过大"},
		{name: "timeout overflow", pattern: "/api", mutate: func(c map[string]any) {
			c["timeouts"] = map[string]any{"responseMs": 999999999999999}
		}, want: "过大"},
		{name: "stream flush overflow", pattern: "/api", mutate: func(c map[string]any) {
			c["streaming"] = map[string]any{"flushIntervalMs": 999999999999999}
		}, want: "过大"},
		{name: "backoff overflow", pattern: "/api", mutate: func(c map[string]any) {
			c["retry"] = map[string]any{"backoffMs": 999999999999999}
		}, want: "过大"},
		{name: "rewrite unknown field", pattern: "/api", mutate: func(c map[string]any) {
			c["rewrite"] = map[string]any{"x": 1}
		}, want: "未知字段"},
		{name: "rewrite strip prefix", pattern: "/api", mutate: func(c map[string]any) {
			c["rewrite"] = map[string]any{"stripPrefix": "api"}
		}, want: "stripPrefix"},
		{name: "rewrite regex pair", pattern: "/api", mutate: func(c map[string]any) {
			c["rewrite"] = map[string]any{"pathRegex": "^/a"}
		}, want: "同时配置"},
		{name: "header invalid name", pattern: "/api", mutate: func(c map[string]any) {
			c["headers"] = map[string]any{"request": map[string]any{"set": map[string]any{"Bad Header": "v"}}}
		}, want: "头名称"},
		{name: "header crlf", pattern: "/api", mutate: func(c map[string]any) {
			c["headers"] = map[string]any{"request": map[string]any{"set": map[string]any{"X-A": "a\r\nb"}}}
		}, want: "换行"},
		{name: "header hop by hop", pattern: "/api", mutate: func(c map[string]any) {
			c["headers"] = map[string]any{"response": map[string]any{"set": map[string]any{"Connection": "close"}}}
		}, want: "hop-by-hop"},
		{name: "timeouts bad", pattern: "/api", mutate: func(c map[string]any) {
			c["timeouts"] = map[string]any{"responseMs": 0}
		}, want: "responseMs"},
		{name: "retry attempts", pattern: "/api", mutate: func(c map[string]any) {
			c["retry"] = map[string]any{"attempts": 11}
		}, want: "attempts"},
		{name: "retry status", pattern: "/api", mutate: func(c map[string]any) {
			c["retry"] = map[string]any{"statuses": []any{600}}
		}, want: "状态码"},
		{name: "tls bad ca", pattern: "/api", mutate: func(c map[string]any) {
			c["tls"] = map[string]any{"caPem": "not pem"}
		}, want: "caPem"},
		{name: "tls pair", pattern: "/api", mutate: func(c map[string]any) {
			c["tls"] = map[string]any{"clientCertPem": "x"}
		}, want: "成对"},
		{name: "tls bad pair", pattern: "/api", mutate: func(c map[string]any) {
			c["tls"] = map[string]any{"clientCertPem": "x", "clientKeyPem": "y"}
		}, want: "客户端证书"},
		{name: "error status", pattern: "/api", mutate: func(c map[string]any) {
			c["errorResponse"] = map[string]any{"status": 200}
		}, want: "status"},
		{name: "error header hop", pattern: "/api", mutate: func(c map[string]any) {
			c["errorResponse"] = map[string]any{"headers": map[string]any{"Transfer-Encoding": "chunked"}}
		}, want: "hop-by-hop"},
		{name: "maxBodyBytes", pattern: "/api", mutate: func(c map[string]any) { c["maxBodyBytes"] = 0 }, want: "maxBodyBytes"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			cfg := base()
			tc.mutate(cfg)
			cfgRaw, _ := json.Marshal(cfg)
			patRaw, _ := json.Marshal(tc.pattern)
			script := fmt.Sprintf("app.proxy(%s, %s);", patRaw, cfgRaw)
			err := proxyLoadError(t, script)
			if err == nil {
				t.Fatalf("expected load error containing %q", tc.want)
			}
			if !strings.Contains(err.Error(), tc.want) {
				t.Fatalf("load error = %q, want substring %q", err.Error(), tc.want)
			}
		})
	}
	t.Run("function value", func(t *testing.T) {
		err := proxyLoadError(t, `app.proxy("/api", { upstreams: [function () {}] });`)
		if err == nil || !strings.Contains(err.Error(), "不支持") {
			t.Fatalf("function config error = %v", err)
		}
	})
	t.Run("cyclic config rejected without crash", func(t *testing.T) {
		cfgRaw, _ := json.Marshal(minimalProxyCfg(validUp))
		err := proxyLoadError(t, fmt.Sprintf(`var c = %s; c.self = c; app.proxy("/api", c);`, cfgRaw))
		if err == nil || (!strings.Contains(err.Error(), "循环引用") && !strings.Contains(err.Error(), "嵌套过深")) {
			t.Fatalf("cyclic config error = %v", err)
		}
	})
	t.Run("duplicate pattern", func(t *testing.T) {
		cfgRaw, _ := json.Marshal(minimalProxyCfg(validUp))
		script := fmt.Sprintf(`app.proxy("/api", %s); app.proxy("/api", %s);`, cfgRaw, cfgRaw)
		err := proxyLoadError(t, script)
		if err == nil || !strings.Contains(err.Error(), "重复") {
			t.Fatalf("duplicate error = %v", err)
		}
	})
	t.Run("runtime registration rejected", func(t *testing.T) {
		cfgRaw, _ := json.Marshal(minimalProxyCfg(validUp))
		script := fmt.Sprintf(`
app.get("/reg", function () {
  try {
    app.proxy("/late", %s);
    return { err: "" };
  } catch (e) {
    return { err: String(e) };
  }
});`, cfgRaw)
		rt := loadProxySite(t, script, nil, 0)
		rec := runtimeRequest(rt, http.MethodGet, "/reg", "", "")
		if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "加载阶段") {
			t.Fatalf("runtime proxy registration => %d %q", rec.Code, rec.Body.String())
		}
	})
}
