package main

import (
	"encoding/json"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func sqliteTestDSN(t *testing.T) string {
	t.Helper()
	p := filepath.ToSlash(filepath.Join(t.TempDir(), "test.db"))
	return "file:" + p + "?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
}

func sqliteDBConfig(env string) *SiteDatabaseConfig {
	return &SiteDatabaseConfig{
		Driver:          "sqlite",
		DSNEnv:          env,
		MaxOpenConns:    10,
		MaxIdleConns:    5,
		ConnMaxLifetime: "30m",
		ConnMaxIdleTime: "5m",
	}
}

func TestDBChainQueriesAndWrites(t *testing.T) {
	dsn := sqliteTestDSN(t)
	t.Setenv("XINFU_DB_DSN", dsn)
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
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig("XINFU_DB_DSN") })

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
	rt2 := loadTestRuntime(t, dir2, func(c *runtimeConfig) { c.Database = sqliteDBConfig("XINFU_DB_DSN") })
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
	t.Setenv("XINFU_DB_DSN", dsn)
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
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig("XINFU_DB_DSN") })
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

func TestDBMissingEnvAndUnavailable(t *testing.T) {
	t.Run("missing-env", func(t *testing.T) {
		dsn := sqliteTestDSN(t)
		t.Setenv("XINFU_DB_DSN", "")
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
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig("XINFU_DB_DSN") })
		if rec := runtimeRequest(rt, http.MethodGet, "/api/plain", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("plain route with missing env => %d", rec.Code)
		}
		got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/db", "", ""))
		if got["ok"] != false || !strings.Contains(got["msg"].(string), "XINFU_DB_DSN") {
			t.Fatalf("missing env caught = %#v", got)
		}
		if rec := runtimeRequest(rt, http.MethodGet, "/api/unhandled", "", ""); rec.Code != http.StatusInternalServerError {
			t.Fatalf("unhandled db error => %d %q", rec.Code, rec.Body.String())
		}
		if _, err := os.Stat(strings.TrimPrefix(strings.Split(dsn, "?")[0], "file:")); !os.IsNotExist(err) {
			t.Fatalf("db file created without env, err=%v", err)
		}
	})

	t.Run("unwritable-dsn", func(t *testing.T) {
		bad := "file:" + filepath.ToSlash(filepath.Join(t.TempDir(), "no-such-dir", "test.db")) + "?_pragma=busy_timeout(5000)"
		t.Setenv("XINFU_DB_DSN", bad)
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
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Database = sqliteDBConfig("XINFU_DB_DSN") })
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
	t.Setenv("XINFU_DB_DSN", dsn)
	loadDir := writeRuntimeSite(t, map[string]string{
		"index.js": `app.db.exec("CREATE TABLE forbidden (id INTEGER)");`,
	})
	loadCfg := runtimeConfig{
		SiteID:   "testsite",
		SiteDir:  loadDir,
		Logger:   slog.Default(),
		Database: sqliteDBConfig("XINFU_DB_DSN"),
	}
	badRT := newSiteRuntime(loadCfg)
	t.Cleanup(badRT.Stop)
	if err := badRT.Load(); err == nil {
		t.Fatal("database operation during index.js load should fail")
	}
}

func TestDBWatcherRefreshesDatabaseConfig(t *testing.T) {
	dsn := sqliteTestDSN(t)
	t.Setenv("XINFU_DB_DSN", dsn)
	dir := writeRuntimeSite(t, map[string]string{
		"site.json": `{"id":"testsite","hosts":["test.example.com"]}`,
		"index.js":  `app.get("/api/has", function () { return { has: typeof app.db !== "undefined" }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.WatchInterval = 20 * time.Millisecond })
	rt.StartWatcher()
	if got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/has", "", "")); got["has"] != false {
		t.Fatalf("initial has = %#v", got)
	}
	meta := SiteRuntimeMeta{
		ID:       "testsite",
		Hosts:    []string{"test.example.com"},
		Database: sqliteDBConfig("XINFU_DB_DSN"),
	}
	raw, err := json.MarshalIndent(meta, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	writeRuntimeFileChanged(t, dir, "site.json", string(raw), 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/has", "", "")
		return rec.Code == http.StatusOK && decodeRuntimeJSON(t, rec)["has"] == true
	})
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
			t.Setenv("TEST_DB_DSN_"+strings.ToUpper(tc.driver), tc.dsn)
			rd := newRuntimeDB(&SiteDatabaseConfig{
				Driver:          tc.driver,
				DSNEnv:          "TEST_DB_DSN_" + strings.ToUpper(tc.driver),
				MaxOpenConns:    2,
				MaxIdleConns:    1,
				ConnMaxLifetime: "1m",
				ConnMaxIdleTime: "30s",
			}, "testsite", slog.Default())
			db, err := rd.open()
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
