use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::json;
use tessera_db::{DatabaseConfig, DatabaseManager, DbErrorKind, DbMode, DbValue};
use tokio_util::sync::CancellationToken;

fn sqlite_config(name: &str, path: &std::path::Path) -> DatabaseConfig {
    DatabaseConfig {
        name: name.into(),
        driver: "sqlite".into(),
        dsn: format!("file:{}", path.display()),
        read_dsns: Vec::new(),
        default: true,
        max_open_conns: 4,
        max_idle_conns: 2,
        conn_max_lifetime: Duration::from_secs(60),
        conn_max_idle_time: Duration::from_secs(60),
    }
}

fn manager(config: DatabaseConfig) -> DatabaseManager {
    let map = BTreeMap::from([(config.name.clone(), config)]);
    DatabaseManager::new("site".into(), map, tokio::runtime::Handle::current())
}

#[tokio::test]
async fn query_exec_connections_and_value_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.db");
    let cfg = sqlite_config("main", &path);
    let manager = manager(cfg);
    let cancel = CancellationToken::new();

    let rows = manager
        .query(None, DbMode::Auto, "SELECT 1 AS one", vec![], &cancel)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["one"], json!(1));

    let affected = manager
        .exec(
            None,
            DbMode::Auto,
            "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, n INTEGER)",
            vec![],
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(affected, 0);

    let inserted = manager
        .exec(
            None,
            DbMode::Auto,
            "INSERT INTO items (id, name, n) VALUES (?, ?, ?)",
            vec![DbValue::Text("a".into()), DbValue::Null, DbValue::Int(7)],
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(inserted, 1);

    let rows = manager
        .query(
            None,
            DbMode::Auto,
            "SELECT id, name, n, 9007199254740992 AS big FROM items WHERE id = ?",
            vec![DbValue::Text("a".into())],
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!("a"));
    assert!(rows[0]["name"].is_null());
    assert_eq!(rows[0]["n"], json!(7));
    assert_eq!(rows[0]["big"], json!("9007199254740992"));

    assert_eq!(manager.resolve_connection_name(None).unwrap(), "main");
    assert_eq!(
        manager
            .query(Some("missing"), DbMode::Auto, "SELECT 1", vec![], &cancel)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::NotFound
    );
    assert_eq!(
        manager
            .exec(
                Some("main"),
                DbMode::Read,
                "DELETE FROM items",
                vec![],
                &cancel
            )
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::ReadOnlyWrite
    );
    assert_eq!(
        manager
            .query(
                None,
                DbMode::Auto,
                "SELECT ?",
                vec![DbValue::Float(f64::NAN)],
                &cancel
            )
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::InvalidType
    );

    let no_default = DatabaseManager::new(
        "site".into(),
        BTreeMap::new(),
        tokio::runtime::Handle::current(),
    );
    assert_eq!(
        no_default.resolve_connection_name(None).unwrap_err().kind,
        DbErrorKind::NoDefault
    );
}

#[tokio::test]
async fn transactions_commit_rollback_cancel_and_closed_errors() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tx.db");
    let manager = manager(sqlite_config("main", &path));
    let cancel = CancellationToken::new();
    manager
        .exec(
            Some("main"),
            DbMode::Auto,
            "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT)",
            vec![],
            &cancel,
        )
        .await
        .unwrap();

    let insert = |id: &str| tessera_db::DbOperationSpec::Exec {
        sql: "INSERT INTO items (id, name) VALUES (?, ?)".into(),
        args: vec![json!(id), json!("tx")],
    };

    // commit
    let tx10 = manager.allocate_tx_id();
    manager
        .begin_transaction("main", tx10, 1, &cancel)
        .await
        .unwrap();
    let out = manager
        .transaction_operation(tx10, &insert("a"), &cancel)
        .await
        .unwrap();
    assert_eq!(out["rowsAffected"], json!(1));
    manager.commit_transaction(tx10, &cancel).await.unwrap();
    let rows = manager
        .query(None, DbMode::Auto, "SELECT id FROM items", vec![], &cancel)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!("a"));
    assert_eq!(
        manager
            .transaction_operation(tx10, &insert("x"), &cancel)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::TransactionClosed
    );
    assert_eq!(
        manager
            .commit_transaction(tx10, &cancel)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::TransactionClosed
    );

    // rollback
    let tx11 = manager.allocate_tx_id();
    manager
        .begin_transaction("main", tx11, 1, &cancel)
        .await
        .unwrap();
    manager
        .transaction_operation(tx11, &insert("b"), &cancel)
        .await
        .unwrap();
    manager.rollback_transaction(tx11, &cancel).await.unwrap();
    let rows = manager
        .query(None, DbMode::Auto, "SELECT id FROM items", vec![], &cancel)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], json!("a"));

    // cancel_transaction rolls back and closes
    let tx12 = manager.allocate_tx_id();
    manager
        .begin_transaction("main", tx12, 1, &cancel)
        .await
        .unwrap();
    manager
        .transaction_operation(tx12, &insert("c"), &cancel)
        .await
        .unwrap();
    manager.cancel_transaction(tx12);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rows = manager
            .query(None, DbMode::Auto, "SELECT id FROM items", vec![], &cancel)
            .await
            .unwrap();
        if rows.len() == 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "canceled transaction must roll back"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        manager
            .rollback_transaction(tx12, &cancel)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::TransactionClosed
    );

    // cancel_operation_transactions closes transaction owned by op_id
    let tx13 = manager.allocate_tx_id();
    manager
        .begin_transaction("main", tx13, 77, &cancel)
        .await
        .unwrap();
    manager
        .transaction_operation(tx13, &insert("d"), &cancel)
        .await
        .unwrap();
    manager.cancel_operation_transactions(77);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rows = manager
            .query(None, DbMode::Auto, "SELECT id FROM items", vec![], &cancel)
            .await
            .unwrap();
        if rows.len() == 1 {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // pre-canceled begin fails closed
    let canceled = CancellationToken::new();
    canceled.cancel();
    let tx14 = manager.allocate_tx_id();
    assert_eq!(
        manager
            .begin_transaction("main", tx14, 1, &canceled)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::Canceled
    );
    assert_eq!(
        manager
            .transaction_operation(tx14, &insert("x"), &cancel)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::TransactionClosed
    );

    // a cancelled operation closes and rolls back the transaction
    let tx15 = manager.allocate_tx_id();
    manager
        .begin_transaction("main", tx15, 1, &cancel)
        .await
        .unwrap();
    manager
        .transaction_operation(tx15, &insert("canceled-row"), &cancel)
        .await
        .unwrap();
    let op_cancel = CancellationToken::new();
    op_cancel.cancel();
    let err = manager
        .transaction_operation(tx15, &insert("never"), &op_cancel)
        .await
        .unwrap_err();
    assert_eq!(err.kind, DbErrorKind::Canceled);
    assert_eq!(
        manager
            .rollback_transaction(tx15, &cancel)
            .await
            .unwrap_err()
            .kind,
        DbErrorKind::TransactionClosed
    );
    let rows = manager
        .query(None, DbMode::Auto, "SELECT id FROM items", vec![], &cancel)
        .await
        .unwrap();
    assert!(rows.iter().all(|row| row["id"] != json!("canceled-row")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_sqlite_query_is_interrupted_by_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("slow.db");
    let manager = std::sync::Arc::new(manager(sqlite_config("main", &path)));
    let setup_cancel = CancellationToken::new();
    manager
        .exec(
            None,
            DbMode::Auto,
            "CREATE TABLE items (id TEXT PRIMARY KEY)",
            vec![],
            &setup_cancel,
        )
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let worker = manager.clone();
    let worker_cancel = cancel.clone();
    let slow_sql = "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 60000) SELECT abs(CASE WHEN x = 60000 THEN -9223372036854775808 ELSE x END) FROM cnt";
    let started = std::time::Instant::now();
    let task = tokio::spawn(async move {
        worker
            .query(None, DbMode::Auto, slow_sql, vec![], &worker_cancel)
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    cancel.cancel();
    let err = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("interrupted sqlite query must stop promptly")
        .unwrap()
        .unwrap_err();
    assert_eq!(err.kind, DbErrorKind::Canceled);
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "elapsed: {:?}",
        started.elapsed()
    );
    let ok = manager
        .query(None, DbMode::Auto, "SELECT 1 AS ok", vec![], &setup_cancel)
        .await
        .unwrap();
    assert_eq!(ok[0]["ok"], json!(1));
}

#[test]
fn config_debug_redacts_dsn() {
    let cfg = DatabaseConfig {
        name: "main".into(),
        driver: "postgres".into(),
        dsn: "postgres://user:SECRET_PASSWORD@db/app".into(),
        read_dsns: vec!["postgres://user:READSECRET@db/read".into()],
        default: true,
        max_open_conns: 10,
        max_idle_conns: 5,
        conn_max_lifetime: Duration::from_secs(60),
        conn_max_idle_time: Duration::from_secs(60),
    };
    let debug = format!("{cfg:?}");
    assert!(debug.contains("<redacted>"), "{debug}");
    assert!(!debug.contains("SECRET_PASSWORD"), "{debug}");
    assert!(!debug.contains("READSECRET"), "{debug}");
}
