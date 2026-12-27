package main

import (
	"encoding/json"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
	"time"
)

func newTestSiteServer(t *testing.T, root string, modify ...func(*ServerConfig)) (*SiteServer, http.Handler) {
	t.Helper()
	srv := newTestServer(root, modify...)
	return srv, srv.Handler()
}

func makeJSSite(t *testing.T, meta SiteRuntimeMeta, scripts map[string]string) string {
	t.Helper()
	root := t.TempDir()
	files := map[string]string{"public/index.html": "home"}
	for name, src := range scripts {
		files["server/"+name] = src
	}
	writeSite(t, root, "testsite", meta, files)
	return root
}

func decodeBodyMap(t *testing.T, rec *httptest.ResponseRecorder) map[string]any {
	t.Helper()
	var out map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("response body is not JSON (code=%d): %v body=%q", rec.Code, err, rec.Body.String())
	}
	return out
}

func TestJSAPIRoutingAndMethods(t *testing.T) {
	root := makeJSSite(t, SiteRuntimeMeta{Hosts: []string{"test.local"}}, map[string]string{
		"hello.js": `
module.exports = {
  get: function (ctx) {
    return { method: ctx.method, path: ctx.path, q: ctx.query.q };
  },
  post: function (ctx) {
    return ctx.json(201, { got: ctx.body });
  }
};`,
		"any.js":        `module.exports = { any: function (ctx) { return { h: "any", m: ctx.method }; } };`,
		"sub/item.js":   `module.exports = { get: function () { return { item: true }; } };`,
		"index.js":      `module.exports = { get: function () { return { root: true }; } };`,
		"healthz.js":    `module.exports = { get: function () { return { hijack: true }; } };`,
		"both.js":       `module.exports = { get: function () { return { file: "file" }; } };`,
		"both/index.js": `module.exports = { get: function () { return { file: "index" }; } };`,
	})
	_, h := newTestSiteServer(t, root, func(c *ServerConfig) { c.Version = "1.2.3" })

	rec := doRequest(h, http.MethodGet, "test.local", "/api/hello?q=x", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/hello => %d %q", rec.Code, rec.Body.String())
	}
	if ct := rec.Header().Get("Content-Type"); !strings.Contains(ct, "application/json") {
		t.Fatalf("GET /api/hello content-type = %q", ct)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("GET /api/hello cache-control = %q", cc)
	}
	got := decodeBodyMap(t, rec)
	if got["method"] != "GET" || got["path"] != "/api/hello" || got["q"] != "x" {
		t.Fatalf("GET /api/hello body = %#v", got)
	}

	req := httptest.NewRequest(http.MethodPost, "/api/hello", strings.NewReader(`{"a":1}`))
	req.Host = "test.local"
	req.Header.Set("Content-Type", "application/json")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusCreated {
		t.Fatalf("POST /api/hello => %d %q", rec.Code, rec.Body.String())
	}
	got = decodeBodyMap(t, rec)
	gotBody, ok := got["got"].(map[string]any)
	if !ok || gotBody["a"] != float64(1) {
		t.Fatalf("POST /api/hello body = %#v", got)
	}

	rec = doRequest(h, http.MethodPut, "test.local", "/api/hello", nil)
	if rec.Code != http.StatusMethodNotAllowed {
		t.Fatalf("PUT /api/hello => %d %q", rec.Code, rec.Body.String())
	}
	if allow := rec.Header().Get("Allow"); allow != "GET, POST" {
		t.Fatalf("PUT /api/hello Allow = %q, want %q", allow, "GET, POST")
	}
	if body := decodeBodyMap(t, rec); body["ok"] != false {
		t.Fatalf("PUT /api/hello body = %#v", body)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/any", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/any => %d", rec.Code)
	}
	if got = decodeBodyMap(t, rec); got["h"] != "any" || got["m"] != "GET" {
		t.Fatalf("GET /api/any body = %#v", got)
	}
	rec = doRequest(h, http.MethodDelete, "test.local", "/api/any", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("DELETE /api/any => %d", rec.Code)
	}
	if got = decodeBodyMap(t, rec); got["m"] != "DELETE" {
		t.Fatalf("DELETE /api/any body = %#v", got)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/sub/item", nil)
	if rec.Code != http.StatusOK || decodeBodyMap(t, rec)["item"] != true {
		t.Fatalf("GET /api/sub/item => %d %q", rec.Code, rec.Body.String())
	}
	rec = doRequest(h, http.MethodGet, "test.local", "/api", nil)
	if rec.Code != http.StatusOK || decodeBodyMap(t, rec)["root"] != true {
		t.Fatalf("GET /api => %d %q", rec.Code, rec.Body.String())
	}
	rec = doRequest(h, http.MethodGet, "test.local", "/api/both", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/both => %d", rec.Code)
	}
	if got = decodeBodyMap(t, rec); got["file"] != "file" {
		t.Fatalf("GET /api/both should prefer both.js, got %#v", got)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/unknown", nil)
	if rec.Code != http.StatusNotFound {
		t.Fatalf("GET /api/unknown => %d", rec.Code)
	}
	if got = decodeBodyMap(t, rec); got["ok"] != false || got["error"] != "接口不存在" {
		t.Fatalf("GET /api/unknown body = %#v", got)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/healthz", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/healthz => %d", rec.Code)
	}
	if got = decodeBodyMap(t, rec); got["hijack"] != nil || got["service"] != "xinfu-site" || got["version"] != "1.2.3" {
		t.Fatalf("GET /api/healthz should be host handler, got %#v", got)
	}

	for _, target := range []string{"/api/../site.json", "/api/%2e%2e/site.json", "/api/..%5Csite.json"} {
		rec = doRequest(h, http.MethodGet, "test.local", target, nil)
		if rec.Code != http.StatusNotFound {
			t.Fatalf("%s => %d, want 404", target, rec.Code)
		}
		if strings.Contains(rec.Body.String(), "module.exports") || strings.Contains(rec.Body.String(), "testsite") {
			t.Fatalf("%s leaked script/meta: %q", target, rec.Body.String())
		}
	}
}

func TestJSAPICtxAndResponseHelpers(t *testing.T) {
	root := makeJSSite(t, SiteRuntimeMeta{Hosts: []string{"test.local"}}, map[string]string{
		"json.js": `module.exports = { post: function (ctx) { return ctx.json(201, { created: true }, { "X-Test": "1" }); } };`,
		"text.js": `module.exports = { get: function (ctx) { return ctx.text(202, "hi"); } };`,
		"obj.js":  `module.exports = { get: function (ctx) { return { a: 1 }; } };`,
		"empty.js": `module.exports = {
  get: function (ctx) {},
  post: function (ctx) { return null; }
};`,
		"override.js": `module.exports = { get: function (ctx) {
  return ctx.text(200, "x", { "Cache-Control": "public, max-age=60", "Content-Type": "text/csv" });
} };`,
		"echo.js": `module.exports = {
  any: function (ctx) {
    return {
      method: ctx.method,
      body: ctx.body,
      bodyText: ctx.bodyText,
      bodyError: ctx.bodyError,
      headers: ctx.headers["x-test"],
      multi: ctx.headers["x-multi"],
      query: ctx.query,
      host: ctx.host
    };
  }
};`,
	})
	srv, h := newTestSiteServer(t, root)
	_ = srv

	rec := doRequest(h, http.MethodPost, "test.local", "/api/json", nil)
	if rec.Code != http.StatusCreated {
		t.Fatalf("POST /api/json => %d %q", rec.Code, rec.Body.String())
	}
	if ct := rec.Header().Get("Content-Type"); ct != "application/json; charset=utf-8" {
		t.Fatalf("json content-type = %q", ct)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("json cache-control = %q", cc)
	}
	if xt := rec.Header().Get("X-Test"); xt != "1" {
		t.Fatalf("json X-Test = %q", xt)
	}
	if body := rec.Body.String(); body != `{"created":true}` {
		t.Fatalf("json body = %q", body)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/text", nil)
	if rec.Code != http.StatusAccepted || rec.Body.String() != "hi" {
		t.Fatalf("GET /api/text => %d %q", rec.Code, rec.Body.String())
	}
	if ct := rec.Header().Get("Content-Type"); ct != "text/plain; charset=utf-8" {
		t.Fatalf("text content-type = %q", ct)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("text cache-control = %q", cc)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/obj", nil)
	if rec.Code != http.StatusOK || rec.Body.String() != `{"a":1}` {
		t.Fatalf("GET /api/obj => %d %q", rec.Code, rec.Body.String())
	}
	if ct := rec.Header().Get("Content-Type"); !strings.Contains(ct, "application/json") {
		t.Fatalf("obj content-type = %q", ct)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("obj cache-control = %q", cc)
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/empty", nil)
	if rec.Code != http.StatusNoContent || rec.Body.Len() != 0 {
		t.Fatalf("GET /api/empty => %d body=%q", rec.Code, rec.Body.String())
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("empty cache-control = %q", cc)
	}
	rec = doRequest(h, http.MethodPost, "test.local", "/api/empty", nil)
	if rec.Code != http.StatusNoContent || rec.Body.Len() != 0 {
		t.Fatalf("POST /api/empty(null) => %d body=%q", rec.Code, rec.Body.String())
	}

	rec = doRequest(h, http.MethodGet, "test.local", "/api/override", nil)
	if rec.Code != http.StatusOK || rec.Body.String() != "x" {
		t.Fatalf("GET /api/override => %d %q", rec.Code, rec.Body.String())
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "public, max-age=60" {
		t.Fatalf("override cache-control = %q", cc)
	}
	if ct := rec.Header().Get("Content-Type"); ct != "text/csv" {
		t.Fatalf("override content-type = %q", ct)
	}

	// GET echo：query 取首值，headers 为小写键，空 body。
	req := httptest.NewRequest(http.MethodGet, "/api/echo?x=1&x=2&y=hello", nil)
	req.Host = "TEST.local:8080"
	req.Header.Set("X-Test", "v1")
	req.Header.Add("X-Multi", "a")
	req.Header.Add("X-Multi", "b")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/echo => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeBodyMap(t, rec)
	if got["method"] != "GET" || got["host"] != "test.local" || got["headers"] != "v1" || got["multi"] != "a, b" {
		t.Fatalf("GET /api/echo meta = %#v", got)
	}
	if got["body"] != nil || got["bodyText"] != "" || got["bodyError"] != "" {
		t.Fatalf("GET /api/echo empty body = %#v", got)
	}
	query, ok := got["query"].(map[string]any)
	if !ok || query["x"] != "1" || query["y"] != "hello" {
		t.Fatalf("GET /api/echo query = %#v", got["query"])
	}

	// POST JSON：body 解析、bodyText 原样、host 规范化。
	req = httptest.NewRequest(http.MethodPost, "/api/echo", strings.NewReader(`{"a":1,"b":"x"}`))
	req.Host = "test.local"
	req.Header.Set("Content-Type", "application/json; charset=utf-8")
	req.Header.Set("X-Test", "v2")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/echo JSON => %d %q", rec.Code, rec.Body.String())
	}
	got = decodeBodyMap(t, rec)
	body, ok := got["body"].(map[string]any)
	if !ok || body["a"] != float64(1) || body["b"] != "x" {
		t.Fatalf("POST JSON body = %#v", got["body"])
	}
	if got["bodyText"] != `{"a":1,"b":"x"}` || got["bodyError"] != "" || got["headers"] != "v2" {
		t.Fatalf("POST JSON echo = %#v", got)
	}

	// 非法 JSON：body 为 null，bodyError 非空，bodyText 保留原文。
	req = httptest.NewRequest(http.MethodPost, "/api/echo", strings.NewReader(`{bad`))
	req.Host = "test.local"
	req.Header.Set("Content-Type", "application/json")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/echo bad JSON => %d %q", rec.Code, rec.Body.String())
	}
	got = decodeBodyMap(t, rec)
	if got["body"] != nil || got["bodyText"] != "{bad" || got["bodyError"] == "" || got["bodyError"] == nil {
		t.Fatalf("bad JSON echo = %#v", got)
	}

	// 非 JSON Content-Type：body 为 null，bodyError 为空。
	req = httptest.NewRequest(http.MethodPost, "/api/echo", strings.NewReader("hello plain"))
	req.Host = "test.local"
	req.Header.Set("Content-Type", "text/plain")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/echo text => %d", rec.Code)
	}
	got = decodeBodyMap(t, rec)
	if got["body"] != nil || got["bodyText"] != "hello plain" || got["bodyError"] != "" {
		t.Fatalf("text body echo = %#v", got)
	}

	// JSON 空体：body 为 null，bodyError 为空。
	req = httptest.NewRequest(http.MethodPost, "/api/echo", nil)
	req.Host = "test.local"
	req.Header.Set("Content-Type", "application/json")
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("POST /api/echo empty => %d", rec.Code)
	}
	got = decodeBodyMap(t, rec)
	if got["body"] != nil || got["bodyText"] != "" || got["bodyError"] != "" {
		t.Fatalf("empty JSON body echo = %#v", got)
	}

	// HEAD 请求可以执行脚本但不发送 body。
	rec = doRequest(h, http.MethodGet, "test.local", "/api/text", nil)
	_ = rec
	req = httptest.NewRequest(http.MethodHead, "/api/echo", nil)
	req.Host = "test.local"
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK || rec.Body.Len() != 0 {
		t.Fatalf("HEAD /api/echo => %d bodyLen=%d", rec.Code, rec.Body.Len())
	}
}

func TestJSAPIErrorsAndLimits(t *testing.T) {
	root := makeJSSite(t, SiteRuntimeMeta{Hosts: []string{"test.local"}}, map[string]string{
		"throw.js":    `module.exports = { get: function () { throw new Error("boom"); } };`,
		"loop.js":     `module.exports = { get: function () { while (true) {} } };`,
		"syntax.js":   `module.exports = { get: function ( { };`,
		"circular.js": `var a = {}; a.self = a; module.exports = { get: function () { return a; } };`,
		"jsoncirc.js": `var a = {}; a.self = a; module.exports = { get: function (ctx) { return ctx.json(200, a); } };`,
		"limit.js":    `module.exports = { any: function () { return { ok: true }; } };`,
	})
	srv, h := newTestSiteServer(t, root)
	srv.js.timeout = 50 * time.Millisecond

	for _, target := range []string{"/api/throw", "/api/syntax", "/api/circular", "/api/jsoncirc"} {
		rec := doRequest(h, http.MethodGet, "test.local", target, nil)
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("%s => %d, want 500 (body %q)", target, rec.Code, rec.Body.String())
		}
		body := decodeBodyMap(t, rec)
		if body["ok"] != false || body["error"] != "接口处理失败" {
			t.Fatalf("%s body = %#v", target, body)
		}
	}

	start := time.Now()
	rec := doRequest(h, http.MethodGet, "test.local", "/api/loop", nil)
	elapsed := time.Since(start)
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("GET /api/loop => %d, want 504 (body %q)", rec.Code, rec.Body.String())
	}
	if elapsed > time.Second {
		t.Fatalf("timeout took too long: %v", elapsed)
	}
	body := decodeBodyMap(t, rec)
	if body["ok"] != false || body["error"] != "接口处理超时" {
		t.Fatalf("timeout body = %#v", body)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("timeout cache-control = %q", cc)
	}

	bigBody := strings.Repeat("a", 64*1024+1)
	req := httptest.NewRequest(http.MethodPost, "/api/limit", strings.NewReader(bigBody))
	req.Header.Set("Content-Type", "text/plain")
	req.Host = "test.local"
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("oversized body => %d, want 413 (body %q)", rec.Code, rec.Body.String())
	}
	body = decodeBodyMap(t, rec)
	if body["ok"] != false || body["error"] != "请求内容过大" {
		t.Fatalf("oversized body = %#v", body)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("413 cache-control = %q", cc)
	}

	// 恰好等于上限允许通过。
	req = httptest.NewRequest(http.MethodPost, "/api/limit", strings.NewReader(strings.Repeat("a", 64*1024)))
	req.Header.Set("Content-Type", "text/plain")
	req.Host = "test.local"
	rec = httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("body at limit => %d, want 200 (body %q)", rec.Code, rec.Body.String())
	}
}

func TestJSAPIHotReloadAndIsolation(t *testing.T) {
	root := makeJSSite(t, SiteRuntimeMeta{Hosts: []string{"test.local"}}, map[string]string{
		"state.js": `var counter = 0;
module.exports = { get: function (ctx) { counter++; return ctx.json(200, { n: counter }); } };`,
	})
	_, h := newTestSiteServer(t, root)

	for i := 0; i < 2; i++ {
		rec := doRequest(h, http.MethodGet, "test.local", "/api/state", nil)
		if rec.Code != http.StatusOK {
			t.Fatalf("GET /api/state #%d => %d", i+1, rec.Code)
		}
		if got := decodeBodyMap(t, rec); got["n"] != float64(1) {
			t.Fatalf("GET /api/state #%d n=%v, want 1 (fresh runtime per request)", i+1, got["n"])
		}
	}

	scriptPath := filepath.Join(root, "testsite", "server", "state.js")
	if err := os.WriteFile(scriptPath, []byte(`module.exports = { get: function () { return { n: 2 }; } };`), 0o644); err != nil {
		t.Fatalf("rewrite script: %v", err)
	}
	future := time.Now().Add(2 * time.Second)
	if err := os.Chtimes(scriptPath, future, future); err != nil {
		t.Fatalf("chtimes: %v", err)
	}
	rec := doRequest(h, http.MethodGet, "test.local", "/api/state", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/state after edit => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeBodyMap(t, rec); got["n"] != float64(2) {
		t.Fatalf("hot reload n=%v, want 2", got["n"])
	}
}

func contactTestSite(t *testing.T) string {
	t.Helper()
	src, err := os.ReadFile(filepath.Join("sites", "guizhouxinfu", "lib", "contact.js"))
	if err != nil {
		t.Fatalf("read contact.js: %v", err)
	}
	root := t.TempDir()
	writeSite(t, root, "xinfu", SiteRuntimeMeta{Hosts: []string{"xinfu.local"}, Default: true}, map[string]string{
		"public/index.html": "home",
		"server/contact.js": string(src),
	})
	return root
}

func postContact(t *testing.T, h http.Handler, body, contentType string) *httptest.ResponseRecorder {
	t.Helper()
	req := httptest.NewRequest(http.MethodPost, "/api/contact", strings.NewReader(body))
	req.Host = "xinfu.local"
	if contentType != "" {
		req.Header.Set("Content-Type", contentType)
	}
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, req)
	return rec
}

func TestContactJSHandler(t *testing.T) {
	root := contactTestSite(t)
	_, h := newTestSiteServer(t, root)

	before := snapshotFiles(t, root)

	validPayload := `{"name":"张三","company":"测试公司","phone":"13800138000","email":"zhang@example.com","interest":"软件定制与系统集成","message":"我们希望开发一个企业官网和配套管理系统。","consent":true,"website":""}`
	idRe := regexp.MustCompile(`^XF-\d{8}-[0-9A-F]{6}$`)

	rec := postContact(t, h, validPayload, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("valid contact => %d %q", rec.Code, rec.Body.String())
	}
	body := decodeBodyMap(t, rec)
	if body["ok"] != true {
		t.Fatalf("valid contact body = %#v", body)
	}
	if id, _ := body["id"].(string); !idRe.MatchString(id) {
		t.Fatalf("valid contact id = %q", id)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("contact cache-control = %q", cc)
	}

	// 所有 8 个咨询方向均有效；手机/邮箱可只填一项。
	for _, interest := range []string{
		"软件定制与系统集成", "数据服务与技术咨询", "数字营销与广告传播", "数字文创与内容服务",
		"企业咨询与教育培训", "会展活动与综合策划", "许可项目咨询", "其他合作",
	} {
		payload := `{"name":"李四","phone":"13800138000","interest":"` + interest + `","message":"我们有一个项目希望进一步沟通合作细节。","consent":true,"website":""}`
		rec := postContact(t, h, payload, "application/json")
		if rec.Code != http.StatusOK {
			t.Fatalf("interest %q with phone only => %d %q", interest, rec.Code, rec.Body.String())
		}
		if got := decodeBodyMap(t, rec); got["ok"] != true {
			t.Fatalf("interest %q body = %#v", interest, got)
		}
	}
	rec = postContact(t, h, `{"name":"李四","email":"li@example.com","interest":"其他合作","message":"我们有一个项目希望进一步沟通合作细节。","consent":true,"website":""}`, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("email only => %d %q", rec.Code, rec.Body.String())
	}

	// 蜜罐字段非空（即使其余字段为空）也返回成功编号。
	rec = postContact(t, h, `{"website":"http://spam.example"}`, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("honeypot => %d %q", rec.Code, rec.Body.String())
	}
	body = decodeBodyMap(t, rec)
	if body["ok"] != true {
		t.Fatalf("honeypot body = %#v", body)
	}
	if id, _ := body["id"].(string); !idRe.MatchString(id) {
		t.Fatalf("honeypot id = %q", id)
	}

	// 422 校验错误。
	modify := func(base string, fn func(map[string]any)) string {
		var m map[string]any
		if err := json.Unmarshal([]byte(base), &m); err != nil {
			t.Fatalf("unmarshal base: %v", err)
		}
		fn(m)
		b, err := json.Marshal(m)
		if err != nil {
			t.Fatalf("marshal modified: %v", err)
		}
		return string(b)
	}
	cases := []struct {
		name       string
		payload    string
		wantFields []string
	}{
		{"empty-object", `{}`, []string{"name", "contact", "interest", "message", "consent"}},
		{"bad-phone", modify(validPayload, func(m map[string]any) { m["phone"] = "abc" }), []string{"phone"}},
		{"bad-email", modify(validPayload, func(m map[string]any) { m["email"] = "not-an-email" }), []string{"email"}},
		{"short-message", modify(validPayload, func(m map[string]any) { m["message"] = "太短了" }), []string{"message"}},
		{"long-message", modify(validPayload, func(m map[string]any) { m["message"] = strings.Repeat("字", 2001) }), []string{"message"}},
		{"no-consent", modify(validPayload, func(m map[string]any) { m["consent"] = false }), []string{"consent"}},
		{"bad-interest", modify(validPayload, func(m map[string]any) { m["interest"] = "不存在" }), []string{"interest"}},
		{"no-contact", modify(validPayload, func(m map[string]any) { m["phone"] = ""; m["email"] = "" }), []string{"contact"}},
		{"long-name", modify(validPayload, func(m map[string]any) { m["name"] = strings.Repeat("名", 41) }), []string{"name"}},
		{"long-company", modify(validPayload, func(m map[string]any) { m["company"] = strings.Repeat("公", 101) }), []string{"company"}},
	}
	for _, tc := range cases {
		rec := postContact(t, h, tc.payload, "application/json")
		if rec.Code != http.StatusUnprocessableEntity {
			t.Fatalf("%s => %d, want 422 (body %q)", tc.name, rec.Code, rec.Body.String())
		}
		body := decodeBodyMap(t, rec)
		if body["ok"] != false || body["error"] != "请检查表单中标出的内容。" {
			t.Fatalf("%s top-level = %#v", tc.name, body)
		}
		fields, ok := body["fields"].(map[string]any)
		if !ok {
			t.Fatalf("%s missing fields: %#v", tc.name, body)
		}
		for _, key := range tc.wantFields {
			if msg, _ := fields[key].(string); msg == "" {
				t.Fatalf("%s missing fields[%q]: %#v", tc.name, key, fields)
			}
		}
	}

	// 400：未知字段、非法 JSON、非对象、类型错误、非 JSON Content-Type。
	for _, tc := range []struct {
		name        string
		body        string
		contentType string
	}{
		{"unknown-field", modify(validPayload, func(m map[string]any) { m["extra"] = 1 }), "application/json"},
		{"invalid-json", `{"name":`, "application/json"},
		{"array-body", `[1,2]`, "application/json"},
		{"null-body", `null`, "application/json"},
		{"wrong-type", modify(validPayload, func(m map[string]any) { m["name"] = 123 }), "application/json"},
		{"non-json-content-type", validPayload, "text/plain"},
	} {
		rec := postContact(t, h, tc.body, tc.contentType)
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("%s => %d, want 400 (body %q)", tc.name, rec.Code, rec.Body.String())
		}
		body := decodeBodyMap(t, rec)
		if body["ok"] != false || body["error"] != "请求格式有误，请刷新页面后重试。" {
			t.Fatalf("%s body = %#v", tc.name, body)
		}
	}

	// 413：超过 contact 自身的 16KB 限制（仍小于宿主 64KB 上限）。
	bigContact := `{"name":"张三","message":"` + strings.Repeat("a", 17*1024) + `"}`
	rec = postContact(t, h, bigContact, "application/json")
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("big contact => %d, want 413 (body %q)", rec.Code, rec.Body.String())
	}
	body = decodeBodyMap(t, rec)
	if body["ok"] != false || body["error"] != "提交内容过长，请精简后重试。" {
		t.Fatalf("big contact body = %#v", body)
	}

	// 多字节 UTF-8：6000 个汉字约 18KB 字节，但 JS length 约 6K，应按字节返回 413。
	bigUTF8 := `{"name":"张三","message":"` + strings.Repeat("字", 6000) + `"}`
	rec = postContact(t, h, bigUTF8, "application/json")
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("big UTF-8 contact => %d, want 413 (body %q)", rec.Code, rec.Body.String())
	}
	body = decodeBodyMap(t, rec)
	if body["ok"] != false || body["error"] != "提交内容过长，请精简后重试。" {
		t.Fatalf("big UTF-8 contact body = %#v", body)
	}

	// GET 等非 POST 方法由宿主返回 405 + Allow: POST。
	for _, method := range []string{http.MethodGet, http.MethodPut, http.MethodDelete} {
		rec := doRequest(h, method, "xinfu.local", "/api/contact", nil)
		if rec.Code != http.StatusMethodNotAllowed {
			t.Fatalf("%s /api/contact => %d, want 405", method, rec.Code)
		}
		if allow := rec.Header().Get("Allow"); allow != "POST" {
			t.Fatalf("%s /api/contact Allow = %q, want POST", method, allow)
		}
		if got := decodeBodyMap(t, rec); got["ok"] != false {
			t.Fatalf("%s /api/contact body = %#v", method, got)
		}
	}

	after := snapshotFiles(t, root)
	if strings.Join(before, "\n") != strings.Join(after, "\n") {
		t.Fatalf("contact handler changed files:\nbefore=%v\nafter=%v", before, after)
	}
	for _, p := range after {
		if strings.Contains(p, "leads.jsonl") || strings.Contains(p, "data") {
			t.Fatalf("unexpected data file created: %s", p)
		}
	}
}

func snapshotFiles(t *testing.T, root string) []string {
	t.Helper()
	var files []string
	err := filepath.WalkDir(root, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(root, p)
		if err != nil {
			return err
		}
		files = append(files, filepath.ToSlash(rel))
		return nil
	})
	if err != nil {
		t.Fatalf("walk %s: %v", root, err)
	}
	return files
}
