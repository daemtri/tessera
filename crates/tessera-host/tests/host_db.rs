use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;
use turso::{Builder, Value as SqlValue};

fn host_config(root: &Path, sites: PathBuf) -> tessera_host::HostConfig {
    tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        base_url: None,
        sites_root: sites,
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
        capabilities: Default::default(),
        acme_challenges: None,
        https_listen: None,
        tls_alpn_challenges: None,
    }
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

fn write_site(dir: &Path, toml: &str, entry: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("site.toml"), toml).unwrap();
    std::fs::write(dir.join("index.js"), entry).unwrap();
}

fn request(host: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("host", host)
        .body(Body::empty())
        .unwrap()
}

async fn get(app: &Router, host: &str, uri: &str) -> (StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(request(host, uri)).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 32 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, body)
}

async fn get_json(app: &Router, host: &str, uri: &str) -> (StatusCode, serde_json::Value) {
    let (status, body) = get(app, host, uri).await;
    let value = serde_json::from_slice(&body)
        .unwrap_or_else(|err| panic!("invalid json ({status}): {err}: {:?}", String::from_utf8_lossy(&body)));
    (status, value)
}

async fn wait_for_json<F>(app: &Router, host: &str, uri: &str, predicate: F) -> serde_json::Value
where
    F: Fn(&serde_json::Value) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let (status, body) = get_json(app, host, uri).await;
        if status == StatusCode::OK && predicate(&body) {
            return body;
        }
        if Instant::now() >= deadline {
            panic!("wait_for_json timed out for {uri}; last={status} {body}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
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
async fn site_toml_named_databases_pool_fields_and_read_replicas_reach_js_runtime() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let site_dir = sites.join("app");
    let db_dir = tempfile::tempdir().unwrap();
    let main_db = db_dir.path().join("main.db");
    let analytics_primary = db_dir.path().join("analytics_primary.db");
    let analytics_replica = db_dir.path().join("analytics_replica.db");
    seed_db(
        &analytics_primary,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('analytics-primary')",
        ],
    )
    .await;
    seed_db(
        &analytics_replica,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('analytics-replica')",
        ],
    )
    .await;

    let toml = format!(
        r#"
base_url = "https://app.example.com"
runtime_timeout = "5s"
[[domains]]
host = "app.example.com"

[databases.main]
driver = "sqlite"
dsn = {}
default = true
max_open_conns = 4
max_idle_conns = 2
conn_max_lifetime = "30m"
conn_max_idle_time = "5m"

[databases.analytics]
driver = "sqlite"
dsn = {}
read_dsns = [{}]
max_open_conns = 3
max_idle_conns = 1
conn_max_lifetime = "1h"
conn_max_idle_time = "10m"
"#,
        toml_string(&format!(
            "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
            main_db.display()
        )),
        toml_string(&format!("file:{}", analytics_primary.display())),
        toml_string(&format!("file:{}", analytics_replica.display())),
    );
    let entry = br#"
      app.get("/api/names", function () {
        var missing = "";
        try {
          app.db.connection("nope");
        } catch (err) {
          missing = err.message;
        }
        return {
          defaultName: app.db.connection().name,
          defaultMode: app.db.connection().mode,
          analyticsName: app.db.connection("analytics").name,
          analyticsMode: app.db.connection("analytics", { mode: "read" }).mode,
          missing: missing,
          frozen: Object.isFrozen(app.db) && Object.isFrozen(app.db.connection("analytics"))
        };
      });
      app.get("/api/analytics", async function () {
        var auto = await app.db.connection("analytics", { mode: "auto" })
          .raw("SELECT source FROM marker");
        var read = await app.db.connection("analytics", { mode: "read" })
          .raw("SELECT source FROM marker");
        var write = await app.db.connection("analytics", { mode: "write" })
          .raw("SELECT source FROM marker");
        return { auto: auto, read: read, write: write };
      });
      app.get("/api/main-write", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS main_items (id TEXT PRIMARY KEY, v TEXT)");
        await app.db.table("main_items").create({ id: "one", v: "host" });
        var rows = await app.db.connection("main", { mode: "write" })
          .table("main_items").find();
        return { rows: rows, defaultName: app.db.connection().name };
      });
    "#;
    write_site(&site_dir, &toml, entry);

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let (status, names) = get_json(&app, "app.example.com", "/api/names").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(names["defaultName"], "main");
    assert_eq!(names["defaultMode"], "auto");
    assert_eq!(names["analyticsName"], "analytics");
    assert_eq!(names["analyticsMode"], "read");
    assert_eq!(names["missing"], "database connection not found");
    assert_eq!(names["frozen"], true);

    let (status, analytics) = get_json(&app, "app.example.com", "/api/analytics").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        analytics["auto"],
        serde_json::json!([{"source": "analytics-replica"}])
    );
    assert_eq!(
        analytics["read"],
        serde_json::json!([{"source": "analytics-replica"}])
    );
    assert_eq!(
        analytics["write"],
        serde_json::json!([{"source": "analytics-primary"}])
    );

    let (status, main) = get_json(&app, "app.example.com", "/api/main-write").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(main["defaultName"], "main");
    assert_eq!(
        main["rows"],
        serde_json::json!([{"id": "one", "v": "host"}])
    );
    assert_eq!(
        query_text_column(&main_db, "SELECT id FROM main_items").await,
        vec!["one".to_string()]
    );
    host.shutdown();
}

#[tokio::test]
async fn reload_switches_database_config_while_old_transaction_drains_and_failed_reload_keeps_old_db()
{
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let site_dir = sites.join("app");
    let db_dir = tempfile::tempdir().unwrap();
    let db1 = db_dir.path().join("reload_db1.db");
    let db2 = db_dir.path().join("reload_db2.db");
    for (path, label) in [(&db1, "db1"), (&db2, "db2")] {
        seed_db(
            path,
            &[
                "CREATE TABLE marker (source TEXT)",
                "CREATE TABLE lock_guard (x TEXT)",
                &format!("INSERT INTO marker (source) VALUES ('{label}')"),
                "CREATE TABLE reload_items (id TEXT PRIMARY KEY, ver TEXT)",
            ],
        )
        .await;
    }
    let dsn1 = format!(
        "file:{}?_pragma=busy_timeout(10000)&_pragma=journal_mode(WAL)",
        db1.display()
    );
    let dsn2 = format!(
        "file:{}?_pragma=busy_timeout(10000)&_pragma=journal_mode(WAL)",
        db2.display()
    );
    let site_toml = |dsn: &str| {
        format!(
            r#"
base_url = "https://app.example.com"
runtime_timeout = "10s"
[[domains]]
host = "app.example.com"

[databases.main]
driver = "sqlite"
dsn = {}
default = true
max_open_conns = 4
max_idle_conns = 2
"#,
            toml_string(dsn)
        )
    };
    let entry = br#"
      var inTx = false;
      app.get("/api/source", async function () {
        var rows = await app.db.connection("main", { mode: "write" })
          .raw("SELECT source FROM marker");
        return { source: rows[0].source };
      });
      app.get("/api/tx-state", function () { return { inTx: inTx }; });
      app.get("/api/start-tx", async function () {
        var result = await app.db.transaction(async function (tx) {
          inTx = true;
          await tx.table("reload_items").create({ id: "old-tx", ver: "v1" });
          return "committed";
        });
        inTx = false;
        return { result: result };
      });
      app.get("/api/write-new", async function () {
        await app.db.table("reload_items").create({ id: "new-after-reload", ver: "v2" });
        return { ok: true };
      });
      app.get("/api/rows", async function () {
        var rows = await app.db.connection("main", { mode: "write" })
          .table("reload_items").order("id asc").pluck("id");
        return { rows: rows };
      });
    "#;
    write_site(&site_dir, &site_toml(&dsn1), entry);

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    let (status, source) = get_json(&app, "app.example.com", "/api/source").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(source["source"], "db1");

    // Hold a write lock on db1 so the in-flight transaction's insert waits.
    let (_lock_db, mut lock_conn) = open_db(&db1).await;
    let lock_tx = lock_conn.transaction().await.unwrap();
    lock_tx
        .execute(
            "INSERT INTO lock_guard (x) VALUES (?)",
            vec![SqlValue::Text("held".into())],
        )
        .await
        .unwrap();

    let old_app = app.clone();
    let old_request = tokio::spawn(async move {
        old_app
            .oneshot(request("app.example.com", "/api/start-tx"))
            .await
    });
    wait_for_json(&app, "app.example.com", "/api/tx-state", |body| {
        body["inTx"] == true
    })
    .await;
    assert!(
        !old_request.is_finished(),
        "old transaction must be waiting on the locked insert"
    );

    // Switch site.toml to db2 and wait for the reloaded runtime to serve.
    std::fs::write(site_dir.join("site.toml"), site_toml(&dsn2)).unwrap();
    wait_for_json(&app, "app.example.com", "/api/source", |body| {
        body["source"] == "db2"
    })
    .await;

    let (status, written) = get_json(&app, "app.example.com", "/api/write-new").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(written["ok"], true);
    let (status, rows) = get_json(&app, "app.example.com", "/api/rows").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows["rows"], serde_json::json!(["new-after-reload"]));
    assert!(
        !old_request.is_finished(),
        "old transaction should still be pending before lock release"
    );

    // Release the lock: the old runtime/transaction must finish on db1 even
    // though new requests already use db2.
    lock_tx.rollback().await.unwrap();
    drop(lock_conn);
    let old_result = tokio::time::timeout(Duration::from_secs(4), old_request)
        .await
        .expect("old in-flight transaction should complete after lock release")
        .unwrap()
        .unwrap();
    assert_eq!(old_result.status(), StatusCode::OK);
    let old_body: serde_json::Value =
        serde_json::from_slice(&axum::body::to_bytes(old_result.into_body(), 1 << 20).await.unwrap())
            .unwrap();
    assert_eq!(old_body["result"], "committed");
    assert_eq!(
        query_text_column(&db1, "SELECT id FROM reload_items ORDER BY id").await,
        vec!["old-tx".to_string()]
    );
    assert_eq!(
        query_text_column(&db2, "SELECT id FROM reload_items ORDER BY id").await,
        vec!["new-after-reload".to_string()]
    );

    // Failed reload (invalid config) keeps the current db2 runtime.
    let invalid_toml = site_toml(&dsn2).replace("driver = \"sqlite\"", "driver = \"bogus\"");
    std::fs::write(site_dir.join("site.toml"), invalid_toml).unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;
    let (status, source) = get_json(&app, "app.example.com", "/api/source").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(source["source"], "db2");
    let (status, rows) = get_json(&app, "app.example.com", "/api/rows").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rows["rows"], serde_json::json!(["new-after-reload"]));
    host.shutdown();
}

#[tokio::test]
async fn shutdown_cancels_hanging_database_transaction_and_closes_pools() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let site_dir = sites.join("app");
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("shutdown_host.db");
    seed_db(
        &db_path,
        &["CREATE TABLE hang_items (id TEXT PRIMARY KEY)"],
    )
    .await;
    let toml = format!(
        r#"
base_url = "https://app.example.com"
runtime_timeout = "10s"
[[domains]]
host = "app.example.com"

[databases.main]
driver = "sqlite"
dsn = {}
default = true
max_open_conns = 2
max_idle_conns = 1
"#,
        toml_string(&format!(
            "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
            db_path.display()
        ))
    );
    write_site(
        &site_dir,
        &toml,
        br#"
      var inTx = false;
      app.get("/api/hang", async function () {
        await app.db.transaction(async function (tx) {
          await tx.table("hang_items").create({ id: "ghost" });
          inTx = true;
          await new Promise(function () {});
        });
        return { ok: true };
      });
      app.get("/api/status", function () { return { inTx: inTx }; });
    "#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    let hang_app = app.clone();
    let hang = tokio::spawn(async move {
        hang_app
            .oneshot(request("app.example.com", "/api/hang"))
            .await
    });
    wait_for_json(&app, "app.example.com", "/api/status", |body| {
        body["inTx"] == true
    })
    .await;

    let shutdown_started = Instant::now();
    host.shutdown();
    let response = tokio::time::timeout(Duration::from_secs(2), hang)
        .await
        .expect("host shutdown must cancel hanging DB transaction promptly")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        shutdown_started.elapsed() < Duration::from_millis(1500),
        "shutdown took too long: {:?}",
        shutdown_started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        query_text_column(&db_path, "SELECT id FROM hang_items").await,
        Vec::<String>::new()
    );
    let (status, _) = get(&app, "app.example.com", "/api/status").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn shutdown_cancels_hanging_retired_runtime_database_transaction() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let site_dir = sites.join("app");
    let db_dir = tempfile::tempdir().unwrap();
    let db1 = db_dir.path().join("retired_db1.db");
    let db2 = db_dir.path().join("retired_db2.db");
    seed_db(
        &db1,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('db1')",
            "CREATE TABLE hang_items (id TEXT PRIMARY KEY)",
        ],
    )
    .await;
    seed_db(
        &db2,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('db2')",
        ],
    )
    .await;
    let site_toml = |dsn: &str| {
        format!(
            r#"
base_url = "https://app.example.com"
runtime_timeout = "10s"
[[domains]]
host = "app.example.com"

[databases.main]
driver = "sqlite"
dsn = {}
default = true
max_open_conns = 2
max_idle_conns = 1
"#,
            toml_string(dsn)
        )
    };
    write_site(
        &site_dir,
        &site_toml(&format!("file:{}", db1.display())),
        br#"
      var inTx = false;
      app.get("/api/source", async function () {
        var rows = await app.db.connection("main", { mode: "write" })
          .raw("SELECT source FROM marker");
        return { source: rows[0].source };
      });
      app.get("/api/hang", async function () {
        await app.db.transaction(async function (tx) {
          await tx.table("hang_items").create({ id: "ghost" });
          inTx = true;
          await new Promise(function () {});
        });
        return { ok: true };
      });
      app.get("/api/status", function () { return { inTx: inTx }; });
    "#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    let hang_app = app.clone();
    let hang = tokio::spawn(async move {
        hang_app
            .oneshot(request("app.example.com", "/api/hang"))
            .await
    });
    wait_for_json(&app, "app.example.com", "/api/status", |body| {
        body["inTx"] == true
    })
    .await;

    std::fs::write(
        site_dir.join("site.toml"),
        site_toml(&format!("file:{}", db2.display())),
    )
    .unwrap();
    wait_for_json(&app, "app.example.com", "/api/source", |body| {
        body["source"] == "db2"
    })
    .await;
    assert!(
        !hang.is_finished(),
        "retired runtime transaction should still be pending"
    );

    let shutdown_started = Instant::now();
    host.shutdown();
    let response = tokio::time::timeout(Duration::from_secs(2), hang)
        .await
        .expect("shutdown must cancel hanging retired DB transaction promptly")
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        shutdown_started.elapsed() < Duration::from_millis(1500),
        "shutdown took too long: {:?}",
        shutdown_started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        query_text_column(&db1, "SELECT id FROM hang_items").await,
        Vec::<String>::new()
    );
    let (status, _) = get(&app, "app.example.com", "/api/source").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}
