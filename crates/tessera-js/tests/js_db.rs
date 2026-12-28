mod common;
use common::*;
use http::StatusCode;
use tessera_js::spawn_js_runtime;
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

async fn query_ids(path: &std::path::Path) -> Vec<String> {
    let (_db, conn) = open_db(path).await;
    let mut rows = conn
        .query("SELECT id FROM items ORDER BY id", ())
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        out.push(row.get_value(0).unwrap().as_text().unwrap().clone());
    }
    out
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
          del: typeof __tessera_native_db_delete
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
