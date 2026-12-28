package main

import (
	"database/sql"
	"encoding/json"
	"log/slog"
	"net/http"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func sqliteFileDSN(dir, name string) string {
	return "file:" + filepath.ToSlash(filepath.Join(dir, name)) + "?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
}

func execSQLiteStatements(t *testing.T, dsn string, stmts ...string) {
	t.Helper()
	db, err := sql.Open("sqlite", dsn)
	if err != nil {
		t.Fatalf("open seed db: %v", err)
	}
	defer db.Close()
	for _, stmt := range stmts {
		if _, err := db.Exec(stmt); err != nil {
			t.Fatalf("seed exec %q: %v", stmt, err)
		}
	}
}

func testDBConfig(env string, readEnvs []string, def bool) *SiteDatabaseConfig {
	cfg := *sqliteDBConfig(env)
	cfg.ReadDSNEnvs = readEnvs
	cfg.Default = def
	return &cfg
}

func TestDBMultipleNamedConnections(t *testing.T) {
	dir := t.TempDir()
	mainDSN := sqliteFileDSN(dir, "main.db")
	analyticsDSN := sqliteFileDSN(dir, "analytics.db")
	t.Setenv("MAIN_DSN", mainDSN)
	t.Setenv("ANALYTICS_DSN", analyticsDSN)
	dirSite := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/init", async function () {
  await app.db.exec("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db("analytics").exec("CREATE TABLE events (id INTEGER PRIMARY KEY, label TEXT)");
  return { ok: true };
});
app.get("/api/write", async function () {
  await app.db.table("items").create({ id: 1, name: "main-row" });
  var a = app.db.analytics;
  await a.table("events").create({ id: 1, label: "event-row" });
  return {
    sameCallProp: a === app.db("analytics"),
    typeofAppDB: typeof app.db,
    defaultHasTable: typeof app.db.table === "function",
    mainViaCall: app.db.main === app.db("main")
  };
});
app.get("/api/counts", async function () {
  return {
    main: await app.db.table("items").count(),
    analytics: await app.db("analytics").table("events").count(),
    analyticsProp: await app.db.analytics.table("events").count()
  };
});`,
	})
	rt := loadTestRuntime(t, dirSite, func(c *runtimeConfig) {
		c.Databases = map[string]*SiteDatabaseConfig{
			"main":      testDBConfig("MAIN_DSN", nil, true),
			"analytics": testDBConfig("ANALYTICS_DSN", nil, false),
		}
	})
	mustOK := func(target string) map[string]any {
		t.Helper()
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
		return decodeRuntimeJSON(t, rec)
	}
	mustOK("/api/init")
	got := mustOK("/api/write")
	if got["sameCallProp"] != true || got["typeofAppDB"] != "function" || got["defaultHasTable"] != true || got["mainViaCall"] != true {
		t.Fatalf("app.db api = %#v", got)
	}
	got = mustOK("/api/counts")
	if got["main"] != float64(1) || got["analytics"] != float64(1) || got["analyticsProp"] != float64(1) {
		t.Fatalf("counts = %#v", got)
	}

	checkRows := func(dsn, query, want string) {
		t.Helper()
		db, err := sql.Open("sqlite", dsn)
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		var got string
		if err := db.QueryRow(query).Scan(&got); err != nil {
			t.Fatalf("query %q: %v", query, err)
		}
		if got != want {
			t.Fatalf("query %q = %q, want %q", query, got, want)
		}
	}
	checkRows(mainDSN, "SELECT name FROM items WHERE id = 1", "main-row")
	checkRows(analyticsDSN, "SELECT label FROM events WHERE id = 1", "event-row")
}

func TestDBCallableNoDefaultAndSingleAutoDefault(t *testing.T) {
	dir := t.TempDir()
	aDSN := sqliteFileDSN(dir, "a.db")
	bDSN := sqliteFileDSN(dir, "b.db")
	t.Setenv("A_DSN", aDSN)
	t.Setenv("B_DSN", bDSN)
	script := `
app.get("/api/init", async function () {
  await app.db("a").exec("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db("b").exec("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db.a.table("items").create({ id: 1, name: "from-a" });
  await app.db.b.table("items").create({ id: 1, name: "from-b" });
  return { sameA: app.db.a === app.db("a"), sameB: app.db.b === app.db("b"), type: typeof app.db };
});
app.get("/api/no-default-call", function () {
  try { app.db(); return { caught: false }; } catch (e) { return { caught: true, msg: String(e.message) }; }
});
app.get("/api/no-default-table", function () {
  try { app.db.table("items"); return { caught: false }; } catch (e) { return { caught: true, msg: String(e.message) }; }
});
app.get("/api/no-default-read", function () {
  try { app.db.read; return { caught: false }; } catch (e) { return { caught: true, msg: String(e.message) }; }
});
app.get("/api/missing-name", function () {
  try { app.db("nope"); return { caught: false }; } catch (e) { return { caught: true, msg: String(e.message) }; }
});
app.get("/api/a-count", async function () { return { n: await app.db("a").table("items").count() }; });
app.get("/api/b-count", async function () { return { n: await app.db.b.table("items").count() }; });`
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{"index.js": script}), func(c *runtimeConfig) {
		c.Databases = map[string]*SiteDatabaseConfig{
			"a": testDBConfig("A_DSN", nil, false),
			"b": testDBConfig("B_DSN", nil, false),
		}
	})
	mustOK := func(target string) map[string]any {
		t.Helper()
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
		return decodeRuntimeJSON(t, rec)
	}
	got := mustOK("/api/init")
	if got["sameA"] != true || got["sameB"] != true || got["type"] != "function" {
		t.Fatalf("/api/init = %#v", got)
	}
	for _, target := range []string{"/api/no-default-call", "/api/no-default-table", "/api/no-default-read"} {
		got := mustOK(target)
		if got["caught"] != true || !strings.Contains(got["msg"].(string), "未配置默认数据库连接") {
			t.Fatalf("%s = %#v", target, got)
		}
	}
	if got := mustOK("/api/missing-name"); got["caught"] != true || !strings.Contains(got["msg"].(string), "数据库连接不存在") {
		t.Fatalf("missing name = %#v", got)
	}
	if got := mustOK("/api/a-count"); got["n"] != float64(1) {
		t.Fatalf("a count = %#v", got)
	}
	if got := mustOK("/api/b-count"); got["n"] != float64(1) {
		t.Fatalf("b count = %#v", got)
	}

	// Single named connection marked default works via app.db shorthand.
	t.Setenv("A_DSN", sqliteFileDSN(dir, "single.db"))
	singleDir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/init", async function () {
  await app.db.exec("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db.table("items").create({ id: 1, name: "only" });
  return { sameProp: app.db("only") === app.db.only, name: (await app.db.table("items").first()).name };
});`,
	})
	rtSingle := loadTestRuntime(t, singleDir, func(c *runtimeConfig) {
		c.Databases = map[string]*SiteDatabaseConfig{"only": testDBConfig("A_DSN", nil, true)}
	})
	rec := runtimeRequest(rtSingle, http.MethodGet, "/api/init", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("single default => %d %q", rec.Code, rec.Body.String())
	}
	got = decodeRuntimeJSON(t, rec)
	if got["sameProp"] != true || got["name"] != "only" {
		t.Fatalf("single default = %#v", got)
	}
}

func TestDBExplicitDefaultFalseThroughGenerator(t *testing.T) {
	dsn := sqliteTestDSN(t)
	t.Setenv("ONLY_DSN", dsn)
	root := t.TempDir()
	siteDir := filepath.Join(root, "site-src")
	files := map[string]string{"site.toml": validTestSiteTOML + "\n[databases.only]\ndriver = \"sqlite\"\ndsn_env = \"ONLY_DSN\"\ndefault = false\n"}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	files["index.js"] = `
app.get("/api/init", async function () {
  var out = { explicit: typeof app.db("only") };
  try { app.db(); out.call = "unexpected"; } catch (e) { out.call = String(e.message); }
  try { app.db.table("items"); out.table = "unexpected"; } catch (e) { out.table = String(e.message); }
  await app.db("only").exec("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db.only.table("items").create({ id: 1, name: "explicit-named" });
  out.name = (await app.db.only.table("items").first()).name;
  return out;
});`
	writeFiles(t, siteDir, files)
	outDir := filepath.Join(root, "testsite")
	if err := generateSite(siteDir, outDir); err != nil {
		t.Fatalf("generateSite explicit false: %v", err)
	}
	var meta SiteRuntimeMeta
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(outDir, "site.json"))), &meta); err != nil {
		t.Fatal(err)
	}
	cfg := meta.Databases["only"]
	if cfg == nil || cfg.Default {
		t.Fatalf("generated site.json must keep explicit default=false: %#v", meta.Databases)
	}
	h := newTestServer(t, root).Handler()
	rec := doRequest(h, http.MethodGet, "test.example.com", "/api/init", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("explicit default=false /api/init => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["explicit"] != "object" || got["name"] != "explicit-named" {
		t.Fatalf("explicit named access = %#v", got)
	}
	for _, key := range []string{"call", "table"} {
		msg, _ := got[key].(string)
		if !strings.Contains(msg, "未配置默认数据库连接") {
			t.Fatalf("explicit default=false %s should throw missing-default error: %#v", key, got)
		}
	}
}

func TestDBReadWriteSplitting(t *testing.T) {
	dir := t.TempDir()
	primaryDSN := sqliteFileDSN(dir, "primary.db")
	read1DSN := sqliteFileDSN(dir, "read1.db")
	read2DSN := sqliteFileDSN(dir, "read2.db")
	t.Setenv("PRIMARY_DSN", primaryDSN)
	t.Setenv("READ1_DSN", read1DSN)
	t.Setenv("READ2_DSN", read2DSN)
	schema := "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)"
	execSQLiteStatements(t, primaryDSN, schema, "INSERT INTO items (id, name) VALUES (1, 'primary')")
	execSQLiteStatements(t, read1DSN, schema, "INSERT INTO items (id, name) VALUES (1, 'read1')")
	execSQLiteStatements(t, read2DSN, schema, "INSERT INTO items (id, name) VALUES (1, 'read2')")

	script := `
app.get("/api/reads", async function () {
  var out = [];
  for (var i = 0; i < 4; i++) {
    var rows = await app.db.table("items").find();
    out.push(rows[0].name);
  }
  return { names: out };
});
app.get("/api/read-terminals", async function () {
  var first = await app.db.table("items").first();
  var n = await app.db.table("items").count();
  var names = await app.db.table("items").pluck("name");
  var raw = await app.db.raw("SELECT name FROM items");
  return { first: first.name, count: n, pluck: names, raw: raw[0].name };
});
app.get("/api/reads-rank", async function () {
  return {
    readFind: (await app.db.read.table("items").first()).name,
    readRaw: (await app.db.read.raw("SELECT name FROM items"))[0].name,
    readHasExec: typeof app.db.read.exec,
    readHasTx: typeof app.db.read.transaction,
    writeFind: (await app.db.write.table("items").first()).name,
    writeRaw: (await app.db.write.raw("SELECT name FROM items"))[0].name
  };
});
app.get("/api/read-write-reject", async function () {
  var out = { create: null, update: null, del: null };
  for (var kind of ["create", "update", "delete"]) {
    try {
      if (kind === "create") await app.db.read.table("items").create({ id: 9, name: "bad" });
      if (kind === "update") await app.db.read.table("items").where({ id: 1 }).update({ name: "bad" });
      if (kind === "delete") await app.db.read.table("items").where({ id: 1 }).delete();
      out[kind] = { caught: false };
    } catch (e) {
      out[kind] = { caught: true, msg: String(e.message) };
    }
  }
  return out;
});
app.get("/api/writes", async function () {
  await app.db.table("items").create({ id: 2, name: "new-primary" });
  await app.db.exec("UPDATE items SET name = ? WHERE id = ?", "updated", 1);
  var writeRows = await app.db.write.table("items").order("id asc").find();
  var readAfterWrite = await app.db.table("items").find();
  return {
    writeNames: writeRows.map(function (r) { return r.name; }),
    readNames: readAfterWrite.map(function (r) { return r.name; })
  };
});
app.get("/api/tx", async function () {
  return await app.db.transaction(async function (tx) {
    var rows = await tx.table("items").order("id asc").find();
    await tx.table("items").create({ id: 3, name: "tx-row" });
    await tx.exec("UPDATE items SET name = ? WHERE id = ?", "tx-updated", 2);
    return { txNames: rows.map(function (r) { return r.name; }) };
  });
});
app.get("/api/primary", async function () {
  return { rows: await app.db.write.table("items").order("id asc").find() };
});
app.get("/api/replica", async function () {
  return { rows: await app.db.table("items").order("id asc").find() };
});`
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{"index.js": script}), func(c *runtimeConfig) {
		c.Databases = map[string]*SiteDatabaseConfig{
			"main": testDBConfig("PRIMARY_DSN", []string{"READ1_DSN", "READ2_DSN"}, true),
		}
	})
	mustOK := func(target string) map[string]any {
		t.Helper()
		rec := runtimeRequest(rt, http.MethodGet, target, "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("%s => %d %q", target, rec.Code, rec.Body.String())
		}
		return decodeRuntimeJSON(t, rec)
	}

	got := mustOK("/api/reads")
	names, _ := got["names"].([]any)
	wantOrder := []string{"read1", "read2", "read1", "read2"}
	if len(names) != len(wantOrder) {
		t.Fatalf("round robin names = %#v", names)
	}
	for i, want := range wantOrder {
		if names[i] != want {
			t.Fatalf("round robin[%d] = %#v, want %s", i, names[i], want)
		}
	}

	// After 4 reads, counters resume at read1/read2/read1/read2.
	got = mustOK("/api/read-terminals")
	pluck, _ := got["pluck"].([]any)
	if got["first"] != "read1" || got["count"] != float64(1) || got["raw"] != "read2" || len(pluck) != 1 || pluck[0] != "read1" {
		t.Fatalf("read terminals = %#v", got)
	}

	got = mustOK("/api/reads-rank")
	if got["readHasExec"] != "undefined" || got["readHasTx"] != "undefined" {
		t.Fatalf("read handle should not expose exec/transaction: %#v", got)
	}
	if got["writeFind"] != "primary" || got["writeRaw"] != "primary" {
		t.Fatalf("write handle should force primary: %#v", got)
	}
	if got["readFind"] != "read1" && got["readFind"] != "read2" {
		t.Fatalf("read handle should use replica: %#v", got)
	}

	got = mustOK("/api/read-write-reject")
	for _, kind := range []string{"create", "update", "delete"} {
		item, _ := got[kind].(map[string]any)
		if item["caught"] != true || !strings.Contains(item["msg"].(string), "只读连接不支持写操作") {
			t.Fatalf("read %s = %#v", kind, got[kind])
		}
	}

	got = mustOK("/api/writes")
	writeNames, _ := got["writeNames"].([]any)
	readNames, _ := got["readNames"].([]any)
	if len(writeNames) != 2 || writeNames[0] != "updated" || writeNames[1] != "new-primary" {
		t.Fatalf("write handle rows = %#v", writeNames)
	}
	if len(readNames) != 1 || readNames[0] != "read1" && readNames[0] != "read2" {
		t.Fatalf("auto read should still hit replica: %#v", readNames)
	}

	got = mustOK("/api/tx")
	txNames, _ := got["txNames"].([]any)
	if len(txNames) != 2 || txNames[0] != "updated" || txNames[1] != "new-primary" {
		t.Fatalf("tx read rows = %#v", txNames)
	}
	primaryRows, _ := mustOK("/api/primary")["rows"].([]any)
	if len(primaryRows) != 3 {
		t.Fatalf("primary rows after tx = %#v", primaryRows)
	}
	replicaRows, _ := mustOK("/api/replica")["rows"].([]any)
	if len(replicaRows) != 1 {
		t.Fatalf("replica rows should remain isolated: %#v", replicaRows)
	}

	// Directly verify primary file contains committed writes and replicas do not.
	db, err := sql.Open("sqlite", primaryDSN)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	var count int
	if err := db.QueryRow("SELECT count(*) FROM items").Scan(&count); err != nil || count != 3 {
		t.Fatalf("primary sqlite count = %d err=%v", count, err)
	}
	db2, err := sql.Open("sqlite", read1DSN)
	if err != nil {
		t.Fatal(err)
	}
	defer db2.Close()
	if err := db2.QueryRow("SELECT count(*) FROM items").Scan(&count); err != nil || count != 1 {
		t.Fatalf("read1 sqlite count = %d err=%v", count, err)
	}
}

func TestDBReadFallbackToPrimary(t *testing.T) {
	dir := t.TempDir()
	primaryDSN := sqliteFileDSN(dir, "primary.db")
	goodReadDSN := sqliteFileDSN(dir, "good_read.db")
	t.Setenv("PRIMARY_DSN", primaryDSN)
	t.Setenv("GOOD_READ_DSN", goodReadDSN)
	t.Setenv("BAD_READ_A_DSN", "")
	t.Setenv("BAD_READ_B_DSN", "file:"+filepath.ToSlash(filepath.Join(dir, "no-such-dir", "missing.db"))+"?_pragma=busy_timeout(5000)")
	schema := "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)"
	execSQLiteStatements(t, primaryDSN, schema, "INSERT INTO items (id, name) VALUES (1, 'primary')")
	execSQLiteStatements(t, goodReadDSN, schema, "INSERT INTO items (id, name) VALUES (1, 'good-read')")

	t.Run("one-bad-then-good-replica", func(t *testing.T) {
		rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
			"index.js": `app.get("/api/read", async function () { return { name: (await app.db.table("items").first()).name }; });`,
		}), func(c *runtimeConfig) {
			c.Databases = map[string]*SiteDatabaseConfig{
				"main": testDBConfig("PRIMARY_DSN", []string{"BAD_READ_A_DSN", "GOOD_READ_DSN"}, true),
			}
		})
		got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/read", "", ""))
		if got["name"] != "good-read" {
			t.Fatalf("one bad replica should fall through to good replica: %#v", got)
		}
	})

	t.Run("replica-query-error-tries-next-replica-and-all-query-errors-fallback", func(t *testing.T) {
		badQueryDSN := sqliteFileDSN(dir, "bad_query.db")
		t.Setenv("BAD_QUERY_DSN", badQueryDSN)
		execSQLiteStatements(t, badQueryDSN, "CREATE TABLE other (id INTEGER PRIMARY KEY)")
		rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
			"index.js": `app.get("/api/read", async function () { return { name: (await app.db.table("items").first()).name }; });`,
		}), func(c *runtimeConfig) {
			c.Databases = map[string]*SiteDatabaseConfig{
				"main": testDBConfig("PRIMARY_DSN", []string{"BAD_QUERY_DSN", "GOOD_READ_DSN"}, true),
			}
		})
		got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/read", "", ""))
		if got["name"] != "good-read" {
			t.Fatalf("query-error replica should fall through to next replica: %#v", got)
		}

		var logBuf syncBuffer
		logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
		rt2 := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
			"index.js": `app.get("/api/read", async function () { return { name: (await app.db.table("items").first()).name }; });`,
		}), func(c *runtimeConfig) {
			c.Logger = logger
			c.Databases = map[string]*SiteDatabaseConfig{
				"main": testDBConfig("PRIMARY_DSN", []string{"BAD_QUERY_DSN", "BAD_QUERY_DSN"}, true),
			}
		})
		got = decodeRuntimeJSON(t, runtimeRequest(rt2, http.MethodGet, "/api/read", "", ""))
		if got["name"] != "primary" {
			t.Fatalf("all query-error replicas should fallback primary: %#v", got)
		}
		out := logBuf.String()
		if !strings.Contains(out, "只读数据库连接失败，回退主库") || !strings.Contains(out, "err=read_failed") {
			t.Fatalf("fallback query-error log missing sanitized summary:\n%s", out)
		}
		if strings.Contains(out, "no such table") || strings.Contains(out, "items") {
			t.Fatalf("fallback log should not include raw SQL error detail:\n%s", out)
		}
	})

	t.Run("all-replicas-fail-fallback-primary", func(t *testing.T) {
		var logBuf syncBuffer
		logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
		rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
			"index.js": `
app.get("/api/read", async function () {
  var rows = await app.db.table("items").where("name = ?", "primary").find();
  return { name: rows[0].name };
});`,
		}), func(c *runtimeConfig) {
			c.Logger = logger
			c.Databases = map[string]*SiteDatabaseConfig{
				"main": testDBConfig("PRIMARY_DSN", []string{"BAD_READ_A_DSN", "BAD_READ_B_DSN"}, true),
			}
		})
		rec := runtimeRequest(rt, http.MethodGet, "/api/read", "", "")
		if rec.Code != http.StatusOK {
			t.Fatalf("fallback read => %d %q", rec.Code, rec.Body.String())
		}
		got := decodeRuntimeJSON(t, rec)
		if got["name"] != "primary" {
			t.Fatalf("fallback read should hit primary: %#v", got)
		}
		out := logBuf.String()
		if !strings.Contains(out, "只读数据库连接失败，回退主库") || !strings.Contains(out, "connection=main") {
			t.Fatalf("fallback warning log missing:\n%s", out)
		}
		if strings.Contains(out, "primary") {
			t.Fatalf("fallback warning leaked SQL parameter:\n%s", out)
		}
	})

	t.Run("primary-failure-error", func(t *testing.T) {
		t.Setenv("PRIMARY_DSN", "")
		rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
			"index.js": `
app.get("/api/read", async function () {
  try {
    await app.db.table("items").find();
    return { ok: true };
  } catch (e) {
    return { ok: false, msg: String(e && e.message || e) };
  }
});`,
		}), func(c *runtimeConfig) {
			c.Databases = map[string]*SiteDatabaseConfig{
				"main": testDBConfig("PRIMARY_DSN", []string{"BAD_READ_A_DSN"}, true),
			}
		})
		got := decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/read", "", ""))
		if got["ok"] != false || !strings.Contains(got["msg"].(string), "PRIMARY_DSN") {
			t.Fatalf("primary failure = %#v", got)
		}
	})
}

func TestDBLegacySiteJSONDatabase(t *testing.T) {
	dsn := sqliteTestDSN(t)
	t.Setenv("XINFU_DB_DSN", dsn)
	root := t.TempDir()
	writeSite(t, root, "site-a", SiteRuntimeMeta{
		ID:    "site-a",
		Hosts: []string{"a.com"},
		Database: &SiteDatabaseConfig{
			Driver:          "sqlite",
			DSNEnv:          "XINFU_DB_DSN",
			MaxOpenConns:    10,
			MaxIdleConns:    5,
			ConnMaxLifetime: "30m",
			ConnMaxIdleTime: "5m",
		},
	}, map[string]string{
		"index.js": `
app.get("/api/init", async function () {
  await app.db.exec("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT)");
  await app.db.table("t").create({ id: 1, name: "legacy" });
  return { type: typeof app.db, same: app.db("default") === app.db(), count: await app.db.table("t").count() };
});`,
	})
	h := newTestServer(t, root).Handler()
	rec := doRequest(h, http.MethodGet, "a.com", "/api/init", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("legacy site.json /api/init => %d %q", rec.Code, rec.Body.String())
	}
	var got map[string]any
	if err := json.Unmarshal(rec.Body.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got["type"] != "function" || got["same"] != true || got["count"] != float64(1) {
		t.Fatalf("legacy site.json result = %#v", got)
	}
}

func TestDBReadTimeoutCancelsRetries(t *testing.T) {
	dir := t.TempDir()
	primaryDSN := sqliteFileDSN(dir, "primary.db")
	readDSN := sqliteFileDSN(dir, "slow_read.db")
	t.Setenv("PRIMARY_DSN", primaryDSN)
	t.Setenv("SLOW_READ_1_DSN", readDSN)
	t.Setenv("SLOW_READ_2_DSN", readDSN)
	execSQLiteStatements(t, primaryDSN, "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)", "INSERT INTO items (id, name) VALUES (1, 'primary')")
	slowSQL := "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 2000000) SELECT sum(x) AS total FROM cnt"
	execSQLiteStatements(t, readDSN, "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)", "INSERT INTO items (id, name) VALUES (1, 'slow-read')")
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/slow-read", async function () { return await app.db.raw("` + slowSQL + `"); });
app.get("/api/ok", function () { return { ok: true }; });`,
	}), func(c *runtimeConfig) {
		c.Timeout = 80 * time.Millisecond
		c.Databases = map[string]*SiteDatabaseConfig{
			"main": testDBConfig("PRIMARY_DSN", []string{"SLOW_READ_1_DSN", "SLOW_READ_2_DSN"}, true),
		}
	})
	rec := runtimeRequest(rt, http.MethodGet, "/api/slow-read", "", "")
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("slow read => %d %q", rec.Code, rec.Body.String())
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/ok after slow read => %d", rec.Code)
	}
}
