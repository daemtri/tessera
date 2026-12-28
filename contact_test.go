package main

import (
	"context"
	"database/sql"
	"encoding/json"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"sync"
	"testing"
	"time"
)

func contactTestRoot(t *testing.T) string {
	t.Helper()
	root := t.TempDir()
	siteDir := filepath.Join(root, "xinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), siteDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	meta, err := loadSiteRuntimeMeta(siteDir)
	if err != nil {
		t.Fatalf("load generated site.toml: %v", err)
	}
	meta.ID = "xinfu"
	meta.Hosts = []string{"xinfu.local"}
	meta.Default = true
	meta.BaseURL = "https://xinfu.local"
	writeSiteTOMLMeta(t, siteDir, meta)
	return root
}

func contactTestRootWithDSN(t *testing.T, dsn string) string {
	t.Helper()
	root := contactTestRoot(t)
	siteDir := filepath.Join(root, "xinfu")
	meta, err := loadSiteRuntimeMeta(siteDir)
	if err != nil {
		t.Fatalf("load generated site.toml: %v", err)
	}
	cfg := meta.Databases["main"]
	if cfg == nil {
		t.Fatalf("generated site.toml missing databases.main: %#v", meta.Databases)
	}
	cfg.DSN = dsn
	writeSiteTOMLMeta(t, siteDir, meta)
	return root
}

func contactTestSite(t *testing.T) (string, string) {
	t.Helper()
	dsn := sqliteTestDSN(t)
	root := contactTestRootWithDSN(t, dsn)
	return root, dsn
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

func openContactTestDB(t *testing.T, dsn string) *sql.DB {
	t.Helper()
	db, err := sql.Open("sqlite", dsn)
	if err != nil {
		t.Fatalf("sql.Open sqlite: %v", err)
	}
	t.Cleanup(func() { _ = db.Close() })
	return db
}

func contactRows(t *testing.T, dsn string) []map[string]any {
	t.Helper()
	db := openContactTestDB(t, dsn)
	rows, err := db.Query(`SELECT reference, name, company, phone, email, interest, message, consent, created_at
		FROM contact_messages ORDER BY rowid`)
	if err != nil {
		if strings.Contains(err.Error(), "no such table") {
			return nil
		}
		t.Fatalf("query contact_messages: %v", err)
	}
	defer rows.Close()
	cols, err := rows.Columns()
	if err != nil {
		t.Fatalf("columns: %v", err)
	}
	var out []map[string]any
	for rows.Next() {
		vals := make([]any, len(cols))
		ptrs := make([]any, len(cols))
		for i := range vals {
			ptrs[i] = &vals[i]
		}
		if err := rows.Scan(ptrs...); err != nil {
			t.Fatalf("scan row: %v", err)
		}
		m := make(map[string]any, len(cols))
		for i, col := range cols {
			m[col] = vals[i]
		}
		out = append(out, m)
	}
	if err := rows.Err(); err != nil {
		t.Fatalf("rows err: %v", err)
	}
	return out
}

func TestContactJSHandler(t *testing.T) {
	root, dsn := contactTestSite(t)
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
	firstID, _ := body["id"].(string)
	if !idRe.MatchString(firstID) {
		t.Fatalf("valid contact id = %q", firstID)
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-store" {
		t.Fatalf("contact cache-control = %q", cc)
	}
	rows := contactRows(t, dsn)
	if len(rows) != 1 {
		t.Fatalf("rows after first submit = %d %#v", len(rows), rows)
	}
	row := rows[0]
	if row["reference"] != firstID || row["name"] != "张三" || row["company"] != "测试公司" ||
		row["phone"] != "13800138000" || row["email"] != "zhang@example.com" ||
		row["interest"] != "软件定制与系统集成" || row["message"] != "我们希望开发一个企业官网和配套管理系统。" {
		t.Fatalf("stored row = %#v", row)
	}
	if consent, ok := row["consent"].(int64); !ok || consent != 1 {
		t.Fatalf("stored consent = %#v (%T)", row["consent"], row["consent"])
	}
	if created, _ := row["created_at"].(string); created == "" || !strings.Contains(created, "T") {
		t.Fatalf("stored created_at = %#v", row["created_at"])
	}
	if len(row) != 9 {
		t.Fatalf("stored row has unexpected columns: %#v", row)
	}

	// 所有 8 个咨询方向均有效；手机/邮箱可只填一项，清洗后入库。
	for _, interest := range []string{
		"软件定制与系统集成", "数据服务与技术咨询", "数字营销与广告传播", "数字文创与内容服务",
		"企业咨询与教育培训", "会展活动与综合策划", "许可项目咨询", "其他合作",
	} {
		payload := `{"name":"  李四  ","company":" 测试 公司 ","phone":" 13800138000 ","interest":"` + interest + `","message":"  我们有一个项目希望进一步沟通合作细节。  ","consent":true,"website":""}`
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
	rows = contactRows(t, dsn)
	if len(rows) != 10 {
		t.Fatalf("rows after valid submissions = %d", len(rows))
	}
	if rows[1]["name"] != "李四" || rows[1]["company"] != "测试 公司" || rows[1]["phone"] != "13800138000" ||
		rows[1]["message"] != "我们有一个项目希望进一步沟通合作细节。" {
		t.Fatalf("sanitized row = %#v", rows[1])
	}
	if rows[9]["phone"] != "" || rows[9]["email"] != "li@example.com" {
		t.Fatalf("email-only row = %#v", rows[9])
	}

	// 蜜罐字段非空（即使其余字段为空）也返回成功编号，但不写库。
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
	if got := len(contactRows(t, dsn)); got != 10 {
		t.Fatalf("honeypot inserted a row: count=%d", got)
	}

	// 422 校验错误不写库。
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

	if got := len(contactRows(t, dsn)); got != 10 {
		t.Fatalf("invalid requests changed row count: %d", got)
	}
	after := snapshotFiles(t, root)
	if strings.Join(before, "\n") != strings.Join(after, "\n") {
		t.Fatalf("contact handler changed site files:\nbefore=%v\nafter=%v", before, after)
	}
	for _, p := range after {
		if strings.Contains(p, "leads.jsonl") || strings.Contains(p, ".db") {
			t.Fatalf("unexpected data file in site root: %s", p)
		}
	}
}

func TestContactDBFailureAndMissingDSN(t *testing.T) {
	validPayload := `{"name":"张三","phone":"13800138000","interest":"软件定制与系统集成","message":"我们希望开发一个企业官网和配套管理系统。","consent":true,"website":""}`

	t.Run("missing-dsn", func(t *testing.T) {
		root := contactTestRoot(t)
		h := newTestServer(t, root).Handler()
		if rec := doRequest(h, http.MethodGet, "xinfu.local", "/", nil); rec.Code != http.StatusOK {
			t.Fatalf("GET / without DSN => %d", rec.Code)
		}
		if rec := doRequest(h, http.MethodGet, "xinfu.local", "/contact", nil); rec.Code != http.StatusOK {
			t.Fatalf("GET /contact without DSN => %d", rec.Code)
		}
		rec := postContact(t, h, validPayload, "application/json")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("POST contact without DSN => %d %q", rec.Code, rec.Body.String())
		}
		body := decodeServerJSON(t, rec)
		if body["ok"] != false || body["error"] != "提交失败，请稍后重试。" {
			t.Fatalf("missing env body = %#v", body)
		}
		for _, p := range snapshotFiles(t, root) {
			if strings.HasSuffix(p, ".db") || strings.Contains(p, "leads.jsonl") {
				t.Fatalf("unexpected data file without env: %s", p)
			}
		}
	})

	t.Run("unwritable-dsn", func(t *testing.T) {
		badDSN := "file:" + filepath.ToSlash(filepath.Join(t.TempDir(), "no-such-dir", "contact.db")) + "?_pragma=busy_timeout(5000)"
		root := contactTestRootWithDSN(t, badDSN)
		h := newTestServer(t, root).Handler()
		if rec := doRequest(h, http.MethodGet, "xinfu.local", "/", nil); rec.Code != http.StatusOK {
			t.Fatalf("GET / with bad DSN => %d", rec.Code)
		}
		rec := postContact(t, h, validPayload, "application/json")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("POST contact with bad DSN => %d %q", rec.Code, rec.Body.String())
		}
		body := decodeServerJSON(t, rec)
		if body["ok"] != false || body["error"] != "提交失败，请稍后重试。" {
			t.Fatalf("bad DSN body = %#v", body)
		}
	})
}

func TestContactCleanup(t *testing.T) {
	dsn := sqliteTestDSN(t)
	root := contactTestRootWithDSN(t, dsn)
	indexPath := filepath.Join(root, "xinfu", "index.js")
	indexJS := `
var contact = require("./lib/contact");
app.get("/api/cleanup", async function () {
  await contact.cleanup();
  return { ok: true };
});
app.post("/api/contact", contact.post);
app.get("/api/count", async function () {
  return { n: await app.db.table("contact_messages").count() };
});`
	if err := os.WriteFile(indexPath, []byte(indexJS), 0o644); err != nil {
		t.Fatal(err)
	}
	h := newTestServer(t, root).Handler()

	// Cleanup before any submission (table missing) must not crash the site.
	if rec := doRequest(h, http.MethodGet, "xinfu.local", "/api/cleanup", nil); rec.Code != http.StatusOK {
		t.Fatalf("cleanup before table exists => %d %q", rec.Code, rec.Body.String())
	}

	validPayload := `{"name":"新记录","phone":"13800138000","interest":"其他合作","message":"这是一条仍然在保留期限内的新记录。","consent":true,"website":""}`
	rec := postContact(t, h, validPayload, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("valid submit => %d %q", rec.Code, rec.Body.String())
	}
	newID := decodeServerJSON(t, rec)["id"].(string)
	db := openContactTestDB(t, dsn)
	if _, err := db.Exec(`INSERT INTO contact_messages (reference, name, company, phone, email, interest, message, consent, created_at)
		VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
		"XF-OLD-000001", "旧记录", "", "13800138000", "", "其他合作", "这是一条超过一年保留期限的旧记录。", 1, "2024-01-01T00:00:00.000Z"); err != nil {
		t.Fatalf("insert old contact row: %v", err)
	}
	if rows := contactRows(t, dsn); len(rows) != 2 {
		t.Fatalf("rows before cleanup = %d", len(rows))
	}
	if rec := doRequest(h, http.MethodGet, "xinfu.local", "/api/cleanup", nil); rec.Code != http.StatusOK {
		t.Fatalf("cleanup => %d %q", rec.Code, rec.Body.String())
	}
	rows := contactRows(t, dsn)
	if len(rows) != 1 || rows[0]["reference"] != newID {
		t.Fatalf("rows after cleanup = %#v", rows)
	}
	if got := decodeServerJSON(t, doRequest(h, http.MethodGet, "xinfu.local", "/api/count", nil)); got["n"] != float64(1) {
		t.Fatalf("count after cleanup = %#v", got)
	}
}

func TestContactSchemaTimeoutRecovers(t *testing.T) {
	dsn := sqliteTestDSN(t)
	root := contactTestRootWithDSN(t, dsn)
	locker := openContactTestDB(t, dsn)
	ctx := context.Background()
	lockConn, err := locker.Conn(ctx)
	if err != nil {
		t.Fatalf("lock connection: %v", err)
	}
	if _, err := lockConn.ExecContext(ctx, "BEGIN IMMEDIATE"); err != nil {
		t.Fatalf("acquire sqlite write lock: %v", err)
	}
	h := newTestServer(t, root, func(c *ServerConfig) {
		c.runtimeTimeout = 120 * time.Millisecond
	}).Handler()
	validPayload := `{"name":"恢复测试","phone":"13800138000","interest":"其他合作","message":"这是一条在数据库锁释放后应当恢复写入的记录。","consent":true,"website":""}`
	rec := postContact(t, h, validPayload, "application/json")
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("first submit under sqlite lock => %d %q", rec.Code, rec.Body.String())
	}
	if _, err := lockConn.ExecContext(ctx, "ROLLBACK"); err != nil {
		t.Fatalf("release sqlite lock: %v", err)
	}
	_ = lockConn.Close()

	// Schema readiness promise from the timed-out request never settles; after the
	// stale window, a new request must recreate it and succeed.
	time.Sleep(2200 * time.Millisecond)
	rec = postContact(t, h, validPayload, "application/json")
	if rec.Code != http.StatusOK {
		t.Fatalf("submit after lock release and stale window => %d %q", rec.Code, rec.Body.String())
	}
	if body := decodeServerJSON(t, rec); body["ok"] != true {
		t.Fatalf("recovery submit body = %#v", body)
	}
	if rows := contactRows(t, dsn); len(rows) != 1 || rows[0]["name"] != "恢复测试" {
		t.Fatalf("rows after recovery = %#v", rows)
	}
}

func TestContactConcurrentSubmits(t *testing.T) {
	root, dsn := contactTestSite(t)
	h := newTestServer(t, root).Handler()
	payload := `{"name":"并发","phone":"13800138000","interest":"其他合作","message":"这是一条并发提交的联系表单测试内容。","consent":true,"website":""}`
	var wg sync.WaitGroup
	ids := make(chan string, 4)
	failures := make(chan string, 4)
	for i := 0; i < 4; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			req := httptest.NewRequest(http.MethodPost, "/api/contact", strings.NewReader(payload))
			req.Host = "xinfu.local"
			req.Header.Set("Content-Type", "application/json")
			rec := httptest.NewRecorder()
			h.ServeHTTP(rec, req)
			if rec.Code != http.StatusOK {
				failures <- rec.Body.String()
				return
			}
			var body map[string]any
			if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil || body["ok"] != true {
				failures <- rec.Body.String()
				return
			}
			id, _ := body["id"].(string)
			ids <- id
		}()
	}
	wg.Wait()
	close(ids)
	close(failures)
	for msg := range failures {
		t.Fatalf("concurrent submit failed: %s", msg)
	}
	seen := map[string]bool{}
	for id := range ids {
		if seen[id] {
			t.Fatalf("duplicate reference id %q", id)
		}
		seen[id] = true
	}
	if len(seen) != 4 {
		t.Fatalf("unique ids = %d, want 4", len(seen))
	}
	if rows := contactRows(t, dsn); len(rows) != 4 {
		t.Fatalf("rows after concurrent submits = %d", len(rows))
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
