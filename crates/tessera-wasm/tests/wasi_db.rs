mod common;

use common::*;
use http::StatusCode;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tessera_db::DatabaseConfig;
use tessera_runtime::RuntimeError;

fn db_config(
    name: &str,
    dsn: &str,
    read_dsns: Vec<String>,
    default: bool,
) -> DatabaseConfig {
    DatabaseConfig {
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

fn cfg_with_dbs(
    dir: &Path,
    timeout_ms: u64,
    dbs: Vec<DatabaseConfig>,
) -> tessera_wasm::WasmConfig {
    let mut config = cfg(dir, timeout_ms);
    config.databases = dbs
        .into_iter()
        .map(|db| (db.name.clone(), db))
        .collect::<BTreeMap<_, _>>();
    config
}

async fn seed_db(path: &Path, statements: &[&str]) {
    let db = turso::Builder::new_local(path.to_str().unwrap())
        .build()
        .await
        .unwrap();
    let conn = db.connect().unwrap();
    for sql in statements {
        conn.execute(sql, ()).await.unwrap();
    }
}

async fn db_call(
    runtime: &std::sync::Arc<dyn tessera_runtime::SiteRuntime>,
    uri: &str,
    body: &str,
) -> String {
    let resp = runtime
        .handle(post(uri, body))
        .await
        .unwrap_or_else(|err| panic!("{uri}: {err:?}"));
    assert_eq!(resp.status, StatusCode::OK, "{uri}");
    String::from_utf8_lossy(&resp.body).into_owned()
}

fn assert_ok(body: &str, uri: &str) {
    assert_eq!(body, "ok", "{uri}");
}

async fn db_call_eventually(
    runtime: &std::sync::Arc<dyn tessera_runtime::SiteRuntime>,
    uri: &str,
    body: &str,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match runtime.handle(post(uri, body)).await {
            Ok(resp) => {
                assert_eq!(resp.status, StatusCode::OK, "{uri}");
                return String::from_utf8_lossy(&resp.body).into_owned();
            }
            Err(RuntimeError::Timeout) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(err) => panic!("{uri}: {err:?}"),
        }
    }
}

#[tokio::test]
async fn sqlite_crud_connections_modes_and_value_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let main_path = dir.path().join("main.db");
    let dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        main_path.display()
    );
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        2000,
        vec![db_config("main", &dsn, vec![], true)],
    ))
    .unwrap();

    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "open");
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, note TEXT, n INTEGER, score REAL)"
        )
        .await,
        "0"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main&p=text:a&p=text:alpha&p=int:7&p=float:1.5&p=null",
            "INSERT INTO items (id, name, n, score, note) VALUES (?, ?, ?, ?, ?)"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-query?slot=main&p=text:a",
            "SELECT id, name, n, score, note FROM items WHERE id = ?"
        )
        .await,
        "id=text:a,n=int:7,name=text:alpha,note=null,score=float:1.5"
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT 9007199254740992 AS big").await,
        "big=text:9007199254740992"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-query?slot=main",
            "SELECT CAST(X'FF61' AS BLOB) AS b"
        )
        .await,
        "b=text:\u{fffd}a"
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main&p=json:abc", "SELECT 1").await,
        "err:unsupported-value"
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main&p=float:NaN", "SELECT 1").await,
        "err:unsupported-value"
    );
    let invalid = db_call(
        &runtime,
        "/db-query?slot=main",
        "SELECT SECRET_MARKER_SQL FROM missing",
    )
    .await;
    assert_eq!(invalid, "err:operation-failed");
    assert!(!invalid.contains("SECRET_MARKER_SQL"));
    assert!(!invalid.contains(&main_path.display().to_string()));

    let settings = runtime.handle(get("/settings?key=main.dsn")).await.unwrap();
    let settings_body = String::from_utf8_lossy(&settings.body);
    assert!(
        !settings_body.contains("main.db") && !settings_body.contains("file:"),
        "{settings_body}"
    );

    // read/write modes
    assert_ok(
        &db_call(&runtime, "/db-open?slot=ro&name=main&mode=read", "").await,
        "open read",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=ro", "SELECT id FROM items").await,
        "id=text:a"
    );
    assert_eq!(
        db_call(&runtime, "/db-exec?slot=ro", "DELETE FROM items").await,
        "err:read-only-connection"
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=ro", "DELETE FROM items").await,
        "err:read-only-connection"
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=ro", "SELECT id FROM items").await,
        "id=text:a"
    );
    assert_eq!(
        db_call(&runtime, "/db-begin?slot=ro&tx=rotx", "").await,
        "err:read-only-transaction"
    );
    assert_ok(
        &db_call(&runtime, "/db-open?slot=rw&name=main&mode=write", "").await,
        "open write",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=rw", "SELECT id FROM items").await,
        "id=text:a"
    );
    runtime.shutdown();

    // named connections
    let other_path = dir.path().join("other.db");
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        2000,
        vec![
            db_config("main", &dsn, vec![], true),
            db_config(
                "other",
                &format!("file:{}", other_path.display()),
                vec![],
                false,
            ),
        ],
    ))
    .unwrap();
    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "open");
    assert_ok(
        &db_call(&runtime, "/db-open?slot=other&name=other", "").await,
        "open other",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=other",
            "CREATE TABLE items (id TEXT PRIMARY KEY)"
        )
        .await,
        "0"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=other&p=text:shared",
            "INSERT INTO items (id) VALUES (?)"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-query?slot=main&p=text:shared",
            "SELECT id FROM items WHERE id = ?"
        )
        .await,
        ""
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-query?slot=other&p=text:shared",
            "SELECT id FROM items WHERE id = ?"
        )
        .await,
        "id=text:shared"
    );
    assert_eq!(
        db_call(&runtime, "/db-open?slot=missing&name=missing", "").await,
        "err:not-found"
    );
    runtime.shutdown();

    // multiple connections without default
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        2000,
        vec![
            db_config("a", &dsn, vec![], false),
            db_config(
                "b",
                &format!("file:{}", other_path.display()),
                vec![],
                false,
            ),
        ],
    ))
    .unwrap();
    assert_eq!(
        db_call(&runtime, "/db-open?slot=main", "").await,
        "err:no-default-connection"
    );
    assert_ok(
        &db_call(&runtime, "/db-open?slot=a&name=a", "").await,
        "open named",
    );
    runtime.shutdown();
}

#[tokio::test]
async fn read_replicas_round_robin_and_fallback_primary() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let primary = dir.path().join("primary.db");
    let read1 = dir.path().join("read1.db");
    seed_db(
        &primary,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('primary')",
        ],
    )
    .await;
    seed_db(
        &read1,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('read1')",
        ],
    )
    .await;
    let primary_dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        primary.display()
    );
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        2000,
        vec![db_config(
            "main",
            &primary_dsn,
            vec![format!("file:{}", read1.display()), "file:?mode=ro".into()],
            true,
        )],
    ))
    .unwrap();
    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "open");
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT source FROM marker").await,
        "source=text:read1"
    );
    assert_ok(
        &db_call(&runtime, "/db-open?slot=write&name=main&mode=write", "").await,
        "open write",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=write", "SELECT source FROM marker").await,
        "source=text:primary"
    );
    runtime.shutdown();

    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        2000,
        vec![db_config(
            "main",
            &primary_dsn,
            vec!["file:?mode=ro".into()],
            true,
        )],
    ))
    .unwrap();
    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "open");
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT source FROM marker").await,
        "source=text:primary"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn transactions_lifecycle_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let path = dir.path().join("tx.db");
    let dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        path.display()
    );
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        2000,
        vec![db_config("main", &dsn, vec![], true)],
    ))
    .unwrap();
    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "open");
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "CREATE TABLE items (id TEXT PRIMARY KEY)"
        )
        .await,
        "0"
    );

    // commit
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx1", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx1&p=text:a",
            "INSERT INTO items (id) VALUES (?)"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(&runtime, "/db-tx-query?tx=tx1", "SELECT id FROM items").await,
        "id=text:a"
    );
    assert_ok(
        &db_call(&runtime, "/db-tx-commit?tx=tx1", "").await,
        "commit",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        "id=text:a"
    );
    assert_eq!(
        db_call(&runtime, "/db-tx-query?tx=tx1", "SELECT id FROM items").await,
        "err:transaction-closed"
    );
    assert_eq!(
        db_call(&runtime, "/db-tx-commit?tx=tx1", "").await,
        "err:transaction-closed"
    );

    // rollback
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx2", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx2",
            "INSERT INTO items (id) VALUES ('b')"
        )
        .await,
        "1"
    );
    assert_ok(
        &db_call(&runtime, "/db-tx-rollback?tx=tx2", "").await,
        "rollback",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        "id=text:a"
    );

    // drop rolls back asynchronously
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx3", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx3",
            "INSERT INTO items (id) VALUES ('c')"
        )
        .await,
        "1"
    );
    assert_ok(
        &db_call(&runtime, "/db-tx-drop?tx=tx3", "").await,
        "drop",
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let rows = db_call(&runtime, "/db-query?slot=main", "SELECT id FROM items").await;
        if rows == "id=text:a" {
            break;
        }
        assert!(Instant::now() < deadline, "drop rollback pending: {rows}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "INSERT INTO items (id) VALUES ('probe_drop')"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "DELETE FROM items WHERE id = 'probe_drop'"
        )
        .await,
        "1"
    );

    // nested transaction rejected
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx4", "").await,
        "begin",
    );
    assert_eq!(
        db_call(&runtime, "/db-begin?slot=main&tx=nested", "").await,
        "err:nested-transaction"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx4",
            "INSERT INTO items (id) VALUES ('d')"
        )
        .await,
        "1"
    );
    assert_ok(
        &db_call(&runtime, "/db-tx-rollback?tx=tx4", "").await,
        "rollback",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        "id=text:a"
    );

    // error inside transaction keeps it active
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx5", "").await,
        "begin",
    );
    assert_eq!(
        db_call(&runtime, "/db-tx-exec?tx=tx5", "NOT VALID SQL").await,
        "err:operation-failed"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx5",
            "INSERT INTO items (id) VALUES ('e')"
        )
        .await,
        "1"
    );
    assert_ok(
        &db_call(&runtime, "/db-tx-rollback?tx=tx5", "").await,
        "rollback",
    );

    // transaction spans requests
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx6", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx6",
            "INSERT INTO items (id) VALUES ('f')"
        )
        .await,
        "1"
    );
    assert_ok(
        &db_call(&runtime, "/db-tx-commit?tx=tx6", "").await,
        "commit",
    );
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        "id=text:a\nid=text:f"
    );

    // trap rolls back uncommitted transaction
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx_trap", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx_trap",
            "INSERT INTO items (id) VALUES ('ghost')"
        )
        .await,
        "1"
    );
    let err = runtime.handle(get("/trap")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)), "{err:?}");
    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "reopen");
    assert_eq!(
        db_call(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        "id=text:a\nid=text:f"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "INSERT INTO items (id) VALUES ('probe_trap')"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "DELETE FROM items WHERE id = 'probe_trap'"
        )
        .await,
        "1"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn timeout_cancels_inflight_db_work_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let path = dir.path().join("timeout.db");
    let dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        path.display()
    );
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg_with_dbs(
        &site,
        150,
        vec![db_config("main", &dsn, vec![], true)],
    ))
    .unwrap();
    assert_ok(&db_call(&runtime, "/db-open?slot=main", "").await, "open");
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "CREATE TABLE items (id TEXT PRIMARY KEY)"
        )
        .await,
        "0"
    );

    let slow_sql = "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 60000) SELECT abs(CASE WHEN x = 60000 THEN -9223372036854775808 ELSE x END) FROM cnt";
    let started = Instant::now();
    let err = runtime
        .handle(post("/db-query?slot=main", slow_sql))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "elapsed: {:?}",
        started.elapsed()
    );
    assert_ok(
        &db_call_eventually(&runtime, "/db-open?slot=main", "").await,
        "reopen",
    );
    assert_eq!(
        db_call_eventually(&runtime, "/db-query?slot=main", "SELECT 1 AS ok").await,
        "ok=int:1"
    );

    // timeout while a transaction is open rolls it back and releases the lock
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx_timeout", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx_timeout",
            "INSERT INTO items (id) VALUES ('ghost_timeout')"
        )
        .await,
        "1"
    );
    let err = runtime.handle(get("/hang")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert_ok(
        &db_call_eventually(&runtime, "/db-open?slot=main", "").await,
        "reopen",
    );
    assert_eq!(
        db_call_eventually(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        ""
    );
    assert_eq!(
        db_call_eventually(
            &runtime,
            "/db-exec?slot=main",
            "INSERT INTO items (id) VALUES ('probe_timeout')"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call_eventually(
            &runtime,
            "/db-exec?slot=main",
            "DELETE FROM items WHERE id = 'probe_timeout'"
        )
        .await,
        "1"
    );

    // timeout during a transaction query closes the transaction and rolls back
    assert_ok(
        &db_call(&runtime, "/db-begin?slot=main&tx=tx_slow", "").await,
        "begin",
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-tx-exec?tx=tx_slow",
            "INSERT INTO items (id) VALUES ('ghost_slow')"
        )
        .await,
        "1"
    );
    let started = Instant::now();
    let err = runtime
        .handle(post("/db-tx-query?tx=tx_slow", slow_sql))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "elapsed: {:?}",
        started.elapsed()
    );
    assert_ok(
        &db_call_eventually(&runtime, "/db-open?slot=main", "").await,
        "reopen",
    );
    assert_eq!(
        db_call_eventually(&runtime, "/db-query?slot=main", "SELECT id FROM items").await,
        ""
    );
    assert_eq!(
        db_call_eventually(
            &runtime,
            "/db-exec?slot=main",
            "INSERT INTO items (id) VALUES ('probe_slow')"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call_eventually(
            &runtime,
            "/db-exec?slot=main",
            "DELETE FROM items WHERE id = 'probe_slow'"
        )
        .await,
        "1"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn instances_are_isolated_and_unconfigured_reports_errors() {
    let dir = tempfile::tempdir().unwrap();
    let site_a = dir.path().join("site-a");
    let site_b = dir.path().join("site-b");
    write_fixture(&site_a);
    write_fixture(&site_b);
    let path_a = dir.path().join("a.db");
    let path_b = dir.path().join("b.db");
    let mut cfg_a = cfg_with_dbs(
        &site_a,
        2000,
        vec![db_config("main", &format!("file:{}", path_a.display()), vec![], true)],
    );
    cfg_a.site_id = "wasm-a".into();
    let mut cfg_b = cfg_with_dbs(
        &site_b,
        2000,
        vec![db_config("main", &format!("file:{}", path_b.display()), vec![], true)],
    );
    cfg_b.site_id = "wasm-b".into();
    let rt_a = tessera_wasm::spawn_wasm_runtime(cfg_a).unwrap();
    let rt_b = tessera_wasm::spawn_wasm_runtime(cfg_b).unwrap();

    for rt in [&rt_a, &rt_b] {
        assert_ok(&db_call(rt, "/db-open?slot=main", "").await, "open");
        assert_eq!(
            db_call(
                rt,
                "/db-exec?slot=main",
                "CREATE TABLE kv (id TEXT PRIMARY KEY, value TEXT)"
            )
            .await,
            "0"
        );
    }
    assert_eq!(
        db_call(
            &rt_a,
            "/db-exec?slot=main&p=text:shared&p=text:a",
            "INSERT INTO kv (id, value) VALUES (?, ?)"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &rt_b,
            "/db-query?slot=main&p=text:shared",
            "SELECT value FROM kv WHERE id = ?"
        )
        .await,
        ""
    );
    assert_eq!(
        db_call(
            &rt_b,
            "/db-exec?slot=main&p=text:shared&p=text:b",
            "INSERT INTO kv (id, value) VALUES (?, ?)"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &rt_a,
            "/db-query?slot=main&p=text:shared",
            "SELECT value FROM kv WHERE id = ?"
        )
        .await,
        "value=text:a"
    );
    assert_eq!(
        db_call(
            &rt_b,
            "/db-query?slot=main&p=text:shared",
            "SELECT value FROM kv WHERE id = ?"
        )
        .await,
        "value=text:b"
    );
    rt_a.shutdown();
    rt_b.shutdown();

    let site = dir.path().join("site-empty");
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 2000)).unwrap();
    assert_eq!(
        db_call(&runtime, "/db-open?slot=main", "").await,
        "err:no-default-connection"
    );
    assert_eq!(
        db_call(&runtime, "/db-open?slot=x&name=x", "").await,
        "err:not-found"
    );
    runtime.shutdown();
}
