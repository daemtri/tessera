package main

import (
	"encoding/json"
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

func sqliteTestDSN(t *testing.T) string {
	t.Helper()
	p := filepath.ToSlash(filepath.Join(t.TempDir(), "test.db"))
	return "file:" + p + "?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
}

func sqliteDBConfig(dsn string) *SiteDatabaseConfig {
	return &SiteDatabaseConfig{
		Driver:          "sqlite",
		DSN:             dsn,
		MaxOpenConns:    10,
		MaxIdleConns:    5,
		ConnMaxLifetime: "30m",
		ConnMaxIdleTime: "5m",
	}
}

func TestDBDirectDSNFromSiteTOML(t *testing.T) {
	dsn := sqliteTestDSN(t)
	siteTOML := "[site]\nid = \"testsite\"\nbase_url = \"https://test.example.com\"\n\n[[site.domains]]\nhost = \"test.example.com\"\n\n[databases.main]\ndriver = \"sqlite\"\ndsn = " + strconv.Quote(dsn) + "\ndefault = true\n"
	dir := writeRuntimeSite(t, map[string]string{
		"site.toml": siteTOML,
		"index.js": `
app.get("/api/direct", async function () {
  await app.db.exec("CREATE TABLE IF NOT EXISTS direct_items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db.table("direct_items").create({ id: 1, name: "from-toml" });
  return { name: (await app.db.table("direct_items").where({ id: 1 }).first()).name };
});`,
	})
	rt := loadTestRuntime(t, dir)
	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/direct", "", ""))
	if got["name"] != "from-toml" {
		t.Fatalf("direct dsn db result = %#v", got)
	}
}

func TestDBChainQueriesAndWrites(t *testing.T) {
	dsn := sqliteTestDSN(t)
	script := `
var schemaReady = null;
function ensureSchema() {
  if (!schemaReady) {
    schemaReady = app.db.exec(
      "CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, name TEXT, qty INTEGER, active INTEGER, created_at TEXT)"
    ).catch(function (err) {
      schemaReady = null;
      throw err;
    });
  }
  return schemaReady;
}
app.get("/api/init", async function () {
  await ensureSchema();
  return { ok: true };
});
app.get("/api/seed", async function () {
  await ensureSchema();
  var res = await app.db.table("items").create([
    { id: 1, name: "alpha", qty: 2, active: 1, created_at: "2026-01-01T00:00:00Z" },
    { id: 2, name: "beta", qty: 5, active: 1, created_at: "2026-01-02T00:00:00Z" },
    { id: 3, name: "gamma", qty: 3, active: 0, created_at: "2026-01-03T00:00:00Z" }
  ]);
  return res;
});
app.get("/api/create-one", async function () {
  return await app.db.table("items").create({ id: 4, name: "delta", qty: 1, active: 1, created_at: "2026-01-04T00:00:00Z" });
});
app.get("/api/find", async function () {
  var rows = await app.db.table("items")
    .where("qty >= ?", 2)
    .select("id", "name", "qty")
    .order("id asc")
    .limit(2)
    .offset(0)
    .find();
  return { rows: rows };
});
app.get("/api/map-where", async function () {
  return await app.db.table("items").where({ name: "beta" }).find();
});
app.get("/api/first", async function () {
  var missing = await app.db.table("items").where({ name: "missing" }).first();
  var found = await app.db.table("items").where({ name: "alpha" }).first();
  return { missing: missing, found: found };
});
app.get("/api/count", async function () {
  var all = await app.db.table("items").count();
  var active = await app.db.table("items").where({ active: 1 }).count();
  return { all: all, active: active };
});
app.get("/api/pluck", async function () {
  return await app.db.table("items").order("id asc").pluck("name");
});
app.get("/api/update", async function () {
  return await app.db.table("items").where({ id: 2 }).update({ qty: 9, name: "beta2" });
});
app.get("/api/delete", async function () {
  return await app.db.table("items").where("id = ?", 3).delete();
});
app.get("/api/raw", async function () {
  return await app.db.raw("SELECT id, name FROM items WHERE id = ?", 1);
});
app.get("/api/exec", async function () {
  return await app.db.exec("UPDATE items SET active = ? WHERE id = ?", 0, 1);
});
app.get("/api/all", async function () {
  return await app.db.table("items").order("id asc").find();
});`
	dir := writeRuntimeSite(t, map[string]string{"index.js": script})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig(dsn) })

	mustOK := func(target string) map[string]any {
		t.Helper()
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
		return decodeRuntimeJSON(t, rec)
	}

	if got := mustOK("/api/init"); got["ok"] != true {
		t.Fatalf("/api/init = %#v", got)
	}
	if got := mustOK("/api/seed"); got["rowsAffected"] != float64(3) {
		t.Fatalf("/api/seed = %#v", got)
	}
	if got := mustOK("/api/create-one"); got["rowsAffected"] != float64(1) {
		t.Fatalf("/api/create-one = %#v", got)
	}
	got := mustOK("/api/find")
	rows, ok := got["rows"].([]any)
	if !ok || len(rows) != 2 {
		t.Fatalf("/api/find rows = %#v", got)
	}
	first := rows[0].(map[string]any)
	if first["id"] != float64(1) || first["name"] != "alpha" || first["qty"] != float64(2) {
		t.Fatalf("/api/find first = %#v", first)
	}
	if _, hasCreated := first["created_at"]; hasCreated {
		t.Fatalf("select should omit created_at: %#v", first)
	}
	rec := runtimeRequest(rt, http.MethodGet, "/api/map-where", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/map-where => %d %q", rec.Code, rec.Body.String())
	}
	mapRows := decodeRuntimeJSONArray(t, rec)
	if len(mapRows) != 1 || mapRows[0].(map[string]any)["name"] != "beta" {
		t.Fatalf("/api/map-where = %#v", mapRows)
	}
	got = mustOK("/api/first")
	if got["missing"] != nil {
		t.Fatalf("first missing = %#v", got["missing"])
	}
	if found, _ := got["found"].(map[string]any); found == nil || found["name"] != "alpha" {
		t.Fatalf("first found = %#v", got["found"])
	}
	got = mustOK("/api/count")
	if got["all"] != float64(4) || got["active"] != float64(3) {
		t.Fatalf("count = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodGet, "/api/pluck", "", "")
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `["alpha","beta","gamma","delta"]`) {
		t.Fatalf("/api/pluck = %d %q", rec.Code, rec.Body.String())
	}
	if got := mustOK("/api/update"); got["rowsAffected"] != float64(1) {
		t.Fatalf("update = %#v", got)
	}
	if got := mustOK("/api/delete"); got["rowsAffected"] != float64(1) {
		t.Fatalf("delete = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodGet, "/api/raw", "", "")
	rawRows := decodeRuntimeJSONArray(t, rec)
	if len(rawRows) != 1 || rawRows[0].(map[string]any)["name"] != "alpha" {
		t.Fatalf("raw = %#v", rawRows)
	}
	if got := mustOK("/api/exec"); got["rowsAffected"] != float64(1) {
		t.Fatalf("exec = %#v", got)
	}
	rec = runtimeRequest(rt, http.MethodGet, "/api/all", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/all => %d %q", rec.Code, rec.Body.String())
	}
	all := decodeRuntimeJSONArray(t, rec)
	if len(all) != 3 {
		t.Fatalf("all after delete = %#v", all)
	}
	if all[0].(map[string]any)["name"] != "alpha" || all[1].(map[string]any)["qty"] != float64(9) || all[2].(map[string]any)["name"] != "delta" {
		t.Fatalf("all rows = %#v", all)
	}

	// A fresh runtime with the same DSN reads persisted data.
	dir2 := writeRuntimeSite(t, map[string]string{"index.js": `app.get("/api/count", async function () { return { n: await app.db.table("items").count() }; });`})
	rt2 := loadTestRuntime(t, dir2, func(c *runtimeConfig) { c.Database = sqliteDBConfig(dsn) })
	if got := decodeRuntimeJSON(t, runtimeRequest(rt2, http.MethodGet, "/api/count", "", "")); got["n"] != float64(3) {
		t.Fatalf("persisted count = %#v", got)
	}
}

func decodeRuntimeJSONArray(t *testing.T, rec *httptest.ResponseRecorder) []any {
	t.Helper()
	var out []any
	if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil {
		t.Fatalf("response is not JSON array: %v body=%q", err, rec.Body.String())
	}
	return out
}

func TestDBWhereParameterizationAndSafety(t *testing.T) {
	dsn := sqliteTestDSN(t)
	script := `
var schemaReady = null;
function ensureSchema() {
  if (!schemaReady) {
    schemaReady = app.db.exec("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, name TEXT)").then(function () {
      return app.db.table("items").create({ id: 1, name: "safe" });
    });
  }
  return schemaReady;
}
async function caught(fn) {
  try { await fn(); return { caught: false }; } catch (e) { return { caught: true, msg: String(e && e.message || e) }; }
}
app.get("/api/init", async function () { await ensureSchema(); return { ok: true }; });
app.get("/api/inject-where", async function () {
  await ensureSchema();
  return { rows: await app.db.table("items").where("name = ?", "' OR 1=1 --").find() };
});
app.get("/api/inject-map", async function () {
  await ensureSchema();
  return { rows: await app.db.table("items").where({ name: "' OR 1=1 --" }).find() };
});
app.get("/api/bad-table", async function () {
  return await caught(function () { return app.db.table("items; DROP TABLE items").find(); });
});
app.get("/api/bad-pluck", async function () {
  return await caught(function () { return app.db.table("items").pluck("bad col"); });
});
app.get("/api/update-nowhere", async function () {
  await ensureSchema();
  return await caught(function () { return app.db.table("items").update({ name: "hacked" }); });
});
app.get("/api/delete-nowhere", async function () {
  await ensureSchema();
  return await caught(function () { return app.db.table("items").delete(); });
});
app.get("/api/create-empty", async function () {
  var a = await caught(function () { return app.db.table("items").create({}); });
  var b = await caught(function () { return app.db.table("items").create([]); });
  return { a: a, b: b };
});
app.get("/api/empty-where", async function () {
  await ensureSchema();
  return { rows: await app.db.table("items").where({}).find() };
});
app.get("/api/all", async function () {
  return await app.db.table("items").order("id asc").find();
});`
	dir := writeRuntimeSite(t, map[string]string{"index.js": script})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig(dsn) })
	mustOK := func(target string) map[string]any {
		t.Helper()
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
		return decodeRuntimeJSON(t, rec)
	}
	mustOK("/api/init")
	if rows := mustOK("/api/inject-where")["rows"].([]any); len(rows) != 0 {
		t.Fatalf("inject where rows = %#v", rows)
	}
	if rows := mustOK("/api/inject-map")["rows"].([]any); len(rows) != 0 {
		t.Fatalf("inject map rows = %#v", rows)
	}
	for _, target := range []string{"/api/bad-table", "/api/bad-pluck", "/api/update-nowhere", "/api/delete-nowhere"} {
		got := mustOK(target)
		if got["caught"] != true {
			t.Fatalf("%s should reject: %#v", target, got)
		}
		if msg, _ := got["msg"].(string); msg == "" {
			t.Fatalf("%s missing error message: %#v", target, got)
		}
	}
	got := mustOK("/api/create-empty")
	if got["a"].(map[string]any)["caught"] != true || got["b"].(map[string]any)["caught"] != true {
		t.Fatalf("empty create should reject: %#v", got)
	}
	if rows := mustOK("/api/empty-where")["rows"].([]any); len(rows) != 1 {
		t.Fatalf("empty where should be ignored: %#v", rows)
	}
	rec := runtimeRequest(rt, http.MethodGet, "/api/all", "", "")
	all := decodeRuntimeJSONArray(t, rec)
	if len(all) != 1 || all[0].(map[string]any)["name"] != "safe" {
		t.Fatalf("table changed after safety tests: %#v", all)
	}
}

func TestDBMissingConfigAndUnavailable(t *testing.T) {
	t.Run("missing-dsn", func(t *testing.T) {
		dsn := sqliteTestDSN(t)
		dir := writeRuntimeSite(t, map[string]string{
			"index.js": `
app.get("/api/plain", function () { return { ok: true }; });
app.get("/api/db", async function () {
  try {
    await app.db.raw("SELECT 1");
    return { ok: true };
  } catch (e) {
    return { ok: false, msg: String(e && e.message || e) };
  }
});
app.get("/api/unhandled", async function () { await app.db.raw("SELECT 1"); });`,
		})
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig("") })
		if rec := runtimeRequest(rt, http.MethodGet, "/api/plain", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("plain route with missing dsn => %d", rec.Code)
		}
		got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/db", "", ""))
		if got["ok"] != false || !strings.Contains(got["msg"].(string), "DSN 未配置") {
			t.Fatalf("missing dsn caught = %#v", got)
		}
		if rec := runtimeRequest(rt, http.MethodGet, "/api/unhandled", "", ""); rec.Code != http.StatusInternalServerError {
			t.Fatalf("unhandled db error => %d %q", rec.Code, rec.Body.String())
		}
		if _, err := os.Stat(strings.TrimPrefix(strings.Split(dsn, "?")[0], "file:")); !os.IsNotExist(err) {
			t.Fatalf("db file created without dsn, err=%v", err)
		}
	})

	t.Run("unwritable-dsn", func(t *testing.T) {
		bad := "file:" + filepath.ToSlash(filepath.Join(t.TempDir(), "no-such-dir", "test.db")) + "?_pragma=busy_timeout(5000)"
		dir := writeRuntimeSite(t, map[string]string{
			"index.js": `
app.get("/api/plain", function () { return { ok: true }; });
app.get("/api/db", async function () {
  try {
    await app.db.exec("CREATE TABLE t (id INTEGER)");
    return { ok: true };
  } catch (e) {
    return { ok: false, msg: String(e && e.message || e) };
  }
});`,
		})
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig(bad) })
		if rec := runtimeRequest(rt, http.MethodGet, "/api/plain", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("plain route with bad dsn => %d", rec.Code)
		}
		got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/db", "", ""))
		if got["ok"] != false || got["msg"].(string) == "" {
			t.Fatalf("bad dsn caught = %#v", got)
		}
	})
}

func TestDBDisabledAndLoadPhaseRestriction(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.get("/api/has", function () { return { type: typeof app.db }; });`,
	})
	rt := loadTestRuntime(t, dir)
	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/has", "", ""))
	if got["type"] != "undefined" {
		t.Fatalf("app.db without config = %#v", got)
	}

	dsn := sqliteTestDSN(t)
	loadDir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.db.exec("CREATE TABLE forbidden (id INTEGER)");`,
	})
	loadCfg := runtimeConfig{
		SiteID:   "testsite",
		SiteDir:  loadDir,
		Logger:   slog.Default(),
		Database: sqliteDBConfig(dsn),
	}
	badRT := newSiteRuntime(loadCfg)
	t.Cleanup(badRT.Stop)
	if err := badRT.Load(); err == nil {
		t.Fatal("database operation during index.js load should fail")
	}
}

func TestDBWatcherRefreshesDatabaseConfig(t *testing.T) {
	dsn := sqliteTestDSN(t)
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.get("/api/has", function () { return { has: typeof app.db !== "undefined" }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.WatchInterval = 20 * time.Millisecond })
	rt.StartWatcher()
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/has", "", "")); got["has"] != false {
		t.Fatalf("initial has = %#v", got)
	}
	meta := SiteRuntimeMeta{
		ID:       "testsite",
		Hosts:    []string{"test.example.com"},
		Database: sqliteDBConfig(dsn),
	}
	writeRuntimeFileChanged(t, dir, "site.toml", siteMetaTOML(meta), 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/has", "", "")
		return rec.Code == http.StatusOK && decodeRuntimeJSON(t, rec)["has"] == true
	})
}

func TestDBTransactions(t *testing.T) {
	dsn := sqliteTestDSN(t)
	script := `
var schemaReady = null;
function ensureSchema() {
  if (!schemaReady) {
    schemaReady = app.db.exec("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, name TEXT)");
  }
  return schemaReady;
}
async function caught(fn) {
  try { await fn(); return { caught: false }; } catch (e) { return { caught: true, msg: String(e && e.message || e) }; }
}
app.get("/api/init", async function () { await ensureSchema(); return { ok: true }; });
app.get("/api/tx-commit", async function () {
  await ensureSchema();
  return await app.db.transaction(async function (tx) {
    await tx.table("items").create({ id: 1, name: "one" });
    await tx.table("items").where({ id: 1 }).update({ name: "one-updated" });
    return { done: true };
  });
});
app.get("/api/tx-sync", async function () {
  await ensureSchema();
  return await app.db.transaction(function (tx) {
    return { sync: typeof tx.transaction };
  });
});
app.get("/api/tx-throw", async function () {
  await ensureSchema();
  return await caught(async function () {
    await app.db.transaction(async function (tx) {
      await tx.table("items").create({ id: 2, name: "two" });
      throw new Error("rollback-me");
    });
  });
});
app.get("/api/tx-dberror", async function () {
  await ensureSchema();
  return await caught(async function () {
    await app.db.transaction(async function (tx) {
      await tx.table("items").create({ id: 3, name: "three" });
      await tx.table("items").create({ id: 1, name: "dup" });
      return { ok: true };
    });
  });
});
app.get("/api/tx-nested", async function () {
  await ensureSchema();
  return await caught(async function () {
    await app.db.transaction(async function (tx) {
      await tx.table("items").create({ id: 4, name: "four" });
      var txMethod = typeof tx.transaction;
      var inner = await caught(function () {
        return app.db.transaction(async function (tx2) { return { ok: true }; });
      });
      throw new Error("nested:" + txMethod + ":" + inner.caught + ":" + inner.msg);
    });
  });
});
app.get("/api/tx-bad-reason", async function () {
  await ensureSchema();
  return await caught(async function () {
    await app.db.transaction(async function (tx) {
      await tx.table("items").create({ id: 5, name: "five" });
      throw { toString: function () { throw new Error("tx-stringify"); } };
    });
  });
});
app.get("/api/all", async function () {
  return await app.db.table("items").order("id asc").find();
});`
	dir := writeRuntimeSite(t, map[string]string{"index.js": script})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig(dsn) })
	mustOK := func(target string) map[string]any {
		t.Helper()
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
		return decodeRuntimeJSON(t, rec)
	}
	mustOK("/api/init")

	got := mustOK("/api/tx-commit")
	if got["done"] != true {
		t.Fatalf("tx-commit = %#v", got)
	}
	got = mustOK("/api/tx-sync")
	if got["sync"] != "undefined" {
		t.Fatalf("tx-sync = %#v", got)
	}
	got = mustOK("/api/tx-throw")
	if got["caught"] != true || !strings.Contains(got["msg"].(string), "rollback-me") {
		t.Fatalf("tx-throw = %#v", got)
	}
	got = mustOK("/api/tx-dberror")
	if got["caught"] != true {
		t.Fatalf("tx-dberror = %#v", got)
	}
	got = mustOK("/api/tx-nested")
	if got["caught"] != true || !strings.Contains(got["msg"].(string), "nested:undefined:true:") || !strings.Contains(got["msg"].(string), "嵌套") {
		t.Fatalf("tx-nested = %#v", got)
	}
	got = mustOK("/api/tx-bad-reason")
	if got["caught"] != true {
		t.Fatalf("tx-bad-reason = %#v", got)
	}

	rec := runtimeRequest(rt, http.MethodGet, "/api/all", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/all => %d %q", rec.Code, rec.Body.String())
	}
	rows := decodeRuntimeJSONArray(t, rec)
	if len(rows) != 1 || rows[0].(map[string]any)["id"] != float64(1) || rows[0].(map[string]any)["name"] != "one-updated" {
		t.Fatalf("rows after transactions = %#v", rows)
	}
}

func TestDBConcurrentRequests(t *testing.T) {
	dsn := sqliteTestDSN(t)
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var schemaReady = null;
function ensureSchema() {
  if (!schemaReady) {
    schemaReady = app.db.exec("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, name TEXT)");
  }
  return schemaReady;
}
app.get("/api/init", async function () { await ensureSchema(); return { ok: true }; });
app.get("/api/add", async function (ctx) {
  await ensureSchema();
  await app.db.table("items").create({ id: parseInt(ctx.query.id, 10), name: "n" + ctx.query.id });
  return { id: ctx.query.id };
});
app.get("/api/count", async function () { return { n: await app.db.table("items").count() }; });
app.get("/api/plain", function () { return { ok: true }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig(dsn) })
	if rec := runtimeRequest(rt, http.MethodGet, "/api/init", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/init => %d %q", rec.Code, rec.Body.String())
	}
	var wg sync.WaitGroup
	errs := make(chan string, 6)
	for i := 1; i <= 6; i++ {
		id := i
		wg.Add(1)
		go func() {
			defer wg.Done()
			rec := runtimeRequest(rt, http.MethodGet, "/api/add?id="+string(rune('0'+id)), "", "")
			if rec.Code != http.StatusOK {
				errs <- rec.Body.String()
				return
			}
			var got map[string]any
			if err := json.Unmarshal(rec.Body.Bytes(), &got); err != nil || got["id"] != string(rune('0'+id)) {
				errs <- rec.Body.String()
			}
		}()
	}
	wg.Wait()
	close(errs)
	for msg := range errs {
		t.Fatalf("concurrent /api/add failed: %s", msg)
	}
	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/count", "", ""))
	if got["n"] != float64(6) {
		t.Fatalf("count after concurrent adds = %#v", got)
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/plain", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/plain => %d", rec.Code)
	}
}

func TestDBTimeoutAndStopCancelInFlight(t *testing.T) {
	dsn := sqliteTestDSN(t)
	prep := openContactTestDB(t, dsn)
	if _, err := prep.Exec("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)"); err != nil {
		t.Fatalf("create items table: %v", err)
	}
	script := `
app.get("/api/tx-hang", async function () {
  return await app.db.transaction(async function (tx) {
    await tx.table("items").create({ id: 500, name: "pending" });
    console.log("tx-created");
    await new Promise(function () {});
  });
});
app.get("/api/ok", function () { return { ok: true }; });
app.get("/api/count", async function () { return { n: await app.db.table("items").count() }; });`
	dir := writeRuntimeSite(t, map[string]string{"index.js": script})
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.Database = sqliteDBConfig(dsn)
		c.Timeout = 500 * time.Millisecond
		c.Logger = logger
	})
	rec := runtimeRequest(rt, http.MethodGet, "/api/tx-hang", "", "")
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("/api/tx-hang timeout => %d %q", rec.Code, rec.Body.String())
	}
	waitFor(t, time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/count", "", "")
		return rec.Code == http.StatusOK && decodeRuntimeJSON(t, rec)["n"] == float64(0)
	})
	if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/ok after timeout => %d", rec.Code)
	}

	// Stop during an in-flight transaction cancels and closes the pool promptly.
	var stopLog syncBuffer
	stopLogger := slog.New(slog.NewTextHandler(&stopLog, &slog.HandlerOptions{Level: slog.LevelInfo}))
	rt2 := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.Database = sqliteDBConfig(dsn)
		c.Timeout = 2 * time.Second
		c.Logger = stopLogger
	})
	inst := rt2.active
	done := make(chan int, 1)
	go func() {
		done <- runtimeRequest(rt2, http.MethodGet, "/api/tx-hang", "", "").Code
	}()
	waitFor(t, time.Second, func() bool { return strings.Contains(stopLog.String(), "tx-created") })
	start := time.Now()
	rt2.Stop()
	if elapsed := time.Since(start); elapsed > 800*time.Millisecond {
		t.Fatalf("Stop with in-flight transaction took %v", elapsed)
	}
	select {
	case code := <-done:
		if code != http.StatusInternalServerError && code != http.StatusGatewayTimeout {
			t.Fatalf("cancelled transaction => %d", code)
		}
	case <-time.After(time.Second):
		t.Fatal("cancelled transaction request did not finish")
	}
	if inst.db == nil {
		t.Fatal("missing runtime db")
	}
	if !inst.db.closed.Load() {
		t.Fatal("runtime db was not closed on Stop")
	}
	for name, conn := range inst.db.conns {
		if !conn.closed.Load() {
			t.Fatalf("connection %s was not closed on Stop", name)
		}
	}
}

func TestDBStaleContinuationRejected(t *testing.T) {
	dsn := sqliteTestDSN(t)
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var release = null;
var after = "none";
app.get("/api/hang", async function () {
  await new Promise(function (resolve) { release = resolve; });
  try {
    await app.db.raw("SELECT 1");
    after = "started";
  } catch (e) {
    after = "caught:" + String(e && e.message || e);
  }
  return { ok: true };
});
app.get("/api/has-release", function () { return { has: typeof release === "function" }; });
app.get("/api/release", function () { if (release) release(); return { ok: true }; });
app.get("/api/after", function () { return { after: after }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.Database = sqliteDBConfig(dsn)
		c.Timeout = 80 * time.Millisecond
	})
	hangDone := make(chan int, 1)
	go func() {
		hangDone <- runtimeRequest(rt, http.MethodGet, "/api/hang", "", "").Code
	}()
	waitFor(t, time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/has-release", "", "")
		return rec.Code == http.StatusOK && decodeRuntimeJSON(t, rec)["has"] == true
	})
	select {
	case code := <-hangDone:
		if code != http.StatusGatewayTimeout {
			t.Fatalf("/api/hang timeout => %d, want 504", code)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("/api/hang did not time out")
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/release", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/release => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/after", "", ""))
	after, _ := got["after"].(string)
	if !strings.HasPrefix(after, "caught:") || !strings.Contains(after, "操作已结束") {
		t.Fatalf("stale continuation DB call should reject immediately: %#v", got)
	}
}

func TestDBLateQueryAfterTimeout(t *testing.T) {
	dsn := sqliteTestDSN(t)
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var continued = false;
app.get("/api/slow", async function () {
  await app.db.raw("WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 2000000) SELECT sum(x) AS total FROM cnt");
  continued = true;
  console.log("slow-continued");
  return { ok: true };
});
app.get("/api/state", function () { return { continued: continued }; });
app.get("/api/ok", function () { return { ok: true }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.Database = sqliteDBConfig(dsn)
		c.Timeout = 80 * time.Millisecond
		c.Logger = logger
	})
	start := time.Now()
	rec := runtimeRequest(rt, http.MethodGet, "/api/slow", "", "")
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("/api/slow => %d %q", rec.Code, rec.Body.String())
	}
	if elapsed := time.Since(start); elapsed > 600*time.Millisecond {
		t.Fatalf("/api/slow timeout took %v", elapsed)
	}
	time.Sleep(600 * time.Millisecond)
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/state", "", "")); got["continued"] != false {
		t.Fatalf("late DB continuation ran after timeout: %#v", got)
	}
	if strings.Contains(logBuf.String(), "slow-continued") {
		t.Fatalf("late DB continuation logged after timeout:\n%s", logBuf.String())
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/ok after late query => %d", rec.Code)
	}
}

func TestDBPoolCloseOnReload(t *testing.T) {
	dsn := sqliteTestDSN(t)
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.get("/api/v", function () { return { v: 1 }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.Database = sqliteDBConfig(dsn)
		c.WatchInterval = 20 * time.Millisecond
	})
	oldInst := rt.active
	oldDB := oldInst.db
	rt.StartWatcher()
	writeRuntimeFileChanged(t, dir, "index.js", `
app.get("/api/v", async function () {
  await app.db.exec("CREATE TABLE IF NOT EXISTS items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db.table("items").create({ id: 1, name: "reloaded" });
  return { v: 2, n: await app.db.table("items").count() };
});`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/v", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		got := decodeRuntimeJSON(t, rec)
		return got["v"] == float64(2) && got["n"] == float64(1)
	})
	newInst := rt.active
	if newInst == oldInst {
		t.Fatal("reload did not replace runtime instance")
	}
	if newInst.db == oldDB {
		t.Fatal("reload should create a new runtime database handle")
	}
	if !oldDB.closed.Load() {
		t.Fatal("old runtime database manager was not closed after reload")
	}
}

func TestDBDriversSelection(t *testing.T) {
	for _, tc := range []struct {
		driver string
		dsn    string
		name   string
	}{
		{"mysql", "user:pass@tcp(127.0.0.1:3306)/db", "mysql"},
		{"postgres", "host=127.0.0.1 port=5432 user=test password=test dbname=test sslmode=disable", "postgres"},
		{"sqlite", "file:" + filepath.ToSlash(filepath.Join(t.TempDir(), "sel.db")), "sqlite"},
	} {
		t.Run(tc.driver, func(t *testing.T) {
			dial, err := newDBDialector(tc.driver, tc.dsn)
			if err != nil {
				t.Fatalf("newDBDialector(%s): %v", tc.driver, err)
			}
			if dial.Name() != tc.name {
				t.Fatalf("dialector name = %q, want %q", dial.Name(), tc.name)
			}
			rd := newRuntimeDatabases(map[string]*SiteDatabaseConfig{
				"default": {
					Driver:          tc.driver,
					DSN:             tc.dsn,
					Default:         true,
					MaxOpenConns:    2,
					MaxIdleConns:    1,
					ConnMaxLifetime: "1m",
					ConnMaxIdleTime: "30s",
				},
			}, "testsite", slog.Default())
			conn, ok := rd.connection("default")
			if !ok {
				t.Fatal("missing default connection")
			}
			db, err := conn.openPool(conn.writePool)
			if err != nil {
				t.Fatalf("open(%s) should not require a live server: %v", tc.driver, err)
			}
			if db == nil {
				t.Fatal("open returned nil db")
			}
			rd.close()
		})
	}
	if _, err := newDBDialector("oracle", "x"); err == nil {
		t.Fatal("unknown driver should error")
	}
}
