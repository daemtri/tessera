mod common;
use common::*;
use http::StatusCode;
use std::time::{Duration, Instant};
use tessera_js::spawn_js_runtime;
use tessera_runtime::RuntimeError;
use turso::{Builder, Value as SqlValue};

async fn open_db(path: &std::path::Path) -> (turso::Database, turso::Connection) {
    let db = Builder::new_local(path.to_str().unwrap())
        .build()
        .await
        .unwrap();
    let conn = db.connect().unwrap();
    (db, conn)
}

async fn query_items(path: &std::path::Path) -> Vec<(String, String, i64, Option<i64>)> {
    let (_db, conn) = open_db(path).await;
    let mut rows = conn
        .query("SELECT id, name, n, active FROM items ORDER BY id", ())
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let id = row.get_value(0).unwrap().as_text().unwrap().clone();
        let name = row.get_value(1).unwrap().as_text().unwrap().clone();
        let n = *row.get_value(2).unwrap().as_integer().unwrap();
        let active = match row.get_value(3).unwrap() {
            SqlValue::Null => None,
            SqlValue::Integer(value) => Some(value),
            other => panic!("unexpected active value: {other:?}"),
        };
        out.push((id, name, n, active));
    }
    out
}

async fn query_table_ids(path: &std::path::Path, table: &str) -> Vec<String> {
    let (_db, conn) = open_db(path).await;
    let mut rows = conn
        .query(format!("SELECT id FROM \"{table}\" ORDER BY id"), ())
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        out.push(row.get_value(0).unwrap().as_text().unwrap().clone());
    }
    out
}

async fn query_ids(path: &std::path::Path) -> Vec<String> {
    query_table_ids(path, "items").await
}

async fn query_count(path: &std::path::Path, table: &str) -> i64 {
    let (_db, conn) = open_db(path).await;
    let mut rows = conn
        .query(format!("SELECT COUNT(*) FROM \"{table}\""), ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    *row.get_value(0).unwrap().as_integer().unwrap()
}

#[tokio::test]
async fn sqlite_crud_flow_and_where_chaining() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/run", async function (ctx) {
        await app.db.exec("CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT, n INTEGER, active INTEGER)");
        await app.db.exec("CREATE INDEX IF NOT EXISTS idx_items_name ON items (name)");
        await app.db.table("items").create({ id: "a", name: "x", n: 1, active: true });
        await app.db.table("items").create([
          { id: "b", name: "y", n: 2, active: false },
          { id: "c", name: "z", n: 3, active: true }
        ]);
        await app.db.table("items").where("id = ?", "b").delete();
        await app.db.table("items").create({ id: "d", name: "w", n: 4, active: null });
        return ctx.json(200, { ok: true });
      });
      app.get("/api/chain", async function () {
        await app.db.table("items").where("n >= ?", 3).where("id = ?", "c").delete();
        return { ok: true };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("test.db");
    let dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        db_path.display()
    );
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 2000, "sqlite", &dsn)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/run"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let rows = query_items(&db_path).await;
    assert_eq!(
        rows,
        vec![
            ("a".to_string(), "x".to_string(), 1, Some(1)),
            ("c".to_string(), "z".to_string(), 3, Some(1)),
            ("d".to_string(), "w".to_string(), 4, None),
        ]
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/chain"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let remaining_ids = query_ids(&db_path).await;
    assert_eq!(remaining_ids, vec!["a".to_string(), "d".to_string()]);
    runtime.shutdown();
}

#[tokio::test]
async fn db_errors_reject_and_worker_recovers() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/errors", async function (ctx) {
        var results = [];
        var messages = [];
        async function expectReject(label, fn) {
          try {
            await fn();
            results.push(label + ":resolved");
          } catch (err) {
            results.push(label + ":rejected");
            messages.push(String(err && err.message ? err.message : err));
          }
        }
        await app.db.exec("CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY)");
        await expectReject("bad-sql", function () { return app.db.exec("NOT VALID SQL"); });
        await expectReject("table", function () { return app.db.table("bad-name").create({ id: "x" }); });
        await expectReject("column", function () { return app.db.table("items").create({ "bad-col": "x" }); });
        await expectReject("nested", function () { return app.db.table("items").create({ id: "x", nested: { a: 1 } }); });
        await expectReject("array-value", function () { return app.db.table("items").create({ id: ["x"] }); });
        await expectReject("empty", function () { return app.db.table("items").create([]); });
        await expectReject("empty-row", function () { return app.db.table("items").create({}); });
        await expectReject("where-empty", function () { return app.db.table("items").where("id = ?", 1).where(""); });
        await expectReject("missing-table", function () { return app.db.table("missing_table").create({ id: "x" }); });
        await app.db.table("items").create({ id: "ok" });
        return ctx.json(200, { results: results, messages: messages });
      });
      app.get("/api/after", async function () {
        await app.db.table("items").create({ id: "next" });
        return { ok: true };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("test.db");
    let dsn = format!("file:{}", db_path.display());
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 2000, "sqlite", &dsn)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/errors"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(
        body["results"],
        serde_json::json!([
            "bad-sql:rejected",
            "table:rejected",
            "column:rejected",
            "nested:rejected",
            "array-value:rejected",
            "empty:rejected",
            "empty-row:rejected",
            "where-empty:rejected",
            "missing-table:rejected",
        ])
    );
    let messages: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert!(messages.iter().all(|message| !message.is_empty()));
    for message in &messages {
        assert!(!message.contains("test.db"), "{message}");
        assert!(!message.contains("NOT VALID"), "{message}");
        assert!(!message.contains("bad-name"), "{message}");
        assert!(!message.contains("bad-col"), "{message}");
    }

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/after"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let ids = query_ids(&db_path).await;
    assert_eq!(ids, vec!["next".to_string(), "ok".to_string()]);
    runtime.shutdown();
}

#[tokio::test]
async fn database_absent_keeps_app_db_undefined() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.get("/", function () {
        return {
          db: typeof app.db,
          exec: typeof __tessera_native_db_exec,
          create: typeof __tessera_native_db_create,
          del: typeof __tessera_native_db_delete,
          start: typeof __tessera_db_start
        };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["db"], "undefined");
    assert_eq!(body["exec"], "undefined");
    assert_eq!(body["create"], "undefined");
    assert_eq!(body["del"], "undefined");
    assert_eq!(body["start"], "undefined");
    runtime.shutdown();
}

#[tokio::test]
async fn database_calls_during_load_reject_but_ready_calls_succeed() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      globalThis.__loadDb = "pending";
      app.db.exec("CREATE TABLE should_not_exist (id TEXT)").then(
        function () { globalThis.__loadDb = "resolved"; },
        function (err) { globalThis.__loadDb = "rejected:" + (err && err.message ? err.message : String(err)); }
      );
      app.get("/api/load", function () {
        return { result: globalThis.__loadDb };
      });
      app.get("/api/ready", async function () {
        await app.db.exec("CREATE TABLE ready_table (id TEXT)");
        await app.db.table("ready_table").create({ id: "ok" });
        return { ok: true };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("test.db");
    let dsn = format!("file:{}", db_path.display());
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 2000, "sqlite", &dsn)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/load"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let result = body["result"].as_str().unwrap();
    assert!(result.starts_with("rejected:"), "{result}");
    assert!(!result.contains("test.db"), "{result}");
    assert!(!db_path.exists());

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/ready"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let count = query_count(&db_path, "ready_table").await;
    assert_eq!(count, 1);
    runtime.shutdown();
}

#[tokio::test]
async fn unsupported_driver_and_invalid_dsn_reject_without_leaking_config() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/err", async function () {
        try {
          await app.db.exec("SELECT 1");
          return { rejected: false, message: "" };
        } catch (err) {
          return { rejected: true, message: String(err && err.message ? err.message : err) };
        }
      });
    "#,
    )
    .unwrap();

    let runtime = spawn_js_runtime(cfg_with_db(
        site.path(),
        2000,
        "mysql",
        "super-secret-dsn-value",
    ))
    .unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/err"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["rejected"], true);
    let message = body["message"].as_str().unwrap();
    assert!(!message.is_empty());
    assert!(!message.contains("super-secret-dsn-value"), "{message}");
    runtime.shutdown();

    let runtime =
        spawn_js_runtime(cfg_with_db(site.path(), 2000, "sqlite", "file:?mode=ro")).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/err"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["rejected"], true);
    let message = body["message"].as_str().unwrap();
    assert!(!message.is_empty());
    assert!(!message.contains("mode=ro"), "{message}");
    runtime.shutdown();
}

#[tokio::test]
async fn default_connection_crud_query_builder_raw_and_exec() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/run", async function () {
        var out = {};
        await app.db.exec("CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT, n INTEGER, active INTEGER, note TEXT)");
        out.createOne = await app.db.table("items").create({ id: "a", name: "x", n: 1, active: true, note: null });
        out.createMany = await app.db.table("items").create([
          { id: "b", name: "y", n: 2, active: false, note: "nb" },
          { id: "c", name: "x", n: 3, active: true, note: null },
          { id: "d", name: "z", n: 4, active: null, note: "nd" }
        ]);
        out.updateObj = await app.db.table("items").where({ id: "b" }).update({ name: "yy", n: 2 });
        out.updateNull = await app.db.table("items").where({ note: null }).update({ active: true });
        out.whereNullFind = await app.db.table("items").where({ note: null }).select("id", "name").order("id asc").find();
        out.selectComma = await app.db.table("items").select("id, name").where("n >= ?", 2).order("n desc").limit(2).offset(1).find();
        out.first = await app.db.table("items").where("id = ?", "c").first();
        out.firstMissing = await app.db.table("items").where("id = ?", "missing").first();
        out.count = await app.db.table("items").where("n >= ?", 2).count();
        out.countLimitIgnored = await app.db.table("items").where("n >= ?", 2).order("n desc").limit(1).offset(1).count();
        out.pluck = await app.db.table("items").where("n >= ?", 2).order("n asc").pluck("id");
        out.raw = await app.db.raw("SELECT id, n FROM items WHERE n >= ? ORDER BY n ASC", 2);
        out.execAffected = await app.db.exec("UPDATE items SET note = ? WHERE id = ?", "edited", "a");
        out.delete = await app.db.table("items").where("id = ?", "a").delete();
        out.remaining = await app.db.table("items").order("id asc").pluck("id");
        out.chainedWhere = await app.db.table("items").where("n >= ?", 2).where({ active: true }).order("id asc").pluck("id");
        out.star = await app.db.table("items").select("*").where({ id: "c" }).find();
        out.countAfter = await app.db.table("items").count();
        return out;
      });

      app.get("/api/errors", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT)");
        var messages = {};
        async function expectReject(label, fn) {
          try {
            await fn();
            messages[label] = "resolved";
          } catch (err) {
            messages[label] = String(err && err.message ? err.message : err);
          }
        }
        await expectReject("bad-sql", function () { return app.db.exec("NOT VALID SQL"); });
        await expectReject("bad-table", function () { return app.db.table("bad-name").create({ id: "x1" }); });
        await expectReject("bad-column", function () { return app.db.table("items").create({ "bad-col": "x" }); });
        await expectReject("nested", function () { return app.db.table("items").create({ id: "x2", nested: { a: 1 } }); });
        await expectReject("array-value", function () { return app.db.table("items").create({ id: ["x"] }); });
        await expectReject("empty", function () { return app.db.table("items").create([]); });
        await expectReject("empty-row", function () { return app.db.table("items").create({}); });
        await expectReject("where-empty", function () { return app.db.table("items").where("id = ?", 1).where(""); });
        await expectReject("missing-table", function () { return app.db.table("missing_table").create({ id: "x" }); });
        await expectReject("update-no-where", function () { return app.db.table("items").update({ name: "x" }); });
        await expectReject("delete-no-where", function () { return app.db.table("items").delete(); });
        await expectReject("where-mismatch", function () { return app.db.table("items").where("id = ? AND name = ?", "x").find(); });
        await expectReject("where-arg-type", function () { return app.db.table("items").where("id = ?", { a: 1 }).find(); });
        await expectReject("raw-arg-type", function () { return app.db.raw("SELECT ?", [1]); });
        await expectReject("raw-empty-sql", function () { return app.db.raw("   "); });
        await expectReject("raw-non-string", function () { return app.db.raw(123); });
        await expectReject("exec-non-string", function () { return app.db.exec(123); });
        await expectReject("pluck-bad-col", function () { return app.db.table("items").pluck("bad-col"); });
        await expectReject("update-bad-value", function () { return app.db.table("items").where({ id: "x" }).update({ name: { a: 1 } }); });
        await expectReject("select-invalid-column", function () { return app.db.table("items").select("bad col").find(); });
        await expectReject("order-invalid-type", function () { return app.db.table("items").order(1).find(); });
        await app.db.table("items").create({ id: "ok", name: "safe" });
        return { messages: messages };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("query.db");
    let dsn = format!("file:{}", db_path.display());
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 3000, "sqlite", &dsn)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/run"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["createOne"], serde_json::json!({"rowsAffected": 1}));
    assert_eq!(body["createMany"], serde_json::json!({"rowsAffected": 3}));
    assert_eq!(body["updateObj"], serde_json::json!({"rowsAffected": 1}));
    assert_eq!(body["updateNull"], serde_json::json!({"rowsAffected": 2}));
    assert_eq!(
        body["whereNullFind"],
        serde_json::json!([
            {"id": "a", "name": "x"},
            {"id": "c", "name": "x"}
        ])
    );
    assert_eq!(
        body["selectComma"],
        serde_json::json!([
            {"id": "c", "name": "x"},
            {"id": "b", "name": "yy"}
        ])
    );
    assert_eq!(body["first"]["id"], "c");
    assert_eq!(body["first"]["name"], "x");
    assert_eq!(body["first"]["n"], 3);
    assert_eq!(body["first"]["active"], 1);
    assert!(body["first"]["note"].is_null());
    assert!(body["firstMissing"].is_null());
    assert_eq!(body["count"], 3);
    assert_eq!(body["countLimitIgnored"], 3);
    assert_eq!(body["pluck"], serde_json::json!(["b", "c", "d"]));
    assert_eq!(
        body["raw"],
        serde_json::json!([
            {"id": "b", "n": 2},
            {"id": "c", "n": 3},
            {"id": "d", "n": 4}
        ])
    );
    assert_eq!(body["execAffected"], serde_json::json!({"rowsAffected": 1}));
    assert_eq!(body["delete"], serde_json::json!({"rowsAffected": 1}));
    assert_eq!(body["remaining"], serde_json::json!(["b", "c", "d"]));
    assert_eq!(body["chainedWhere"], serde_json::json!(["c"]));
    assert_eq!(
        body["star"],
        serde_json::json!([
            {"id": "c", "name": "x", "n": 3, "active": 1, "note": null}
        ])
    );
    assert_eq!(body["countAfter"], 3);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/errors"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let messages = &body["messages"];
    assert_eq!(messages["bad-sql"], "database operation failed");
    assert_eq!(messages["bad-table"], "invalid database argument");
    assert_eq!(messages["bad-column"], "invalid database argument");
    assert_eq!(messages["nested"], "unsupported database value");
    assert_eq!(messages["array-value"], "unsupported database value");
    assert_eq!(messages["empty"], "invalid database argument");
    assert_eq!(messages["empty-row"], "invalid database argument");
    assert_eq!(messages["where-empty"], "invalid database argument");
    assert_eq!(messages["missing-table"], "database operation failed");
    assert_eq!(messages["update-no-where"], "update requires a where condition");
    assert_eq!(messages["delete-no-where"], "delete requires a where condition");
    assert_eq!(messages["where-mismatch"], "invalid database argument");
    assert_eq!(messages["where-arg-type"], "unsupported database value");
    assert_eq!(messages["raw-arg-type"], "unsupported database value");
    assert_eq!(messages["raw-empty-sql"], "invalid database argument");
    assert_eq!(messages["raw-non-string"], "invalid database argument");
    assert_eq!(messages["exec-non-string"], "invalid database argument");
    assert_eq!(messages["pluck-bad-col"], "invalid database argument");
    assert_eq!(messages["update-bad-value"], "unsupported database value");
    assert_eq!(messages["select-invalid-column"], "invalid database argument");
    assert_eq!(messages["order-invalid-type"], "invalid database argument");
    for (label, message) in messages.as_object().unwrap() {
        let text = message.as_str().unwrap();
        assert!(!text.is_empty(), "{label}");
        assert!(!text.contains("query.db"), "{label}: {text}");
        assert!(!text.contains("NOT VALID"), "{label}: {text}");
        assert!(!text.contains("bad-name"), "{label}: {text}");
        assert!(!text.contains("bad-col"), "{label}: {text}");
        assert!(!text.contains("missing_table"), "{label}: {text}");
        assert!(!text.contains("SELECT ?"), "{label}: {text}");
    }
    runtime.shutdown();
}

#[tokio::test]
async fn load_calls_reject_and_validation_errors() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var loadResults = {};
      function captureLoad(label, promise) {
        loadResults[label] = "pending";
        promise.then(
          function () { loadResults[label] = "resolved"; },
          function (err) { loadResults[label] = "rejected:" + (err && err.message ? err.message : String(err)); }
        );
      }
      captureLoad("exec", app.db.exec("CREATE TABLE should_not_exist (id TEXT)"));
      captureLoad("create", app.db.table("should_not_exist").create({ id: "x" }));
      captureLoad("raw", app.db.raw("SELECT 1"));
      captureLoad("transaction", app.db.transaction(function () { return 1; }));

      app.get("/api/load", function () {
        return { results: loadResults };
      });

      app.get("/api/validation", async function () {
        var sync = {};
        function expectSync(label, fn) {
          try {
            fn();
            sync[label] = "resolved";
          } catch (err) {
            var typeName = err instanceof TypeError ? "TypeError" : (err && err.name ? err.name : "Error");
            sync[label] = typeName + ":" + (err && err.message ? err.message : String(err));
          }
        }
        var base = app.db.table("items");
        expectSync("table", function () { app.db.table("bad-name"); });
        expectSync("where-type", function () { base.where(12); });
        expectSync("where-empty", function () { base.where("  "); });
        expectSync("where-mismatch", function () { base.where("id = ?"); });
        expectSync("where-extra", function () { base.where("id = ?", 1, 2); });
        expectSync("where-arg-object", function () { base.where("id = ?", { a: 1 }); });
        expectSync("where-object-extra", function () { base.where({ id: 1 }, 2); });
        expectSync("where-object-bad-col", function () { base.where({ "bad-col": 1 }); });
        expectSync("select-invalid", function () { base.select("bad col"); });
        expectSync("select-empty", function () { base.select(); });
        expectSync("order-empty", function () { base.order(""); });
        expectSync("order-type", function () { base.order(1); });
        expectSync("limit-negative", function () { base.limit(-1); });
        expectSync("limit-float", function () { base.limit(1.5); });
        expectSync("limit-string", function () { base.limit("2"); });
        expectSync("offset-float", function () { base.offset(1.5); });
        sync.chainNew = base.where("id = ?", "x").where("n = ?", 1) !== base ? "new" : "same";
        var connectionDefault = app.db.connection();
        sync.handleName = connectionDefault.name;
        sync.handleMode = connectionDefault.mode;
        sync.frozen = Object.isFrozen(connectionDefault) ? "frozen" : "open";
        sync.cacheIdentity = app.db.connection("main", { mode: "auto" }) === connectionDefault ? "same" : "different";
        sync.readDistinct = app.db.connection("main", { mode: "read" }) !== connectionDefault ? "distinct" : "same";
        sync.connectionNull = app.db.connection(null) === connectionDefault ? "same" : "different";
        sync.connectionUndefined = app.db.connection(undefined, null) === connectionDefault ? "same" : "different";
        expectSync("factory-name-type", function () { app.db.connection(123); });
        expectSync("factory-missing", function () { app.db.connection("missing"); });
        expectSync("factory-mode", function () { app.db.connection("main", { mode: "bogus" }); });
        expectSync("factory-option", function () { app.db.connection("main", { extra: true }); });
        expectSync("factory-options-type", function () { app.db.connection("main", "read"); });

        var term = {};
        async function expectReject(label, fn) {
          var promise;
          var thenable = false;
          try {
            promise = fn();
            thenable = promise !== null && typeof promise === "object" && typeof promise.then === "function";
          } catch (err) {
            term[label] = "sync:" + (err && err.message ? err.message : String(err));
            return;
          }
          try {
            await promise;
            term[label] = thenable ? "resolved" : "not-promise";
          } catch (err) {
            term[label] = (thenable ? "rejected:" : "not-promise:") +
              (err instanceof TypeError ? "TypeError:" : "") +
              (err && err.message ? err.message : String(err));
          }
        }
        await expectReject("update-no-where", function () { return app.db.table("items").update({ name: "x" }); });
        await expectReject("delete-no-where", function () { return app.db.table("items").delete(); });
        await expectReject("create-empty-array", function () { return app.db.table("items").create([]); });
        await expectReject("create-empty-row", function () { return app.db.table("items").create({}); });
        await expectReject("create-nested", function () { return app.db.table("items").create({ id: "x", n: { a: 1 } }); });
        await expectReject("create-non-object", function () { return app.db.table("items").create("x"); });
        await expectReject("raw-non-scalar", function () { return app.db.raw("SELECT ?", [1]); });
        await expectReject("raw-empty", function () { return app.db.raw(""); });
        await expectReject("raw-non-string", function () { return app.db.raw(42); });
        await expectReject("exec-non-scalar", function () { return app.db.exec("SELECT ?", { a: 1 }); });
        await expectReject("tx-non-function", function () { return app.db.transaction(123); });
        await expectReject("read-transaction", function () { return app.db.connection("main", { mode: "read" }).transaction(function () {}); });
        await expectReject("read-exec", function () { return app.db.connection("main", { mode: "read" }).exec("DELETE FROM items"); });
        await expectReject("read-delete", function () { return app.db.connection("main", { mode: "read" }).table("items").delete(); });
        await expectReject("read-update", function () { return app.db.connection("main", { mode: "read" }).table("items").where({ id: "x" }).update({ name: "y" }); });
        await expectReject("read-create", function () { return app.db.connection("main", { mode: "read" }).table("items").create({ id: "x" }); });
        await app.db.exec("CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT)");
        return { sync: sync, term: term };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("validation.db");
    let dsn = format!("file:{}", db_path.display());
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 3000, "sqlite", &dsn)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/load"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    for label in ["exec", "create", "raw", "transaction"] {
        assert_eq!(
            body["results"][label],
            "rejected:database is only available after load",
            "{label}"
        );
    }
    assert!(
        !db_path.exists(),
        "load-stage database calls must not open or create the database file"
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/validation"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let sync = &body["sync"];
    assert!(sync["table"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["where-type"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["where-empty"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["where-mismatch"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["where-extra"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["where-arg-object"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["where-object-extra"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["where-object-bad-col"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["select-invalid"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["select-empty"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["order-empty"].as_str().unwrap().starts_with("Error:"), "{sync}");
    assert!(sync["order-type"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["limit-negative"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["limit-float"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["limit-string"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["offset-float"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert_eq!(sync["chainNew"], "new");
    assert_eq!(sync["handleName"], "main");
    assert_eq!(sync["handleMode"], "auto");
    assert_eq!(sync["frozen"], "frozen");
    assert_eq!(sync["cacheIdentity"], "same");
    assert_eq!(sync["readDistinct"], "distinct");
    assert_eq!(sync["connectionNull"], "same");
    assert_eq!(sync["connectionUndefined"], "same");
    assert_eq!(
        sync["factory-name-type"],
        "TypeError:database connection name must be a string"
    );
    assert_eq!(
        sync["factory-missing"],
        "Error:database connection not found"
    );
    assert!(sync["factory-mode"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["factory-option"].as_str().unwrap().starts_with("TypeError:"), "{sync}");
    assert!(sync["factory-options-type"].as_str().unwrap().starts_with("TypeError:"), "{sync}");

    let term = &body["term"];
    assert_eq!(term["update-no-where"], "rejected:update requires a where condition");
    assert_eq!(term["delete-no-where"], "rejected:delete requires a where condition");
    assert_eq!(term["create-empty-array"], "rejected:invalid database argument");
    assert_eq!(term["create-empty-row"], "rejected:invalid database argument");
    assert_eq!(term["create-nested"], "rejected:TypeError:unsupported database value");
    assert_eq!(term["create-non-object"], "rejected:TypeError:unsupported database value");
    assert_eq!(term["raw-non-scalar"], "rejected:TypeError:unsupported database value");
    assert_eq!(term["raw-empty"], "rejected:invalid database argument");
    assert_eq!(term["raw-non-string"], "rejected:TypeError:invalid database argument");
    assert_eq!(term["exec-non-scalar"], "rejected:TypeError:unsupported database value");
    assert_eq!(term["tx-non-function"], "rejected:TypeError:invalid database argument");
    assert_eq!(
        term["read-transaction"],
        "rejected:transaction is not supported on read-only connection"
    );
    assert_eq!(
        term["read-exec"],
        "rejected:read-only connection does not support write operations"
    );
    assert_eq!(
        term["read-delete"],
        "rejected:read-only connection does not support write operations"
    );
    assert_eq!(
        term["read-update"],
        "rejected:read-only connection does not support write operations"
    );
    assert_eq!(
        term["read-create"],
        "rejected:read-only connection does not support write operations"
    );
    for (label, value) in sync.as_object().unwrap() {
        let text = value.as_str().unwrap();
        assert!(!text.contains("bad-name"), "{label}: {text}");
        assert!(!text.contains("bad-col"), "{label}: {text}");
        assert!(!text.contains("bad col"), "{label}: {text}");
    }
    for (label, value) in term.as_object().unwrap() {
        let text = value.as_str().unwrap();
        assert!(
            text.starts_with("rejected:"),
            "{label} must reject via Promise, got {text}"
        );
        assert!(!text.contains("validation.db"), "{label}: {text}");
        assert!(!text.contains("DELETE FROM items"), "{label}: {text}");
    }
    runtime.shutdown();
}

#[tokio::test]
async fn transactions_commit_rollback_nested_and_closed() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var txInfo = {};
      var staleMessages = {};
      var staleTx = null;

      app.get("/api/setup", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS tx_items (id TEXT PRIMARY KEY, name TEXT)");
        return { ok: true };
      });

      app.get("/api/commit", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS tx_items (id TEXT PRIMARY KEY, name TEXT)");
        var value = await app.db.transaction(async function (tx) {
          txInfo.frozen = Object.isFrozen(tx);
          txInfo.keys = Object.keys(tx).sort();
          txInfo.hasTransaction = Object.prototype.hasOwnProperty.call(tx, "transaction") ||
            typeof tx.transaction !== "undefined";
          staleTx = tx;
          await tx.exec("INSERT INTO tx_items (id, name) VALUES (?, ?)", "c1", "from-exec");
          var inserted = await tx.table("tx_items").create({ id: "c2", name: "from-create" });
          var nestedMessage = "";
          try {
            await app.db.transaction(function () { return 1; });
          } catch (err) {
            nestedMessage = err && err.message ? err.message : String(err);
          }
          var rows = await tx.table("tx_items").order("id asc").find();
          var count = await tx.table("tx_items").count();
          var plucked = await tx.table("tx_items").order("id asc").pluck("id");
          var rawRows = await tx.raw("SELECT id FROM tx_items WHERE id = ?", "c1");
          return {
            marker: "callback-value",
            inserted: inserted,
            rows: rows,
            count: count,
            plucked: plucked,
            rawRows: rawRows,
            nestedMessage: nestedMessage
          };
        });
        async function staleCall(label, fn) {
          try {
            await fn();
            staleMessages[label] = "resolved";
          } catch (err) {
            staleMessages[label] = err && err.message ? err.message : String(err);
          }
        }
        await staleCall("find", function () { return staleTx.table("tx_items").find(); });
        await staleCall("raw", function () { return staleTx.raw("SELECT 1"); });
        await staleCall("exec", function () { return staleTx.exec("DELETE FROM tx_items"); });
        return { value: value, info: txInfo, stale: staleMessages };
      });

      app.get("/api/rollback-sync", async function () {
        var message = "";
        try {
          await app.db.transaction(function (tx) {
            tx.table("tx_items").create({ id: "r1", name: "sync-throw" });
            throw new Error("sync callback boom");
          });
        } catch (err) {
          message = err && err.message ? err.message : String(err);
        }
        return { message: message };
      });

      app.get("/api/rollback-async", async function () {
        var message = "";
        try {
          await app.db.transaction(async function (tx) {
            await tx.table("tx_items").create({ id: "r2", name: "async-reject" });
            throw new Error("async callback boom");
          });
        } catch (err) {
          message = err && err.message ? err.message : String(err);
        }
        return { message: message };
      });

      app.get("/api/rollback-nested-uncaught", async function () {
        var message = "";
        try {
          await app.db.transaction(async function (tx) {
            await tx.table("tx_items").create({ id: "r3", name: "nested-uncaught" });
            await app.db.transaction(function () { return 1; });
          });
        } catch (err) {
          message = err && err.message ? err.message : String(err);
        }
        return { message: message };
      });

      app.get("/api/atomic", async function () {
        var message = "";
        try {
          await app.db.table("tx_items").create([
            { id: "dup", name: "first" },
            { id: "dup", name: "second" }
          ]);
        } catch (err) {
          message = err && err.message ? err.message : String(err);
        }
        var rows = await app.db.table("tx_items").where({ id: "dup" }).find();
        return { message: message, rows: rows };
      });

      app.get("/api/tx-param", async function (ctx) {
        var id = ctx.query.id;
        var fail = ctx.query.fail === "1";
        try {
          var result = await app.db.transaction(async function (tx) {
            await tx.table("tx_items").create({ id: id, name: "concurrent" });
            var rows = await tx.table("tx_items").where({ id: id }).find();
            if (fail) {
              throw new Error("fail:" + id);
            }
            return rows;
          });
          return { ok: true, result: result };
        } catch (err) {
          return { ok: false, message: err && err.message ? err.message : String(err) };
        }
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("tx.db");
    let dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        db_path.display()
    );
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 3000, "sqlite", &dsn)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/setup"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/commit"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["info"]["frozen"], true);
    assert_eq!(
        body["info"]["keys"],
        serde_json::json!(["exec", "raw", "table"])
    );
    assert_eq!(body["info"]["hasTransaction"], false);
    assert_eq!(body["value"]["marker"], "callback-value");
    assert_eq!(body["value"]["inserted"], serde_json::json!({"rowsAffected": 1}));
    assert_eq!(body["value"]["count"], 2);
    assert_eq!(body["value"]["plucked"], serde_json::json!(["c1", "c2"]));
    assert_eq!(body["value"]["rawRows"], serde_json::json!([{"id": "c1"}]));
    assert_eq!(
        body["value"]["nestedMessage"],
        "nested transactions are not supported"
    );
    assert_eq!(
        body["value"]["rows"],
        serde_json::json!([
            {"id": "c1", "name": "from-exec"},
            {"id": "c2", "name": "from-create"}
        ])
    );
    for label in ["find", "raw", "exec"] {
        assert_eq!(body["stale"][label], "transaction is no longer active", "{label}");
    }
    assert_eq!(
        query_table_ids(&db_path, "tx_items").await,
        vec!["c1".to_string(), "c2".to_string()]
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/rollback-sync"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["message"], "sync callback boom");
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/rollback-async"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["message"], "async callback boom");
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/rollback-nested-uncaught"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["message"], "nested transactions are not supported");
    assert_eq!(
        query_table_ids(&db_path, "tx_items").await,
        vec!["c1".to_string(), "c2".to_string()]
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/atomic"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["message"], "database constraint violation");
    assert_eq!(body["rows"], serde_json::json!([]));

    let a = runtime.handle(get(runtime.as_ref(), "/api/tx-param?id=ca&fail=0"));
    let b = runtime.handle(get(runtime.as_ref(), "/api/tx-param?id=cb&fail=1"));
    let (a, b) = tokio::join!(a, b);
    let a: serde_json::Value = serde_json::from_slice(&a.unwrap().body).unwrap();
    let b: serde_json::Value = serde_json::from_slice(&b.unwrap().body).unwrap();
    assert_eq!(a["ok"], true);
    assert_eq!(a["result"][0]["id"], "ca");
    assert_eq!(b["ok"], false);
    assert_eq!(b["message"], "fail:cb");
    let ids = query_table_ids(&db_path, "tx_items").await;
    assert_eq!(
        ids,
        vec!["c1".to_string(), "c2".to_string(), "ca".to_string()]
    );
    runtime.shutdown();
}

#[tokio::test]
async fn limits_and_timeouts() {
    // 1) Result size limit (>16 MiB).
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/big", async function () {
        try {
          await app.db.raw("SELECT hex(zeroblob(9000000)) AS big");
          return { rejected: false, message: "" };
        } catch (err) {
          return { rejected: true, message: err && err.message ? err.message : String(err) };
        }
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let big_path = db_dir.path().join("big.db");
    let big_dsn = format!("file:{}", big_path.display());
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 5000, "sqlite", &big_dsn)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/big"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["rejected"], true);
    assert_eq!(body["message"], "database result exceeds limit");
    runtime.shutdown();

    // 2) 64 in-flight limit + recovery.
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/setup", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS lock_test (id TEXT)");
        return { ok: true };
      });
      app.get("/api/blocked", async function (ctx) {
        try {
          await app.db.exec("INSERT INTO lock_test (id) VALUES (?)", ctx.query.id);
          return { ok: true };
        } catch (err) {
          return { ok: false, message: err && err.message ? err.message : String(err) };
        }
      });
      app.get("/api/recover", async function () {
        await app.db.raw("SELECT 1");
        return { recovered: true };
      });
    "#,
    )
    .unwrap();
    let lock_dir = tempfile::tempdir().unwrap();
    let lock_path = lock_dir.path().join("lock.db");
    let lock_dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        lock_path.display()
    );
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 5000, "sqlite", &lock_dsn)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/setup"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let (_ext_db, mut ext_conn) = open_db(&lock_path).await;
    let ext_tx = ext_conn.transaction().await.unwrap();
    ext_tx
        .execute(
            "INSERT INTO lock_test (id) VALUES (?)",
            vec![SqlValue::Text("external".into())],
        )
        .await
        .unwrap();

    use futures_util::FutureExt;
    let (extra_tx, extra_rx) = tokio::sync::oneshot::channel::<Option<Vec<u8>>>();
    let mut futs: Vec<futures_util::future::BoxFuture<'static, Result<tessera_runtime::RuntimeResponse, tessera_runtime::RuntimeError>>> =
        Vec::new();
    for i in 0..64 {
        let rt = runtime.clone();
        let uri = format!("/api/blocked?id=req{i}");
        futs.push(
            async move { rt.handle(get(rt.as_ref(), &uri)).await }.boxed(),
        );
    }
    let rt65 = runtime.clone();
    futs.push(
        async move {
            let result = rt65
                .handle(get(rt65.as_ref(), "/api/blocked?id=overflow"))
                .await;
            let snapshot = result.as_ref().ok().map(|resp| resp.body.to_vec());
            let _ = extra_tx.send(snapshot);
            result
        }
        .boxed(),
    );
    let all = tokio::spawn(async move { futures_util::future::join_all(futs).await });
    let overflow = tokio::time::timeout(Duration::from_secs(3), extra_rx)
        .await
        .expect("65th request should reject promptly")
        .unwrap()
        .expect("65th request should return a response");
    let overflow_body: serde_json::Value = serde_json::from_slice(&overflow).unwrap();
    assert_eq!(overflow_body["ok"], false, "{overflow_body}");
    assert_eq!(
        overflow_body["message"],
        "too many concurrent database operations"
    );

    ext_tx.rollback().await.unwrap();
    drop(ext_conn);
    let results = tokio::time::timeout(Duration::from_secs(8), all)
        .await
        .expect("blocked requests should finish after lock release")
        .unwrap();
    assert_eq!(results.len(), 65);
    for (index, result) in results.iter().take(64).enumerate() {
        let resp = result.as_ref().unwrap();
        assert_eq!(resp.status, StatusCode::OK, "request {index}");
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["ok"], true, "request {index}: {body}");
    }
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/recover"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["recovered"], true);
    assert_eq!(query_count(&lock_path, "lock_test").await, 64);
    runtime.shutdown();

    // 3) Request timeout drops late DB completions and recovers slots.
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var late = "none";
      app.get("/api/setup", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS lock_test (id TEXT)");
        return { ok: true };
      });
      app.get("/api/timeout", function () {
        app.db.exec("INSERT INTO lock_test (id) VALUES (?)", "timeout-row").then(
          function () { late = "resolved"; },
          function () { late = "rejected"; }
        );
        return new Promise(function () {});
      });
      app.get("/api/probe", async function () {
        await app.db.raw("SELECT 1");
        return { late: late };
      });
    "#,
    )
    .unwrap();
    let timeout_dir = tempfile::tempdir().unwrap();
    let timeout_path = timeout_dir.path().join("timeout.db");
    let timeout_dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        timeout_path.display()
    );
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 150, "sqlite", &timeout_dsn)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/setup"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let (_ext_db, mut ext_conn) = open_db(&timeout_path).await;
    let ext_tx = ext_conn.transaction().await.unwrap();
    ext_tx
        .execute(
            "INSERT INTO lock_test (id) VALUES (?)",
            vec![SqlValue::Text("external".into())],
        )
        .await
        .unwrap();
    let started = Instant::now();
    let err = runtime
        .handle(get(runtime.as_ref(), "/api/timeout"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "request timeout must fire promptly: {:?}",
        started.elapsed()
    );
    ext_tx.rollback().await.unwrap();
    drop(ext_conn);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/probe"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(
        body["late"], "none",
        "late database completion must not run JS callbacks: {body}"
    );
    assert_eq!(query_count(&timeout_path, "lock_test").await, 0);
    runtime.shutdown();

    // 4) Transaction timeout rolls back and does not commit.
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/tx-timeout", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS tx_timeout (id TEXT PRIMARY KEY)");
        await app.db.transaction(async function (tx) {
          await tx.table("tx_timeout").create({ id: "ghost" });
          await new Promise(function () {});
        });
        return { ok: true };
      });
      app.get("/api/probe", async function () {
        var rows = await app.db.table("tx_timeout").find();
        return { rows: rows };
      });
      app.get("/api/recover", async function () {
        await app.db.transaction(async function (tx) {
          await tx.table("tx_timeout").create({ id: "recovered" });
        });
        return { ok: true };
      });
    "#,
    )
    .unwrap();
    let tx_dir = tempfile::tempdir().unwrap();
    let tx_path = tx_dir.path().join("tx_timeout.db");
    let tx_dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        tx_path.display()
    );
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 150, "sqlite", &tx_dsn)).unwrap();
    let err = runtime
        .handle(get(runtime.as_ref(), "/api/tx-timeout"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/probe"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["rows"], serde_json::json!([]));
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/recover"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        query_table_ids(&tx_path, "tx_timeout").await,
        vec!["recovered".to_string()]
    );
    runtime.shutdown();

    // 5) Timer DB timeout logs and continues scheduling.
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var ticks = 0;
      var okTicks = 0;
      var enabled = false;
      app.every(20, function () {
        if (!enabled) {
          return;
        }
        ticks += 1;
        var id = "tick-" + ticks;
        return app.db.exec("INSERT INTO timer_log (id) VALUES (?)", id).then(
          function () { okTicks += 1; },
          function () {}
        );
      });
      app.get("/api/setup", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS timer_log (id TEXT)");
        return { ok: true };
      });
      app.get("/api/enable", function () {
        enabled = true;
        return { ok: true };
      });
      app.get("/api/state", function () {
        return { ticks: ticks, okTicks: okTicks };
      });
    "#,
    )
    .unwrap();
    let timer_dir = tempfile::tempdir().unwrap();
    let timer_path = timer_dir.path().join("timer.db");
    let timer_dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        timer_path.display()
    );
    let runtime = spawn_js_runtime(cfg_with_db(site.path(), 120, "sqlite", &timer_dsn)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/setup"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let (_ext_db, mut ext_conn) = open_db(&timer_path).await;
    let ext_tx = ext_conn.transaction().await.unwrap();
    ext_tx
        .execute(
            "INSERT INTO timer_log (id) VALUES (?)",
            vec![SqlValue::Text("external".into())],
        )
        .await
        .unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/enable"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(280)).await;
    ext_tx.rollback().await.unwrap();
    drop(ext_conn);
    let mut final_state: Option<serde_json::Value> = None;
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let resp = runtime
            .handle(get(runtime.as_ref(), "/api/state"))
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        if body["okTicks"].as_u64().unwrap_or(0) >= 2 {
            final_state = Some(body);
            break;
        }
    }
    let state = final_state.expect("timer must recover and keep scheduling after DB timeout");
    assert!(state["ticks"].as_u64().unwrap() >= 3, "{state}");
    assert!(state["okTicks"].as_u64().unwrap() >= 2, "{state}");
    runtime.shutdown();
}
