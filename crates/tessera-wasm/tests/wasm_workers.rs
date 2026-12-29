mod common;

use common::*;
use http::StatusCode;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tessera_db::DatabaseConfig;
use tessera_runtime::{RuntimeError, SiteRuntime};

fn workers_cfg(dir: &Path, timeout_ms: u64, workers: usize) -> tessera_wasm::WasmConfig {
    let mut config = cfg(dir, timeout_ms);
    config.wasm.workers = workers;
    config
}

fn sqlite_config(path: &Path) -> DatabaseConfig {
    let dsn = format!(
        "file:{}?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)",
        path.display()
    );
    DatabaseConfig {
        name: "main".into(),
        driver: "sqlite".into(),
        dsn,
        read_dsns: vec![],
        default: true,
        max_open_conns: 4,
        max_idle_conns: 2,
        conn_max_lifetime: Duration::from_secs(30 * 60),
        conn_max_idle_time: Duration::from_secs(5 * 60),
    }
}

fn workers_cfg_with_db(
    dir: &Path,
    timeout_ms: u64,
    workers: usize,
    db_path: &Path,
) -> tessera_wasm::WasmConfig {
    let mut config = workers_cfg(dir, timeout_ms, workers);
    let db = sqlite_config(db_path);
    config.databases = BTreeMap::from([(db.name.clone(), db)]);
    config
}

async fn body(runtime: &Arc<dyn SiteRuntime>, uri: &str) -> String {
    let resp = runtime
        .handle(get(uri))
        .await
        .unwrap_or_else(|err| panic!("{uri}: {err:?}"));
    assert_eq!(resp.status, StatusCode::OK, "{uri}");
    String::from_utf8_lossy(&resp.body).into_owned()
}

async fn db_call(runtime: &Arc<dyn SiteRuntime>, uri: &str, body: &str) -> String {
    let resp = runtime
        .handle(post(uri, body))
        .await
        .unwrap_or_else(|err| panic!("{uri}: {err:?}"));
    assert_eq!(resp.status, StatusCode::OK, "{uri}");
    String::from_utf8_lossy(&resp.body).into_owned()
}

#[tokio::test]
async fn workers_two_round_robin_and_independent_instances() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(workers_cfg(&site, 2000, 2)).unwrap();

    let mut seen = Vec::new();
    for _ in 0..6 {
        seen.push(body(&runtime, "/counter").await);
    }
    assert_eq!(seen, ["1", "1", "2", "2", "3", "3"]);
    runtime.shutdown();
}

#[tokio::test]
async fn hung_worker_does_not_block_other_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(workers_cfg(&site, 800, 2)).unwrap();

    let rt = Arc::clone(&runtime);
    let hang = tokio::spawn(async move { rt.handle(get("/hang")).await });
    tokio::time::sleep(Duration::from_millis(100)).await;

    let start = Instant::now();
    let ok = runtime.handle(get("/")).await.unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "other worker was blocked: {:?}",
        start.elapsed()
    );
    assert!(matches!(hang.await.unwrap(), Err(RuntimeError::Timeout)));
    assert_eq!(body(&runtime, "/").await, "hello from wasm");
    runtime.shutdown();
}

#[tokio::test]
async fn trap_isolated_to_one_worker() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(workers_cfg(&site, 2000, 2)).unwrap();

    assert_eq!(body(&runtime, "/counter").await, "1");
    assert_eq!(body(&runtime, "/counter").await, "1");
    assert!(matches!(
        runtime.handle(get("/trap")).await,
        Err(RuntimeError::Failed(_))
    ));
    assert_eq!(body(&runtime, "/counter").await, "2");
    assert_eq!(body(&runtime, "/counter").await, "1");
    runtime.shutdown();
}

#[tokio::test]
async fn host_panic_isolated_to_one_worker_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(workers_cfg(&site, 2000, 2)).unwrap();

    assert_eq!(body(&runtime, "/counter").await, "1");
    assert_eq!(body(&runtime, "/counter").await, "1");
    assert!(matches!(
        runtime.handle(get("/__test_host_panic")).await,
        Err(RuntimeError::Failed(_))
    ));
    assert_eq!(body(&runtime, "/counter").await, "2");
    assert_eq!(body(&runtime, "/counter").await, "1");
    runtime.shutdown();
}

#[tokio::test]
async fn workers_share_database_manager() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let db_path = dir.path().join("main.db");
    let runtime =
        tessera_wasm::spawn_wasm_runtime(workers_cfg_with_db(&site, 3000, 2, &db_path)).unwrap();

    assert_eq!(
        db_call(&runtime, "/db-open?slot=main", "").await,
        "ok"
    );
    assert_eq!(
        db_call(&runtime, "/db-open?slot=main", "").await,
        "ok"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main",
            "CREATE TABLE items (id TEXT PRIMARY KEY, value TEXT)"
        )
        .await,
        "0"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-exec?slot=main&p=text:a&p=text:from-w1",
            "INSERT INTO items (id, value) VALUES (?, ?)"
        )
        .await,
        "1"
    );
    assert_eq!(
        db_call(
            &runtime,
            "/db-query?slot=main&p=text:a",
            "SELECT value FROM items WHERE id = ?"
        )
        .await,
        "value=text:from-w1"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn shutdown_releases_shared_database_runtime_inside_tokio_context() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let db_path = dir.path().join("main.db");
    let runtime =
        tessera_wasm::spawn_wasm_runtime(workers_cfg_with_db(&site, 3000, 2, &db_path)).unwrap();
    assert_eq!(db_call(&runtime, "/db-open?slot=main", "").await, "ok");

    runtime.shutdown();
    drop(runtime);
    tokio::task::yield_now().await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    let second = tessera_wasm::spawn_wasm_runtime(workers_cfg(&site, 2000, 2)).unwrap();
    assert_eq!(body(&second, "/").await, "hello from wasm");
    second.shutdown();
}
