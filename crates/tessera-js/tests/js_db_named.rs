mod common;
use common::*;
use http::StatusCode;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tessera_js::{JsConfig, JsDatabaseConfig, spawn_js_runtime};
use turso::{Builder, Value as SqlValue};

fn db_config(
    name: &str,
    dsn: &str,
    read_dsns: Vec<String>,
    default: bool,
) -> JsDatabaseConfig {
    JsDatabaseConfig {
        name: name.into(),
        driver: "sqlite".into(),
        dsn: dsn.into(),
        read_dsns,
        default,
        max_open_conns: 4,
        max_idle_conns: 2,
        conn_max_lifetime: Duration::from_secs(30 * 60),
        conn_max_idle_time: Duration::from_secs(5 * 60),
    }
}

fn cfg_with_databases(dir: &Path, timeout_ms: u64, dbs: Vec<JsDatabaseConfig>) -> JsConfig {
    let mut config = cfg(dir, timeout_ms);
    let mut map = BTreeMap::new();
    for db in dbs {
        map.insert(db.name.clone(), db);
    }
    config.databases = map;
    config
}

async fn open_db(path: &Path) -> (turso::Database, turso::Connection) {
    let db = Builder::new_local(path.to_str().unwrap())
        .build()
        .await
        .unwrap();
    let conn = db.connect().unwrap();
    (db, conn)
}

async fn seed_db(path: &Path, statements: &[&str]) {
    let (_db, conn) = open_db(path).await;
    for sql in statements {
        conn.execute(sql, ()).await.unwrap();
    }
}

async fn query_text_column(path: &Path, sql: &str) -> Vec<String> {
    let (_db, conn) = open_db(path).await;
    let mut rows = conn.query(sql, ()).await.unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let value = row.get_value(0).unwrap();
        out.push(match value {
            SqlValue::Text(text) => text.clone(),
            SqlValue::Integer(integer) => integer.to_string(),
            SqlValue::Null => "null".to_string(),
            other => format!("{other:?}"),
        });
    }
    out
}

#[tokio::test]
async fn named_connections_are_independent_and_default_selection_works() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/init", async function () {
        await app.db.connection("a").exec("CREATE TABLE IF NOT EXISTS kv (id TEXT PRIMARY KEY, value TEXT)");
        await app.db.connection("b").exec("CREATE TABLE IF NOT EXISTS kv (id TEXT PRIMARY KEY, value TEXT)");
        await app.db.connection("a").table("kv").create([
          { id: "shared", value: "from-a" },
          { id: "only-a", value: "a2" }
        ]);
        await app.db.connection("b").table("kv").create([
          { id: "shared", value: "from-b" }
        ]);
        return { ok: true };
      });

      app.get("/api/mutate", async function () {
        await app.db.connection("a").table("kv").where({ id: "shared" }).delete();
        await app.db.connection("b").table("kv").where({ id: "shared" }).update({ value: "updated-b" });
        await app.db.connection("b").table("kv").create({ id: "only-b", value: "b2" });
        return { ok: true };
      });

      app.get("/api/read", async function () {
        return {
          a: await app.db.connection("a").table("kv").order("id asc").find(),
          b: await app.db.connection("b").table("kv").order("id asc").find(),
          default: await app.db.connection().table("kv").order("id asc").find(),
          nullDefault: await app.db.connection(null).table("kv").order("id asc").find(),
          shortcut: await app.db.table("kv").order("id asc").find()
        };
      });

      app.get("/api/handles", function () {
        var h1 = app.db.connection("a");
        var h2 = app.db.connection("a", { mode: "auto" });
        var h3 = app.db.connection("a", { mode: "read" });
        var h4 = app.db.connection("a", { mode: "write" });
        var h5 = app.db.connection("a", null);
        var d1 = app.db.connection();
        return {
          autoSame: h1 === h2 && h1 === h5 && h1 === d1,
          modesDistinct: h3 !== h1 && h4 !== h1 && h3 !== h4,
          readSame: h3 === app.db.connection("a", { mode: "read" }),
          writeSame: h4 === app.db.connection("a", { mode: "write" }),
          frozen: Object.isFrozen(h1) && Object.isFrozen(h3) && Object.isFrozen(h4) &&
            Object.isFrozen(app.db),
          names: [h1.name, h3.name, h4.name],
          modes: [h1.mode, h3.mode, h4.mode]
        };
      });

      app.get("/api/errors", function () {
        function syncErr(fn) {
          try {
            fn();
            return "resolved";
          } catch (err) {
            return (err instanceof TypeError ? "TypeError:" : "Error:") +
              (err && err.message ? err.message : String(err));
          }
        }
        return {
          missing: syncErr(function () { app.db.connection("missing"); }),
          nameType: syncErr(function () { app.db.connection(123); }),
          modeBad: syncErr(function () { app.db.connection("a", { mode: "bad" }); }),
          extraOption: syncErr(function () { app.db.connection("a", { extra: true }); }),
          optionsType: syncErr(function () { app.db.connection("a", "read"); })
        };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let path_a = db_dir.path().join("a.db");
    let path_b = db_dir.path().join("b.db");
    let runtime = spawn_js_runtime(cfg_with_databases(
        site.path(),
        3000,
        vec![
            db_config("a", &format!("file:{}", path_a.display()), vec![], true),
            db_config("b", &format!("file:{}", path_b.display()), vec![], false),
        ],
    ))
    .unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/init"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/read"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let a_rows = serde_json::json!([
        {"id": "only-a", "value": "a2"},
        {"id": "shared", "value": "from-a"}
    ]);
    let b_rows = serde_json::json!([{"id": "shared", "value": "from-b"}]);
    assert_eq!(body["a"], a_rows);
    assert_eq!(body["default"], a_rows);
    assert_eq!(body["nullDefault"], a_rows);
    assert_eq!(body["shortcut"], a_rows);
    assert_eq!(body["b"], b_rows);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/handles"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["autoSame"], true, "{body}");
    assert_eq!(body["modesDistinct"], true, "{body}");
    assert_eq!(body["readSame"], true, "{body}");
    assert_eq!(body["writeSame"], true, "{body}");
    assert_eq!(body["frozen"], true, "{body}");
    assert_eq!(body["names"], serde_json::json!(["a", "a", "a"]));
    assert_eq!(body["modes"], serde_json::json!(["auto", "read", "write"]));

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/mutate"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/read"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["a"], serde_json::json!([{"id": "only-a", "value": "a2"}]));
    assert_eq!(
        body["b"],
        serde_json::json!([
            {"id": "only-b", "value": "b2"},
            {"id": "shared", "value": "updated-b"}
        ])
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/errors"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["missing"], "Error:database connection not found");
    assert_eq!(
        body["nameType"],
        "TypeError:database connection name must be a string"
    );
    assert!(
        body["modeBad"].as_str().unwrap().starts_with("TypeError:"),
        "{body}"
    );
    assert!(
        body["extraOption"].as_str().unwrap().starts_with("TypeError:"),
        "{body}"
    );
    assert!(
        body["optionsType"].as_str().unwrap().starts_with("TypeError:"),
        "{body}"
    );
    assert_eq!(
        query_text_column(&path_a, "SELECT value FROM kv ORDER BY id").await,
        vec!["a2".to_string()]
    );
    assert_eq!(
        query_text_column(&path_b, "SELECT value FROM kv ORDER BY id").await,
        vec!["b2".to_string(), "updated-b".to_string()]
    );
    runtime.shutdown();
}

#[tokio::test]
async fn multiple_connections_without_default_require_explicit_name() {
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/check", async function () {
        var errors = {};
        function syncErr(label, fn) {
          try {
            fn();
            errors[label] = "resolved";
          } catch (err) {
            errors[label] = (err instanceof TypeError ? "TypeError:" : "Error:") +
              (err && err.message ? err.message : String(err));
          }
        }
        syncErr("table", function () { app.db.table("x"); });
        syncErr("raw", function () { app.db.raw("SELECT 1"); });
        syncErr("exec", function () { app.db.exec("SELECT 1"); });
        syncErr("transaction", function () { app.db.transaction(function () {}); });
        syncErr("connection", function () { app.db.connection(); });
        syncErr("null", function () { app.db.connection(null); });
        syncErr("missing", function () { app.db.connection("missing"); });

        await app.db.connection("a").exec("CREATE TABLE IF NOT EXISTS t (id TEXT PRIMARY KEY)");
        await app.db.connection("b").exec("CREATE TABLE IF NOT EXISTS t (id TEXT PRIMARY KEY)");
        await app.db.connection("a").table("t").create({ id: "from-a" });
        await app.db.connection("b").table("t").create({ id: "from-b" });
        var a = await app.db.connection("a").table("t").pluck("id");
        var b = await app.db.connection("b").table("t").pluck("id");
        var write = await app.db.connection("a", { mode: "write" }).table("t").pluck("id");
        return { errors: errors, a: a, b: b, write: write, frozen: Object.isFrozen(app.db) };
      });
    "#,
    )
    .unwrap();
    let db_dir = tempfile::tempdir().unwrap();
    let path_a = db_dir.path().join("a.db");
    let path_b = db_dir.path().join("b.db");
    let runtime = spawn_js_runtime(cfg_with_databases(
        site.path(),
        3000,
        vec![
            db_config("a", &format!("file:{}", path_a.display()), vec![], false),
            db_config("b", &format!("file:{}", path_b.display()), vec![], false),
        ],
    ))
    .unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/check"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let errors = &body["errors"];
    for label in ["table", "raw", "exec", "transaction", "connection", "null"] {
        assert_eq!(
            errors[label], "Error:default database connection is not configured",
            "{label}"
        );
    }
    assert_eq!(errors["missing"], "Error:database connection not found");
    assert_eq!(body["a"], serde_json::json!(["from-a"]));
    assert_eq!(body["b"], serde_json::json!(["from-b"]));
    assert_eq!(body["write"], serde_json::json!(["from-a"]));
    assert_eq!(body["frozen"], true);
    runtime.shutdown();
}

#[tokio::test]
async fn modes_control_read_write_routing_and_read_rejects_writes() {
    let db_dir = tempfile::tempdir().unwrap();
    let primary = db_dir.path().join("primary.db");
    let replica = db_dir.path().join("replica.db");
    seed_db(
        &primary,
        &[
            "CREATE TABLE items (id TEXT PRIMARY KEY, source TEXT)",
            "INSERT INTO items (id, source) VALUES ('a', 'primary')",
            "INSERT INTO items (id, source) VALUES ('p', 'primary')",
        ],
    )
    .await;
    seed_db(
        &replica,
        &[
            "CREATE TABLE items (id TEXT PRIMARY KEY, source TEXT)",
            "INSERT INTO items (id, source) VALUES ('a', 'replica')",
            "INSERT INTO items (id, source) VALUES ('r', 'replica')",
        ],
    )
    .await;

    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/check", async function () {
        var auto = app.db.connection("main", { mode: "auto" });
        var read = app.db.connection("main", { mode: "read" });
        var write = app.db.connection("main", { mode: "write" });
        var autoRows = await auto.table("items").order("id asc").find();
        var writeRows = await write.table("items").order("id asc").find();
        var readRows = await read.table("items").order("id asc").find();
        var autoRaw = await auto.raw("SELECT id FROM items ORDER BY id");
        var readRaw = await read.raw("SELECT id FROM items ORDER BY id");
        var writeRaw = await write.raw("SELECT id FROM items ORDER BY id");
        await write.table("items").create({ id: "new", source: "write-handle" });
        var autoAfter = await auto.table("items").order("id asc").pluck("id");
        var writeAfter = await write.table("items").order("id asc").pluck("id");
        var errors = {};
        async function expectReject(label, fn) {
          try {
            await fn();
            errors[label] = "resolved";
          } catch (err) {
            errors[label] = String(err && err.message ? err.message : err);
          }
        }
        await expectReject("read-create", function () {
          return read.table("items").create({ id: "x", source: "x" });
        });
        await expectReject("read-update", function () {
          return read.table("items").where({ id: "a" }).update({ source: "x" });
        });
        await expectReject("read-delete", function () {
          return read.table("items").where({ id: "a" }).delete();
        });
        await expectReject("read-multi-create", function () {
          return read.table("items").create([{ id: "x", source: "x" }, { id: "y", source: "y" }]);
        });
        await expectReject("read-exec", function () {
          return read.exec("DELETE FROM items");
        });
        await expectReject("read-transaction", function () {
          return read.transaction(function () {});
        });
        return {
          autoRows: autoRows,
          writeRows: writeRows,
          readRows: readRows,
          autoRaw: autoRaw,
          readRaw: readRaw,
          writeRaw: writeRaw,
          autoAfter: autoAfter,
          writeAfter: writeAfter,
          errors: errors
        };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg_with_databases(
        site.path(),
        3000,
        vec![db_config(
            "main",
            &format!(
                "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
                primary.display()
            ),
            vec![format!("file:{}", replica.display())],
            true,
        )],
    ))
    .unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/check"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    let replica_rows = serde_json::json!([
        {"id": "a", "source": "replica"},
        {"id": "r", "source": "replica"}
    ]);
    let primary_rows = serde_json::json!([
        {"id": "a", "source": "primary"},
        {"id": "p", "source": "primary"}
    ]);
    assert_eq!(body["autoRows"], replica_rows, "{body}");
    assert_eq!(body["readRows"], replica_rows, "{body}");
    assert_eq!(body["writeRows"], primary_rows, "{body}");
    assert_eq!(body["autoRaw"], serde_json::json!([{"id": "a"}, {"id": "r"}]));
    assert_eq!(body["readRaw"], serde_json::json!([{"id": "a"}, {"id": "r"}]));
    assert_eq!(body["writeRaw"], serde_json::json!([{"id": "a"}, {"id": "p"}]));
    assert_eq!(body["autoAfter"], serde_json::json!(["a", "r"]));
    assert_eq!(body["writeAfter"], serde_json::json!(["a", "new", "p"]));
    let errors = &body["errors"];
    for label in [
        "read-create",
        "read-update",
        "read-delete",
        "read-multi-create",
        "read-exec",
    ] {
        assert_eq!(
            errors[label], "read-only connection does not support write operations",
            "{label}"
        );
    }
    assert_eq!(
        errors["read-transaction"],
        "transaction is not supported on read-only connection"
    );
    assert_eq!(
        query_text_column(&primary, "SELECT id FROM items ORDER BY id").await,
        vec!["a", "new", "p"]
    );
    assert_eq!(
        query_text_column(&replica, "SELECT id FROM items ORDER BY id").await,
        vec!["a", "r"]
    );
    runtime.shutdown();
}
