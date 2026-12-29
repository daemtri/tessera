use super::*;
use crate::error::DbErrorKind;
use crate::query::{DbMode, DbOperationSpec, QuerySpec, WhereSpec};
use crate::transaction::{TestTxPhase, clear_test_tx_delays, set_test_tx_delay};
use serde_json::{Map, Value as JsonValue, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn db_config(name: &str, dsn: &str, read_dsns: Vec<String>, default: bool) -> DatabaseConfig {
    DatabaseConfig {
        name: name.to_string(),
        driver: "sqlite".into(),
        dsn: dsn.to_string(),
        read_dsns,
        default,
        max_open_conns: 4,
        max_idle_conns: 2,
        conn_max_lifetime: Duration::from_secs(60),
        conn_max_idle_time: Duration::from_secs(60),
    }
}

fn make_manager(configs: Vec<DatabaseConfig>) -> DatabaseManager {
    let map: BTreeMap<String, DatabaseConfig> = configs
        .into_iter()
        .map(|config| (config.name.clone(), config))
        .collect();
    DatabaseManager::new(
        "site".into(),
        map,
        tokio::runtime::Handle::current(),
    )
}

fn query(table: &str) -> QuerySpec {
    QuerySpec {
        table: table.to_string(),
        wheres: Vec::new(),
        select: None,
        orders: Vec::new(),
        limit: None,
        offset: None,
    }
}

fn find(table: &str) -> DbOperationSpec {
    DbOperationSpec::Find { query: query(table) }
}

fn create(table: &str, rows: Vec<JsonValue>) -> DbOperationSpec {
    DbOperationSpec::Create {
        table: table.to_string(),
        rows,
    }
}

fn exec(sql: &str) -> DbOperationSpec {
    DbOperationSpec::Exec {
        sql: sql.to_string(),
        args: Vec::new(),
    }
}

async fn setup_items(path: &Path, marker: &str) {
    let db = turso::Builder::new_local(path.to_str().unwrap())
        .build()
        .await
        .unwrap();
    let conn = db.connect().unwrap();
    conn.execute(
        "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, n INTEGER, score REAL)",
        (),
    )
    .await
    .unwrap();
    conn.execute(
        "INSERT INTO items (id, name, n, score) VALUES ('marker', ?, 1, 1.5)",
        (marker,),
    )
    .await
    .unwrap();
}

fn file_dsn(path: &Path) -> String {
    format!("file:{}", path.display())
}
    #[tokio::test]
    async fn manager_executes_operations_and_converts_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("primary.db");
        let manager = make_manager(vec![db_config("main", &file_dsn(&db_path), vec![], true)]);
        assert!(manager.has_default());
        assert!(manager.has_connection("main"));
        assert_eq!(manager.connection_names(), vec!["main"]);
        assert_eq!(manager.default_connection_name().as_deref(), Some("main"));
        let cancel = CancellationToken::new();

        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, n INTEGER, score REAL)"),
                &cancel,
            )
            .await
            .unwrap();
        let result = manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &create(
                    "items",
                    vec![json!({"id": "a", "name": null, "n": 7, "score": 1.5})],
                ),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(result, json!({"rowsAffected": 1}));

        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(
            result,
            json!([{"id": "a", "name": null, "n": 7, "score": 1.5}])
        );

        let first = DbOperationSpec::First { query: query("items") };
        let result = manager
            .execute_operation("main", DbMode::Auto, &first, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!({"id": "a", "name": null, "n": 7, "score": 1.5}));

        let count = DbOperationSpec::Count { query: query("items") };
        let result = manager
            .execute_operation("main", DbMode::Auto, &count, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!(1));

        let pluck = DbOperationSpec::Pluck {
            query: query("items"),
            column: "name".into(),
        };
        let result = manager
            .execute_operation("main", DbMode::Auto, &pluck, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!([null]));

        let mut q = query("items");
        q.select = Some(vec!["id".into(), "n".into()]);
        q.orders.push("id desc".into());
        q.limit = Some(1);
        q.offset = Some(0);
        let result = manager
            .execute_operation("main", DbMode::Auto, &DbOperationSpec::Find { query: q }, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!([{"id": "a", "n": 7}]));

        let raw = DbOperationSpec::Raw {
            sql: "SELECT id, 9007199254740992 AS big FROM items".into(),
            args: vec![],
        };
        let result = manager
            .execute_operation("main", DbMode::Auto, &raw, &cancel)
            .await
            .unwrap();
        assert_eq!(
            result,
            json!([{"id": "a", "big": "9007199254740992"}])
        );

        let mut q = query("items");
        q.wheres.push(WhereSpec::Clause {
            clause: "id = ?".into(),
            args: vec![json!("a")],
        });
        let update = DbOperationSpec::Update {
            query: q.clone(),
            values: {
                let mut map = Map::new();
                map.insert("name".into(), json!("updated"));
                map
            },
        };
        let result = manager
            .execute_operation("main", DbMode::Auto, &update, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!({"rowsAffected": 1}));
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result[0]["name"], json!("updated"));

        let delete = DbOperationSpec::Delete { query: q };
        let result = manager
            .execute_operation("main", DbMode::Auto, &delete, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!({"rowsAffected": 1}));
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!([]));

        // result > 16 MiB is rejected safely
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE big (content TEXT)"),
                &cancel,
            )
            .await
            .unwrap();
        let big = "x".repeat(16 * 1024 * 1024 + 1);
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &create("big", vec![json!({"content": big})]),
                &cancel,
            )
            .await
            .unwrap();
        let err = manager
            .execute_operation("main", DbMode::Auto, &find("big"), &cancel)
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ResultTooLarge);

        // unsupported driver config fails safely at operation time
        let bad = DatabaseManager::new(
            "site".into(),
            BTreeMap::from([(
                "bad".to_string(),
                DatabaseConfig {
                    driver: "oracle".into(),
                    ..db_config("bad", "file:x", vec![], true)
                },
            )]),
            tokio::runtime::Handle::current(),
        );
        let err = bad
            .execute_operation("bad", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::InvalidConfig);
    }

    #[tokio::test]
    async fn manager_read_routing_round_robin_failover_fallback_and_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let read1 = dir.path().join("read1.db");
        let read2 = dir.path().join("read2.db");
        setup_items(&primary, "primary").await;
        setup_items(&read1, "read1").await;
        setup_items(&read2, "read2").await;

        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![file_dsn(&read1), file_dsn(&read2)],
            true,
        )]);
        let cancel = CancellationToken::new();
        let mut markers = Vec::new();
        for _ in 0..4 {
            let result = manager
                .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
                .await
                .unwrap();
            markers.push(result[0]["name"].as_str().unwrap().to_string());
        }
        assert_eq!(markers, vec!["read1", "read2", "read1", "read2"]);

        // write mode forces primary reads
        let result = manager
            .execute_operation("main", DbMode::Write, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result[0]["name"], json!("primary"));

        // auto writes go primary; read mode rejects writes/exec
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &create("items", vec![json!({"id": "w1", "name": "written", "n": 2, "score": 2.5})]),
                &cancel,
            )
            .await
            .unwrap();
        let count = DbOperationSpec::Count { query: query("items") };
        let result = manager
            .execute_operation("main", DbMode::Write, &count, &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!(2));
        assert!(matches!(
            manager
                .execute_operation("main", DbMode::Read, &create("items", vec![json!({"id": "x"})]), &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::ReadOnlyWrite
        ));
        assert!(matches!(
            manager
                .execute_operation("main", DbMode::Read, &exec("DELETE FROM items"), &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::ReadOnlyWrite
        ));

        // invalid read DSN is skipped in favor of the next read replica
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec!["file:?mode=ro".into(), file_dsn(&read1)],
            true,
        )]);
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result[0]["name"], json!("read1"));

        // all read replicas fail -> fallback primary + safe WARN
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec!["file:?mode=ro".into(), "file:?mode=ro".into()],
            true,
        )]);
        #[derive(Clone)]
        struct SharedWriter(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for SharedWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = SharedWriter(buffer.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let mut q = query("items");
        q.wheres.push(WhereSpec::Clause {
            clause: "id = ?".into(),
            args: vec![json!("marker")],
        });
        let result = {
            let _guard = tracing::subscriber::set_default(subscriber);
            manager
                .execute_operation("main", DbMode::Auto, &DbOperationSpec::Find { query: q }, &cancel)
                .await
                .unwrap()
        };
        assert_eq!(result[0]["name"], json!("primary"));
        let logs = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(logs.contains("database read replica failed"), "{logs}");
        assert!(logs.contains("site=site"), "{logs}");
        assert!(logs.contains("connection=main"), "{logs}");
        assert!(logs.contains("driver=sqlite"), "{logs}");
        assert!(logs.contains("error=invalid_config"), "{logs}");
        assert!(!logs.contains("mode=ro"), "{logs}");
        assert!(!logs.contains("SELECT"), "{logs}");
        assert!(!logs.contains("marker"), "{logs}");

        // cancellation while waiting for a read connection stops without fallback
        let mut cfg = db_config(
            "main",
            &file_dsn(&primary),
            vec![file_dsn(&read1)],
            true,
        );
        cfg.max_open_conns = 1;
        cfg.max_idle_conns = 1;
        let manager = make_manager(vec![cfg]);
        let held = manager
            .connections
            .get("main")
            .unwrap()
            .read_pools[0]
            .acquire(&cancel)
            .await
            .unwrap();
        let read_cancel = CancellationToken::new();
        let read_token = read_cancel.clone();
        let read_spec = find("items");
        let op = manager.execute_operation("main", DbMode::Auto, &read_spec, &read_token);
        tokio::pin!(op);
        let probe = tokio::time::timeout(Duration::from_millis(30), &mut op).await;
        assert!(probe.is_err(), "read should wait for max_open=1 pool");
        read_cancel.cancel();
        let err = tokio::time::timeout(Duration::from_millis(300), op)
            .await
            .expect("canceled read returns promptly")
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::Canceled);
        held.release();
    }

    #[tokio::test]
    async fn manager_pools_are_lazy_and_failures_retry() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("later");
        let db_path = nested.join("db.sqlite");
        let manager = make_manager(vec![db_config("main", &file_dsn(&db_path), vec![], true)]);
        let cancel = CancellationToken::new();
        assert!(!db_path.exists());

        // manager construction / listing does no I/O
        assert!(manager.has_connection("main"));
        let err = manager
            .execute_operation("main", DbMode::Auto, &exec("CREATE TABLE t (id TEXT)"), &cancel)
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ConnectionFailed);
        assert!(!db_path.exists());

        // failed pool initialization is not cached: creating the directory allows retry
        std::fs::create_dir_all(&nested).unwrap();
        manager
            .execute_operation("main", DbMode::Auto, &exec("CREATE TABLE t (id TEXT)"), &cancel)
            .await
            .unwrap();
        assert!(db_path.exists());

        assert_eq!(
            manager
                .execute_operation("missing", DbMode::Auto, &find("t"), &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::NotFound
        );

        // multi-connection without default allows named access only
        let a = dir.path().join("a.db");
        let b = dir.path().join("b.db");
        let manager = make_manager(vec![
            db_config("a", &file_dsn(&a), vec![], false),
            db_config("b", &file_dsn(&b), vec![], false),
        ]);
        assert!(!manager.has_default());
        assert_eq!(manager.default_connection_name(), None);
        assert!(manager.has_connection("a"));
        assert!(manager.has_connection("b"));
    }

    #[tokio::test]
    async fn multi_row_create_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![],
            true,
        )]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT)"),
                &cancel,
            )
            .await
            .unwrap();
        let err = manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &create(
                    "items",
                    vec![
                        json!({"id": "a", "name": "first"}),
                        json!({"id": "a", "name": "duplicate"}),
                    ],
                ),
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ConstraintViolation);
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!([]));

        let result = manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &create(
                    "items",
                    vec![
                        json!({"id": "a", "name": "first"}),
                        json!({"id": "b", "name": "second"}),
                    ],
                ),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(result, json!({"rowsAffected": 2}));
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result.as_array().unwrap().len(), 2);
    }

    fn exec_with_args(sql: &str, args: Vec<JsonValue>) -> DbOperationSpec {
        DbOperationSpec::Exec {
            sql: sql.to_string(),
            args,
        }
    }

    fn raw_with_args(sql: &str, args: Vec<JsonValue>) -> DbOperationSpec {
        DbOperationSpec::Raw {
            sql: sql.to_string(),
            args,
        }
    }

    fn sqlite_write_pool_idle(manager: &DatabaseManager, name: &str) -> usize {
        let runtime = manager.connections.get(name).expect("connection");
        let slot = runtime.write_pool.as_ref().expect("write pool");
        match slot {
            PoolSlot::Sqlite { cell, .. } => cell.get().map_or(0, |pool| pool.idle_count()),
            _ => panic!("expected sqlite write pool"),
        }
    }

    async fn wait_until(manager: &DatabaseManager, check: impl Fn(&[Map<String, JsonValue>]) -> bool) {
        let cancel = CancellationToken::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let rows = manager
                .query(None, DbMode::Auto, "SELECT id FROM items", vec![], &cancel)
                .await
                .unwrap();
            if check(&rows) {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "condition timed out: {rows:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn transaction_commit_rollback_and_closed_errors() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![],
            true,
        )]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, n INTEGER, score REAL)"),
                &cancel,
            )
            .await
            .unwrap();

        // commit path through query-builder specs
        let tx10 = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx10, 1, &cancel)
            .await
            .unwrap();
        let inserted = manager
            .transaction_operation(
                tx10,
                &create(
                    "items",
                    vec![json!({"id": "t1", "name": "tx", "n": 1, "score": 2.0})],
                ),
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(inserted, json!({"rowsAffected": 1}));
        let found = manager
            .transaction_operation(tx10, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(found[0]["id"], json!("t1"));
        manager.commit_transaction(tx10, &cancel).await.unwrap();
        assert_eq!(
            manager
                .transaction_operation(tx10, &find("items"), &cancel)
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
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result[0]["id"], json!("t1"));

        // rollback path
        let tx11 = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx11, 2, &cancel)
            .await
            .unwrap();
        assert_eq!(
            manager
                .transaction_operation(tx11, &create("items", vec![json!({"id": "t2", "name": "rollback", "n": 2, "score": 1.0})]), &cancel)
                .await
                .unwrap(),
            json!({"rowsAffected": 1})
        );
        manager.rollback_transaction(tx11, &cancel).await.unwrap();
        assert_eq!(
            manager
                .rollback_transaction(tx11, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result.as_array().unwrap().len(), 1);

        // rollback after an operation error keeps working
        let tx12 = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx12, 3, &cancel)
            .await
            .unwrap();
        let failed = manager
            .transaction_operation(tx12, &exec("NOT VALID SQL"), &cancel)
            .await
            .unwrap_err();
        assert_eq!(failed.kind, DbErrorKind::OperationFailed);
        manager.rollback_transaction(tx12, &cancel).await.unwrap();

        // unknown tx id is closed
        assert_eq!(
            manager
                .rollback_transaction(9999, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );

        // duplicate tx id is rejected safely
        let duplicate = manager.allocate_tx_id();
        manager
            .begin_transaction("main", duplicate, 4, &cancel)
            .await
            .unwrap();
        assert_eq!(
            manager
                .begin_transaction("main", duplicate, 4, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::InvalidArgument
        );
        manager.rollback_transaction(duplicate, &cancel).await.unwrap();
    }

    #[tokio::test]
    async fn transaction_cancellation_and_op_abandon() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![],
            true,
        )]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY)"),
                &cancel,
            )
            .await
            .unwrap();

        // pre-canceled token fails begin closed
        let canceled = CancellationToken::new();
        canceled.cancel();
        let tx20 = manager.allocate_tx_id();
        assert_eq!(
            manager
                .begin_transaction("main", tx20, 20, &canceled)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::Canceled
        );
        assert_eq!(
            manager
                .transaction_operation(tx20, &exec("SELECT 1"), &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );

        // cancel_operation_transactions closes an active transaction without commit
        let tx21 = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx21, 21, &cancel)
            .await
            .unwrap();
        manager
            .transaction_operation(
                tx21,
                &exec_with_args("INSERT INTO items (id) VALUES (?)", vec![json!("c1")]),
                &cancel,
            )
            .await
            .unwrap();
        manager.cancel_operation_transactions(21);
        wait_until(&manager, |rows| rows.is_empty()).await;
        assert_eq!(
            manager
                .rollback_transaction(tx21, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );

        // cancel_transaction closes the transaction directly and rolls back
        let tx22 = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx22, 22, &cancel)
            .await
            .unwrap();
        manager
            .transaction_operation(
                tx22,
                &exec_with_args("INSERT INTO items (id) VALUES (?)", vec![json!("c2")]),
                &cancel,
            )
            .await
            .unwrap();
        manager.cancel_transaction(tx22);
        wait_until(&manager, |rows| rows.is_empty()).await;
        assert_eq!(
            manager
                .commit_transaction(tx22, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );

        // canceled transaction operation token closes the tx
        let tx23 = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx23, 23, &cancel)
            .await
            .unwrap();
        manager
            .transaction_operation(
                tx23,
                &exec_with_args("INSERT INTO items (id) VALUES (?)", vec![json!("c3")]),
                &cancel,
            )
            .await
            .unwrap();
        let cancel_op = CancellationToken::new();
        cancel_op.cancel();
        assert_eq!(
            manager
                .transaction_operation(tx23, &raw_with_args("SELECT 1", vec![]), &cancel_op)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::Canceled
        );
        wait_until(&manager, |rows| rows.is_empty()).await;
        assert_eq!(
            manager
                .rollback_transaction(tx23, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
    }

    #[tokio::test]
    async fn transaction_cancel_during_commit_discards_connection_without_commit() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let mut cfg = db_config("main", &file_dsn(&primary), vec![], true);
        cfg.max_open_conns = 1;
        cfg.max_idle_conns = 1;
        let manager = make_manager(vec![cfg]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY)"),
                &cancel,
            )
            .await
            .unwrap();
        let op_token = CancellationToken::new();
        let tx = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx, 30, &op_token)
            .await
            .unwrap();
        manager
            .transaction_operation(
                tx,
                &exec_with_args("INSERT INTO items (id) VALUES (?)", vec![json!("ghost")]),
                &cancel,
            )
            .await
            .unwrap();

        set_test_tx_delay(tx, TestTxPhase::Terminal, Duration::from_millis(250));
        let commit_token = op_token.clone();
        let commit = manager.commit_transaction(tx, &commit_token);
        tokio::pin!(commit);
        let probe = tokio::time::timeout(Duration::from_millis(50), &mut commit).await;
        assert!(probe.is_err(), "commit should be waiting at test delay");
        op_token.cancel();
        let err = tokio::time::timeout(Duration::from_secs(2), commit)
            .await
            .expect("canceled commit returns promptly")
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::Canceled);
        clear_test_tx_delays();
        assert_eq!(
            sqlite_write_pool_idle(&manager, "main"),
            0,
            "canceled terminal connection must be discarded"
        );
        let rows = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(rows, json!([]), "canceled commit must not persist rows");
    }

    #[tokio::test]
    async fn transaction_cancel_during_begin_discards_connection() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let mut cfg = db_config("main", &file_dsn(&primary), vec![], true);
        cfg.max_open_conns = 1;
        cfg.max_idle_conns = 1;
        let manager = make_manager(vec![cfg]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY)"),
                &cancel,
            )
            .await
            .unwrap();
        let op_token = CancellationToken::new();
        let tx = manager.allocate_tx_id();
        set_test_tx_delay(tx, TestTxPhase::Begin, Duration::from_millis(250));
        let begin = manager.begin_transaction("main", tx, 31, &op_token);
        tokio::pin!(begin);
        let probe = tokio::time::timeout(Duration::from_millis(50), &mut begin).await;
        assert!(probe.is_err(), "begin should be waiting at test delay");
        op_token.cancel();
        let err = tokio::time::timeout(Duration::from_secs(2), begin)
            .await
            .expect("canceled begin returns promptly")
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::Canceled);
        clear_test_tx_delays();
        assert_eq!(
            sqlite_write_pool_idle(&manager, "main"),
            0,
            "canceled begin connection must be discarded"
        );
        assert_eq!(
            manager
                .rollback_transaction(tx, &cancel)
                .await
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
        let rows = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(rows, json!([]));
    }

    #[tokio::test]
    async fn transaction_commit_failure_returns_safe_constraint_error_and_discards() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let dsn = format!("{}?_pragma=foreign_keys(1)", file_dsn(&primary));
        let mut cfg = db_config("main", &dsn, vec![], true);
        cfg.max_open_conns = 1;
        cfg.max_idle_conns = 1;
        let manager = make_manager(vec![cfg]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE parents (id TEXT PRIMARY KEY)"),
                &cancel,
            )
            .await
            .unwrap();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec(
                    "CREATE TABLE children (id TEXT PRIMARY KEY, parent_id TEXT REFERENCES parents(id) DEFERRABLE INITIALLY DEFERRED)",
                ),
                &cancel,
            )
            .await
            .unwrap();
        let tx = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx, 32, &cancel)
            .await
            .unwrap();
        assert_eq!(
            manager
                .transaction_operation(
                    tx,
                    &create(
                        "children",
                        vec![json!({"id": "c1", "parent_id": "missing-parent"})],
                    ),
                    &cancel,
                )
                .await
                .unwrap(),
            json!({"rowsAffected": 1})
        );
        let err = manager
            .commit_transaction(tx, &cancel)
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ConstraintViolation);
        assert_eq!(err.message(), "database constraint violation");
        assert!(!err.message().contains("children"));
        assert!(!err.message().contains("missing-parent"));
        assert_eq!(
            sqlite_write_pool_idle(&manager, "main"),
            0,
            "failed commit connection must be discarded"
        );
        let rows = manager
            .execute_operation("main", DbMode::Auto, &find("children"), &cancel)
            .await
            .unwrap();
        assert_eq!(rows, json!([]));
        assert_eq!(sqlite_write_pool_idle(&manager, "main"), 1);
    }

    #[tokio::test]
    async fn read_mode_query_rejects_writes_without_and_with_replicas() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("read_primary.db");
        let read = dir.path().join("read_replica.db");
        seed_read_fixture(&primary).await;
        seed_read_fixture(&read).await;
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![],
            true,
        )]);
        let cancel = CancellationToken::new();
        let err = manager
            .query(
                None,
                DbMode::Read,
                "DELETE FROM read_items",
                vec![],
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ReadOnlyWrite);
        assert_eq!(
            manager
                .query(None, DbMode::Auto, "SELECT id FROM read_items", vec![], &cancel)
                .await
                .unwrap()[0]["id"],
            json!("a")
        );

        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![file_dsn(&read)],
            true,
        )]);
        let err = manager
            .query(
                Some("main"),
                DbMode::Read,
                "DELETE FROM read_items",
                vec![],
                &cancel,
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::ReadOnlyWrite);
        assert_eq!(
            manager
                .query(
                    Some("main"),
                    DbMode::Write,
                    "SELECT id FROM read_items",
                    vec![],
                    &cancel
                )
                .await
                .unwrap()[0]["id"],
            json!("a")
        );
    }

    async fn seed_read_fixture(path: &Path) {
        let db = turso::Builder::new_local(path.to_str().unwrap())
            .build()
            .await
            .unwrap();
        let conn = db.connect().unwrap();
        conn.execute(
            "CREATE TABLE read_items (id TEXT PRIMARY KEY)",
            (),
        )
        .await
        .unwrap();
        conn.execute("INSERT INTO read_items (id) VALUES ('a')", ())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn dropping_manager_cancels_active_transaction_and_releases_lock() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("drop_manager.db");
        let manager = make_manager(vec![db_config(
            "main",
            &format!("{}?_pragma=busy_timeout(100)", file_dsn(&primary)),
            vec![],
            true,
        )]);
        let cancel = CancellationToken::new();
        manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &exec("CREATE TABLE items (id TEXT PRIMARY KEY)"),
                &cancel,
            )
            .await
            .unwrap();
        let tx = manager.allocate_tx_id();
        manager
            .begin_transaction("main", tx, 1, &cancel)
            .await
            .unwrap();
        manager
            .transaction_operation(
                tx,
                &exec_with_args("INSERT INTO items (id) VALUES (?)", vec![json!("ghost")]),
                &cancel,
            )
            .await
            .unwrap();
        drop(manager);

        let new_manager = make_manager(vec![db_config(
            "main",
            &format!("{}?_pragma=busy_timeout(100)", file_dsn(&primary)),
            vec![],
            true,
        )]);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            let insert_cancel = CancellationToken::new();
            match new_manager
                .exec(
                    None,
                    DbMode::Auto,
                    "INSERT INTO items (id) VALUES ('after')",
                    vec![],
                    &insert_cancel,
                )
                .await
            {
                Ok(1) => break,
                Ok(other) => panic!("unexpected affected rows: {other}"),
                Err(err) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "active transaction lock was not released after manager drop: {err}"
                    );
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        }
        let rows = new_manager
            .execute_operation(
                "main",
                DbMode::Auto,
                &find("items"),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(rows, json!([{"id": "after"}]));
    }

    #[tokio::test]
    async fn in_flight_limit_rejects_65th_operation_without_queueing() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("limit.db");
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![],
            true,
        )]);
        let mut permits = Vec::new();
        for _ in 0..64 {
            permits.push(manager.try_operation_permit().unwrap());
        }
        let cancel = CancellationToken::new();
        let err = manager
            .query(None, DbMode::Auto, "SELECT 1", vec![], &cancel)
            .await
            .unwrap_err();
        assert_eq!(err.kind, DbErrorKind::TooManyRequests);
        permits.pop();
        let rows = manager
            .query(None, DbMode::Auto, "SELECT 1 AS ok", vec![], &cancel)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
    }
