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
)

func contactTestSite(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	siteDir := filepath.Join(root, "xinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), siteDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	metaPath := filepath.Join(siteDir, "site.json")
	raw, err := os.ReadFile(metaPath)
	if err != nil {
		t.Fatalf("read generated site.json: %v", err)
	}
	var meta SiteRuntimeMeta
	if err := json.Unmarshal(raw, &meta); err != nil {
		t.Fatalf("parse generated site.json: %v", err)
	}
	meta.ID = "xinfu"
	meta.Hosts = []string{"xinfu.local"}
	meta.Default = true
	raw, err = json.MarshalIndent(meta, "", "  ")
	if err != nil {
		t.Fatalf("marshal test site.json: %v", err)
	}
	if err := os.WriteFile(metaPath, append(raw, '\n'), 0o644); err != nil {
		t.Fatalf("write test site.json: %v", err)
	}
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
	h := newTestServer(t, root).Handler()

	before := snapshotFiles(t, root)

	validPayload := `{"name":"张三","company":"测试公司","phone":"13800138000","email":"zhang@example.com","interest":"软件定制与系统集成","message":"我们希望开发一个企业官网和配套管理系统。","consent":true,"website":""}`
	idRe := regexp.MustCompile(`^XF-\d{8}-[0-9A-F]{6}$`)

	rec := postContact(t, h, validPayload, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("valid contact => %d %q", rec.Code, rec.Body.String())
	}
	body := decodeServerJSON(t, rec)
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
		if got := decodeServerJSON(t, rec); got["ok"] != true {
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
	body = decodeServerJSON(t, rec)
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
		body := decodeServerJSON(t, rec)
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
		body := decodeServerJSON(t, rec)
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
	body = decodeServerJSON(t, rec)
	if body["ok"] != false || body["error"] != "提交内容过长，请精简后重试。" {
		t.Fatalf("big contact body = %#v", body)
	}

	// 多字节 UTF-8：6000 个汉字约 18KB 字节，但 JS length 约 6K，应按字节返回 413。
	bigUTF8 := `{"name":"张三","message":"` + strings.Repeat("字", 6000) + `"}`
	rec = postContact(t, h, bigUTF8, "application/json")
	if rec.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("big UTF-8 contact => %d, want 413 (body %q)", rec.Code, rec.Body.String())
	}
	body = decodeServerJSON(t, rec)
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
		if got := decodeServerJSON(t, rec); got["ok"] != false {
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
