//! Database runtime for JS sites (query layer, pools, drivers, manager, bridge).

pub(crate) mod error;
pub(crate) mod mysql;
pub(crate) mod pool;
pub(crate) mod postgres;
pub(crate) mod query;
pub(crate) mod sqlite;
pub(crate) mod sqlx_common;
pub(crate) mod value;

use crate::JsDatabaseConfig;
use error::{DbError, DbErrorKind};
use mysql::{MySqlFactory, create_mysql_pool, mysql_execute, mysql_query};
use pool::{Pool, PoolConfig, PooledConn};
use postgres::{PgFactory, create_postgres_pool, postgres_execute, postgres_query};
use query::{DbMode, DbOperationSpec, DriverKind, SqlStatement, render_operation};
use serde_json::{Map, Value as JsonValue, json};
use sqlite::{SqliteFactory, create_sqlite_pool, sqlite_execute, sqlite_query};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;
use value::DbValue;

const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct DbCompletion {
    pub op_id: u64,
    pub request_id: u64,
    pub result: Result<JsonValue, DbError>,
}

enum PoolSlot {
    Sqlite {
        dsn: String,
        read_only: bool,
        config: PoolConfig,
        cell: OnceCell<Arc<Pool<SqliteFactory>>>,
    },
    MySql {
        dsn: String,
        read_only: bool,
        config: PoolConfig,
        cell: OnceCell<Arc<Pool<MySqlFactory>>>,
    },
    Postgres {
        dsn: String,
        read_only: bool,
        config: PoolConfig,
        cell: OnceCell<Arc<Pool<PgFactory>>>,
    },
}

impl PoolSlot {
    fn new(driver: DriverKind, dsn: String, read_only: bool, config: PoolConfig) -> Self {
        match driver {
            DriverKind::Sqlite => Self::Sqlite {
                dsn,
                read_only,
                config,
                cell: OnceCell::new(),
            },
            DriverKind::MySql => Self::MySql {
                dsn,
                read_only,
                config,
                cell: OnceCell::new(),
            },
            DriverKind::Postgres => Self::Postgres {
                dsn,
                read_only,
                config,
                cell: OnceCell::new(),
            },
        }
    }

    async fn acquire(&self, cancel: &CancellationToken) -> Result<AcquiredConn, DbError> {
        match self {
            Self::Sqlite {
                dsn,
                read_only,
                config,
                cell,
            } => {
                let pool = cell
                    .get_or_init(|| async { create_sqlite_pool(dsn, *read_only, *config) })
                    .await
                    .clone();
                pool.acquire(cancel).await.map(AcquiredConn::Sqlite)
            }
            Self::MySql {
                dsn,
                read_only,
                config,
                cell,
            } => {
                let pool = cell
                    .get_or_init(|| async { create_mysql_pool(dsn, *read_only, *config) })
                    .await
                    .clone();
                pool.acquire(cancel).await.map(AcquiredConn::MySql)
            }
            Self::Postgres {
                dsn,
                read_only,
                config,
                cell,
            } => {
                let pool = cell
                    .get_or_init(|| async { create_postgres_pool(dsn, *read_only, *config) })
                    .await
                    .clone();
                pool.acquire(cancel).await.map(AcquiredConn::Postgres)
            }
        }
    }
}

enum AcquiredConn {
    Sqlite(PooledConn<SqliteFactory>),
    MySql(PooledConn<MySqlFactory>),
    Postgres(PooledConn<PgFactory>),
}

impl AcquiredConn {
    async fn query(
        &mut self,
        sql: &str,
        params: &[DbValue],
    ) -> Result<Vec<Map<String, JsonValue>>, DbError> {
        match self {
            Self::Sqlite(conn) => sqlite_query(conn.conn_mut(), sql, params).await,
            Self::MySql(conn) => mysql_query(conn.conn_mut(), sql, params).await,
            Self::Postgres(conn) => postgres_query(conn.conn_mut(), sql, params).await,
        }
    }

    async fn execute(&mut self, sql: &str, params: &[DbValue]) -> Result<u64, DbError> {
        match self {
            Self::Sqlite(conn) => sqlite_execute(conn.conn_mut(), sql, params).await,
            Self::MySql(conn) => mysql_execute(conn.conn_mut(), sql, params).await,
            Self::Postgres(conn) => postgres_execute(conn.conn_mut(), sql, params).await,
        }
    }

    fn release(self) {
        match self {
            Self::Sqlite(conn) => conn.release(),
            Self::MySql(conn) => conn.release(),
            Self::Postgres(conn) => conn.release(),
        }
    }
}

#[derive(Clone, Copy)]
enum StatementKind {
    Query,
    Execute,
}

enum StatementResult {
    Rows(Vec<Map<String, JsonValue>>),
    Affected(u64),
}

async fn run_statement(
    slot: &PoolSlot,
    cancel: &CancellationToken,
    statement: &SqlStatement,
    kind: StatementKind,
) -> Result<StatementResult, DbError> {
    if cancel.is_cancelled() {
        return Err(DbErrorKind::Canceled.into());
    }
    let mut conn = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(DbErrorKind::Canceled.into()),
        result = slot.acquire(cancel) => result?,
    };
    let result = {
        let future = async {
            match kind {
                StatementKind::Query => conn
                    .query(&statement.sql, &statement.params)
                    .await
                    .map(StatementResult::Rows),
                StatementKind::Execute => conn
                    .execute(&statement.sql, &statement.params)
                    .await
                    .map(StatementResult::Affected),
            }
        };
        tokio::pin!(future);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(DbError::from(DbErrorKind::Canceled)),
            result = &mut future => result,
        }
    };
    match result {
        Ok(value) => {
            conn.release();
            Ok(value)
        }
        Err(err) => {
            drop(conn);
            Err(err)
        }
    }
}

struct ConnectionRuntime {
    driver: Option<DriverKind>,
    write_pool: Option<PoolSlot>,
    read_pools: Vec<PoolSlot>,
    round_robin: AtomicUsize,
}

pub(crate) struct DatabaseManager {
    site_id: String,
    connections: BTreeMap<String, ConnectionRuntime>,
    default_name: Option<String>,
}

fn parse_driver(driver: &str) -> Option<DriverKind> {
    match driver.trim().to_ascii_lowercase().as_str() {
        "sqlite" => Some(DriverKind::Sqlite),
        "mysql" => Some(DriverKind::MySql),
        "postgres" => Some(DriverKind::Postgres),
        _ => None,
    }
}

fn driver_name(driver: DriverKind) -> &'static str {
    match driver {
        DriverKind::Sqlite => "sqlite",
        DriverKind::MySql => "mysql",
        DriverKind::Postgres => "postgres",
    }
}

fn count_json(rows: Vec<Map<String, JsonValue>>) -> Result<JsonValue, DbError> {
    let Some(value) = rows
        .into_iter()
        .next()
        .and_then(|row| row.into_iter().next().map(|(_, value)| value))
    else {
        return Ok(JsonValue::from(0));
    };
    match value {
        JsonValue::Null => Ok(JsonValue::from(0)),
        JsonValue::Number(number) => Ok(JsonValue::Number(number)),
        JsonValue::String(text) => {
            if let Ok(value) = text.parse::<i64>() {
                Ok(JsonValue::from(value))
            } else if let Ok(value) = text.parse::<u64>() {
                Ok(JsonValue::from(value))
            } else {
                Err(DbErrorKind::OperationFailed.into())
            }
        }
        _ => Err(DbErrorKind::OperationFailed.into()),
    }
}

fn convert_result(
    spec: &DbOperationSpec,
    result: StatementResult,
) -> Result<JsonValue, DbError> {
    match (spec, result) {
        (DbOperationSpec::Find { .. }, StatementResult::Rows(rows))
        | (DbOperationSpec::Raw { .. }, StatementResult::Rows(rows)) => Ok(JsonValue::Array(
            rows.into_iter().map(JsonValue::Object).collect(),
        )),
        (DbOperationSpec::First { .. }, StatementResult::Rows(rows)) => {
            Ok(rows.into_iter().next().map_or(JsonValue::Null, JsonValue::Object))
        }
        (DbOperationSpec::Count { .. }, StatementResult::Rows(rows)) => count_json(rows),
        (DbOperationSpec::Pluck { .. }, StatementResult::Rows(rows)) => Ok(JsonValue::Array(
            rows.into_iter()
                .map(|row| row.into_iter().next().map_or(JsonValue::Null, |(_, value)| value))
                .collect(),
        )),
        (
            DbOperationSpec::Create { .. }
            | DbOperationSpec::Update { .. }
            | DbOperationSpec::Delete { .. }
            | DbOperationSpec::Exec { .. },
            StatementResult::Affected(rows_affected),
        ) => Ok(json!({ "rowsAffected": rows_affected })),
        _ => Err(DbErrorKind::OperationFailed.into()),
    }
}

impl DatabaseManager {
    pub(crate) fn new(site_id: String, configs: BTreeMap<String, JsDatabaseConfig>) -> Self {
        let default_name = configs
            .iter()
            .find(|(_, config)| config.default)
            .map(|(name, _)| name.clone())
            .or_else(|| {
                if configs.len() == 1 {
                    configs.keys().next().cloned()
                } else {
                    None
                }
            });
        let mut connections = BTreeMap::new();
        for (name, config) in configs {
            let driver = parse_driver(&config.driver);
            let pool_config = PoolConfig {
                max_open: config.max_open_conns as usize,
                max_idle: config.max_idle_conns as usize,
                max_lifetime: config.conn_max_lifetime,
                max_idle_time: config.conn_max_idle_time,
            };
            let (write_pool, read_pools) = match driver {
                Some(kind) => (
                    Some(PoolSlot::new(
                        kind,
                        config.dsn.clone(),
                        false,
                        pool_config,
                    )),
                    config
                        .read_dsns
                        .iter()
                        .map(|dsn| PoolSlot::new(kind, dsn.clone(), true, pool_config))
                        .collect(),
                ),
                None => (None, Vec::new()),
            };
            connections.insert(
                name,
                ConnectionRuntime {
                    driver,
                    write_pool,
                    read_pools,
                    round_robin: AtomicUsize::new(0),
                },
            );
        }
        Self {
            site_id,
            connections,
            default_name,
        }
    }

    pub(crate) fn has_connection(&self, name: &str) -> bool {
        self.connections.contains_key(name)
    }

    pub(crate) fn has_default(&self) -> bool {
        self.default_name.is_some()
    }

    pub(crate) fn connection_names(&self) -> Vec<String> {
        self.connections.keys().cloned().collect()
    }

    pub(crate) fn default_connection_name(&self) -> Option<String> {
        self.default_name.clone()
    }

    pub(crate) async fn execute_operation(
        &self,
        connection: &str,
        mode: DbMode,
        spec: &DbOperationSpec,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, DbError> {
        if cancel.is_cancelled() {
            return Err(DbErrorKind::Canceled.into());
        }
        let runtime = self
            .connections
            .get(connection)
            .ok_or(DbError::from(DbErrorKind::NotFound))?;
        let driver = runtime
            .driver
            .ok_or(DbError::from(DbErrorKind::InvalidConfig))?;
        if matches!(spec, DbOperationSpec::Create { rows, .. } if rows.len() > 1) {
            return Err(DbErrorKind::InvalidArgument.into());
        }
        let statement = render_operation(driver, mode, spec)?;
        let is_query = matches!(
            spec,
            DbOperationSpec::Find { .. }
                | DbOperationSpec::First { .. }
                | DbOperationSpec::Count { .. }
                | DbOperationSpec::Pluck { .. }
                | DbOperationSpec::Raw { .. }
        );
        let kind = if is_query {
            StatementKind::Query
        } else {
            StatementKind::Execute
        };
        let read_route = mode != DbMode::Write
            && matches!(
                spec,
                DbOperationSpec::Find { .. }
                    | DbOperationSpec::First { .. }
                    | DbOperationSpec::Count { .. }
                    | DbOperationSpec::Pluck { .. }
                    | DbOperationSpec::Raw { .. }
            );
        let result = if read_route && !runtime.read_pools.is_empty() {
            let start = runtime
                .round_robin
                .fetch_add(1, Ordering::Relaxed)
                % runtime.read_pools.len();
            let mut last_error = None;
            let mut success = None;
            for attempt in 0..runtime.read_pools.len() {
                let index = (start + attempt) % runtime.read_pools.len();
                match run_statement(&runtime.read_pools[index], cancel, &statement, kind).await {
                    Ok(value) => {
                        success = Some(value);
                        break;
                    }
                    Err(err) if err.kind == DbErrorKind::Canceled => return Err(err),
                    Err(err) => last_error = Some(err),
                }
            }
            if let Some(value) = success {
                value
            } else {
                let category = last_error.map_or("operation", |err| err.category());
                tracing::warn!(
                    site = %self.site_id,
                    connection = %connection,
                    driver = %driver_name(driver),
                    error = %category,
                    "database read replica failed; falling back to primary"
                );
                let primary = runtime
                    .write_pool
                    .as_ref()
                    .ok_or(DbError::from(DbErrorKind::InvalidConfig))?;
                run_statement(primary, cancel, &statement, kind).await?
            }
        } else {
            let primary = runtime
                .write_pool
                .as_ref()
                .ok_or(DbError::from(DbErrorKind::InvalidConfig))?;
            run_statement(primary, cancel, &statement, kind).await?
        };
        let output = convert_result(spec, result)?;
        let serialized = serde_json::to_string(&output)
            .map_err(|_| DbError::from(DbErrorKind::ResultTooLarge))?;
        if serialized.len() > MAX_RESULT_BYTES {
            return Err(DbErrorKind::ResultTooLarge.into());
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::JsDatabaseConfig;
    use crate::db::error::DbErrorKind;
    use crate::db::query::{DbMode, DbOperationSpec, QuerySpec, WhereSpec};
    use serde_json::{Map, Value as JsonValue, json};
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn db_config(name: &str, dsn: &str, read_dsns: Vec<String>, default: bool) -> JsDatabaseConfig {
        JsDatabaseConfig {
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

    fn make_manager(configs: Vec<JsDatabaseConfig>) -> DatabaseManager {
        let map: BTreeMap<String, JsDatabaseConfig> = configs
            .into_iter()
            .map(|config| (config.name.clone(), config))
            .collect();
        DatabaseManager::new("site".into(), map)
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
                JsDatabaseConfig {
                    driver: "oracle".into(),
                    ..db_config("bad", "file:x", vec![], true)
                },
            )]),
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
}
