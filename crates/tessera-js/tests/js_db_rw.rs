mod common;
use common::*;
use http::StatusCode;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tessera_js::{JsConfig, JsDatabaseConfig, spawn_js_runtime};
use tessera_runtime::RuntimeError;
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

async fn query_count(path: &Path, table: &str) -> i64 {
    let (_db, conn) = open_db(path).await;
    let mut rows = conn
        .query(format!("SELECT COUNT(*) FROM \"{table}\""), ())
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    *row.get_value(0).unwrap().as_integer().unwrap()
}

#[derive(Clone)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

static LOG_BUFFER: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
static LOG_GUARD: Mutex<()> = Mutex::new(());

fn init_logs() -> Arc<Mutex<Vec<u8>>> {
    LOG_BUFFER
        .get_or_init(|| {
            let buffer = Arc::new(Mutex::new(Vec::new()));
            let writer = SharedWriter(buffer.clone());
            let subscriber = tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
            buffer
        })
        .clone()
}

fn clear_logs(buffer: &Arc<Mutex<Vec<u8>>>) {
    buffer.lock().unwrap().clear();
}

fn logs_text(buffer: &Arc<Mutex<Vec<u8>>>) -> String {
    String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned()
}

#[tokio::test]
async fn read_replicas_round_robin_skip_failures_and_writes_stay_on_primary() {
    let db_dir = tempfile::tempdir().unwrap();
    let primary = db_dir.path().join("rw_primary.db");
    let read1 = db_dir.path().join("rw_read1.db");
    let read2 = db_dir.path().join("rw_read2.db");
    let missing = db_dir.path().join("missing").join("no_such_read.db");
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
    seed_db(
        &read2,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('read2')",
        ],
    )
    .await;

    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/read", async function () {
        var rows = await app.db.connection("main", { mode: "auto" }).raw(
          "SELECT source FROM marker"
        );
        return { source: rows[0].source };
      });

      app.get("/api/write-and-tx", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS writes (id TEXT PRIMARY KEY, v TEXT)");
        await app.db.table("writes").create({ id: "one", v: "auto" });
        await app.db.connection("main", { mode: "write" }).table("writes").create({ id: "two", v: "write" });
        var txOut = await app.db.transaction(async function (tx) {
          await tx.table("writes").create({ id: "three", v: "tx" });
          return await tx.table("writes").order("id asc").pluck("id");
        });
        var readReject = "";
        try {
          await app.db.connection("main", { mode: "read" }).exec("DELETE FROM writes");
        } catch (err) {
          readReject = err && err.message ? err.message : String(err);
        }
        var writeIds = await app.db.connection("main", { mode: "write" })
          .table("writes").order("id asc").pluck("id");
        return { txOut: txOut, readReject: readReject, writeIds: writeIds };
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
            vec![
                format!("file:{}", read1.display()),
                "file:?mode=ro".to_string(),
                format!("file:{}", missing.display()),
                format!("file:{}", read2.display()),
            ],
            true,
        )],
    ))
    .unwrap();

    let mut sources = Vec::new();
    for _ in 0..5 {
        let resp = runtime
            .handle(get(runtime.as_ref(), "/api/read"))
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK);
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        sources.push(body["source"].as_str().unwrap().to_string());
    }
    assert_eq!(
        sources,
        vec!["read1", "read2", "read2", "read2", "read1"],
        "round-robin must skip invalid/failing replicas in order"
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/write-and-tx"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["txOut"], serde_json::json!(["one", "three", "two"]));
    assert_eq!(
        body["readReject"],
        "read-only connection does not support write operations"
    );
    assert_eq!(
        body["writeIds"],
        serde_json::json!(["one", "three", "two"])
    );
    assert_eq!(
        query_text_column(&primary, "SELECT id FROM writes ORDER BY id").await,
        vec!["one", "three", "two"]
    );
    // Writes and transactions never touched the read replicas.
    let err = {
        let (_db, conn) = open_db(&read1).await;
        match conn.query("SELECT id FROM writes", ()).await {
            Ok(_) => panic!("writes must not touch read1"),
            Err(err) => err,
        }
    };
    assert!(err.to_string().contains("no such table"), "{err}");
    let err = {
        let (_db, conn) = open_db(&read2).await;
        match conn.query("SELECT id FROM writes", ()).await {
            Ok(_) => panic!("writes must not touch read2"),
            Err(err) => err,
        }
    };
    assert!(err.to_string().contains("no such table"), "{err}");
    runtime.shutdown();
}

#[tokio::test]
async fn read_replicas_fallback_primary_logs_safe_warning() {
    let _guard = LOG_GUARD.lock().unwrap_or_else(|err| err.into_inner());
    let logs = init_logs();
    clear_logs(&logs);

    let db_dir = tempfile::tempdir().unwrap();
    let primary = db_dir.path().join("fallback_primary.db");
    let missing = db_dir
        .path()
        .join("SECRET_MISSING_READ_DSN_MARKER")
        .join("missing.db");
    seed_db(
        &primary,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('primary-ROW_SECRET_MARKER')",
        ],
    )
    .await;

    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      app.get("/api/read", async function () {
        var read = app.db.connection("fallback", { mode: "read" });
        var rows = await read.raw(
          "SELECT source FROM marker WHERE source <> ?",
          "SECRET_PARAM_MARKER"
        );
        var writeReject = "";
        try {
          await read.exec("DELETE FROM marker");
        } catch (err) {
          writeReject = err && err.message ? err.message : String(err);
        }
        return { source: rows[0].source, writeReject: writeReject };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg_with_databases(
        site.path(),
        3000,
        vec![db_config(
            "fallback",
            &format!("file:{}", primary.display()),
            vec![
                "file:?mode=ro&SECRET_READ_DSN_MARKER=1".to_string(),
                format!("file:{}", missing.display()),
            ],
            true,
        )],
    ))
    .unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/read"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["source"], "primary-ROW_SECRET_MARKER");
    assert_eq!(
        body["writeReject"],
        "read-only connection does not support write operations"
    );

    let text = logs_text(&logs);
    assert!(
        text.contains("database read replica failed; falling back to primary"),
        "missing fallback warning in logs: {text}"
    );
    assert!(text.contains("site=demo"), "missing site field: {text}");
    assert!(
        text.contains("connection=fallback"),
        "missing connection field: {text}"
    );
    assert!(
        text.contains("driver=sqlite"),
        "missing driver field: {text}"
    );
    assert!(
        text.contains("error=connection") || text.contains("error=invalid_config"),
        "missing safe category: {text}"
    );
    assert!(text.contains("WARN"), "expected WARN level: {text}");
    for secret in [
        "SECRET_READ_DSN_MARKER",
        "SECRET_MISSING_READ_DSN_MARKER",
        "SECRET_PARAM_MARKER",
        "ROW_SECRET_MARKER",
        "SELECT source",
        "fallback_primary.db",
    ] {
        assert!(
            !text.contains(secret),
            "warning leaked secret marker {secret}: {text}"
        );
    }
    runtime.shutdown();
}

#[tokio::test]
async fn cancellation_during_read_stops_retry_and_avoids_fallback() {
    let _guard = LOG_GUARD.lock().unwrap_or_else(|err| err.into_inner());
    let logs = init_logs();
    clear_logs(&logs);

    let db_dir = tempfile::tempdir().unwrap();
    let primary = db_dir.path().join("cancel_primary.db");
    let read1 = db_dir.path().join("cancel_read1.db");
    let missing = db_dir.path().join("missing").join("cancel_missing.db");
    seed_db(
        &primary,
        &[
            "CREATE TABLE marker (source TEXT)",
            "INSERT INTO marker (source) VALUES ('primary')",
        ],
    )
    .await;
    seed_db(&read1, &["CREATE TABLE marker (source TEXT)"]).await;

    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var slowSql = "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 60000) SELECT abs(CASE WHEN x = 60000 THEN -9223372036854775808 ELSE x END) FROM cnt";
      app.get("/api/read", async function () {
        var rows = await app.db.connection("main", { mode: "auto" }).raw(slowSql);
        return { rows: rows };
      });
      app.get("/api/primary", async function () {
        var rows = await app.db.connection("main", { mode: "write" }).raw(
          "SELECT source FROM marker"
        );
        return { source: rows[0].source };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg_with_databases(
        site.path(),
        150,
        vec![db_config(
            "main",
            &format!(
                "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
                primary.display()
            ),
            vec![
                format!("file:{}", read1.display()),
                "file:?mode=ro".to_string(),
                format!("file:{}", missing.display()),
            ],
            true,
        )],
    ))
    .unwrap();

    // The first read replica runs a slow query that eventually errors
    // (integer overflow). Cancellation at the operation deadline must stop
    // the read retry loop before it reaches the later failing replicas or the
    // primary fallback.
    let started = Instant::now();
    let err = runtime
        .handle(get(runtime.as_ref(), "/api/read"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "operation timeout must fire promptly: {:?}",
        started.elapsed()
    );

    // Wait past the slow query duration; a leaked retry/fallback loop would
    // log the fallback WARN during this window.
    tokio::time::sleep(Duration::from_millis(1400)).await;
    let text = logs_text(&logs);
    assert!(
        !text.contains("falling back to primary") && !text.contains("connection=main"),
        "cancelled read must not retry/fallback or warn: {text}"
    );

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/primary"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["source"], "primary");
    runtime.shutdown();
}

#[tokio::test]
async fn event_loop_stays_responsive_while_database_write_is_blocked() {
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("wait.db");
    seed_db(&db_path, &["CREATE TABLE lock_test (id TEXT)"]).await;

    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var timerTicks = 0;
      app.every(20, function () { timerTicks += 1; });
      app.get("/api/blocked", async function () {
        await app.db.exec("INSERT INTO lock_test (id) VALUES (?)", "blocked");
        return { ok: true };
      });
      app.get("/api/fast", function () {
        return { fast: true, ticks: timerTicks };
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
                db_path.display()
            ),
            vec![],
            true,
        )],
    ))
    .unwrap();

    let (_ext_db, mut ext_conn) = open_db(&db_path).await;
    let ext_tx = ext_conn.transaction().await.unwrap();
    ext_tx
        .execute(
            "INSERT INTO lock_test (id) VALUES (?)",
            vec![SqlValue::Text("external".into())],
        )
        .await
        .unwrap();

    let blocked = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime
                .handle(get(runtime.as_ref(), "/api/blocked"))
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !blocked.is_finished(),
        "blocked write must still be waiting while lock is held"
    );

    let fast_started = Instant::now();
    let fast = runtime
        .handle(get(runtime.as_ref(), "/api/fast"))
        .await
        .unwrap();
    assert_eq!(fast.status, StatusCode::OK);
    assert!(
        fast_started.elapsed() < Duration::from_millis(500),
        "fast request must not wait for the blocked DB op: {:?}",
        fast_started.elapsed()
    );
    let body: serde_json::Value = serde_json::from_slice(&fast.body).unwrap();
    assert_eq!(body["fast"], true);
    assert!(
        body["ticks"].as_u64().unwrap_or(0) >= 1,
        "timer must keep ticking while DB op waits: {body}"
    );

    ext_tx.rollback().await.unwrap();
    drop(ext_conn);
    let blocked = tokio::time::timeout(Duration::from_secs(3), blocked)
        .await
        .expect("blocked request should finish after lock release")
        .unwrap()
        .unwrap();
    assert_eq!(blocked.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&blocked.body).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(query_count(&db_path, "lock_test").await, 1);
    runtime.shutdown();
}

#[tokio::test]
async fn transaction_waiting_on_timer_keeps_fast_requests_working() {
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("txgate.db");
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var txPending = false;
      var txDone = "pending";
      var gateTicks = 0;
      var gateResolver = null;
      app.every(20, function () {
        if (gateResolver !== null) {
          gateTicks += 1;
          if (gateTicks >= 15) {
            var fn = gateResolver;
            gateResolver = null;
            fn();
          }
        }
      });
      app.get("/api/tx-start", async function () {
        await app.db.exec("CREATE TABLE IF NOT EXISTS gate_items (id TEXT PRIMARY KEY)");
        await app.db.transaction(async function (tx) {
          txPending = true;
          await tx.table("gate_items").create({ id: "gated" });
          await new Promise(function (resolve) {
            gateTicks = 0;
            gateResolver = resolve;
          });
          txPending = false;
          return "done";
        });
        txDone = "committed";
        return { ok: true, txDone: txDone };
      });
      app.get("/api/fast", function () {
        return { fast: true, txPending: txPending, txDone: txDone, gateTicks: gateTicks };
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
                db_path.display()
            ),
            vec![],
            true,
        )],
    ))
    .unwrap();

    let tx_task = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            runtime
                .handle(get(runtime.as_ref(), "/api/tx-start"))
                .await
        }
    });

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let fast = runtime
            .handle(get(runtime.as_ref(), "/api/fast"))
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&fast.body).unwrap();
        if body["txPending"] == true {
            assert_eq!(body["txDone"], "pending");
            break;
        }
        assert!(Instant::now() < deadline, "transaction callback did not start");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let fast_started = Instant::now();
    let fast = runtime
        .handle(get(runtime.as_ref(), "/api/fast"))
        .await
        .unwrap();
    assert_eq!(fast.status, StatusCode::OK);
    assert!(
        fast_started.elapsed() < Duration::from_millis(300),
        "fast request blocked behind pending transaction: {:?}",
        fast_started.elapsed()
    );
    let body: serde_json::Value = serde_json::from_slice(&fast.body).unwrap();
    assert_eq!(body["txPending"], true, "{body}");
    assert_eq!(body["txDone"], "pending", "{body}");

    let tx_result = tokio::time::timeout(Duration::from_secs(3), tx_task)
        .await
        .expect("gated transaction should finish after timer releases it")
        .unwrap()
        .unwrap();
    assert_eq!(tx_result.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&tx_result.body).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["txDone"], "committed");
    assert_eq!(
        query_text_column(&db_path, "SELECT id FROM gate_items").await,
        vec!["gated".to_string()]
    );
    runtime.shutdown();
}

#[tokio::test]
async fn shutdown_cancels_inflight_transaction_without_commit() {
    let db_dir = tempfile::tempdir().unwrap();
    let db_path = db_dir.path().join("shutdown.db");
    seed_db(
        &db_path,
        &["CREATE TABLE shutdown_items (id TEXT PRIMARY KEY)"],
    )
    .await;
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.js"),
        r#"
      var started = false;
      app.get("/api/hang", async function () {
        await app.db.transaction(async function (tx) {
          await tx.table("shutdown_items").create({ id: "ghost" });
          started = true;
          await new Promise(function () {});
        });
        return { ok: true };
      });
      app.get("/api/status", function () {
        return { started: started };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg_with_databases(
        site.path(),
        5000,
        vec![db_config(
            "main",
            &format!(
                "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
                db_path.display()
            ),
            vec![],
            true,
        )],
    ))
    .unwrap();

    let hang = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.handle(get(runtime.as_ref(), "/api/hang")).await }
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let status = runtime
            .handle(get(runtime.as_ref(), "/api/status"))
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&status.body).unwrap();
        if body["started"] == true {
            break;
        }
        assert!(Instant::now() < deadline, "transaction did not start");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let shutdown_started = Instant::now();
    runtime.shutdown();
    let result = tokio::time::timeout(Duration::from_secs(1), hang)
        .await
        .expect("shutdown must cancel hanging transaction promptly")
        .unwrap();
    assert!(
        matches!(result, Err(RuntimeError::Unavailable(_))),
        "hanging transaction must be cancelled, got {result:?}"
    );
    assert!(
        shutdown_started.elapsed() < Duration::from_millis(900),
        "shutdown took too long: {:?}",
        shutdown_started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(query_count(&db_path, "shutdown_items").await, 0);
    runtime.shutdown();
}
