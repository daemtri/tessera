//! Database operation manager shared by JS and Wasm hosts.

use crate::error::{DbError, DbErrorKind};
use crate::mysql::{
    MySqlFactory, create_mysql_pool, mysql_execute, mysql_query, mysql_run_insert_batch,
};
use crate::pool::{Pool, PoolConfig, PooledConn};
use crate::postgres::{
    PgFactory, create_postgres_pool, postgres_execute, postgres_query, postgres_run_insert_batch,
};
use crate::query::{
    DbMode, DbOperationSpec, DriverKind, SqlStatement, render_create_rows, render_operation,
};
use crate::sqlite::{
    SqliteFactory, create_sqlite_pool, sqlite_execute_cancellable, sqlite_query_cancellable,
    sqlite_run_insert_batch,
};
use crate::transaction::TransactionRegistry;
use crate::value::{DbValue, db_value_to_json_arg};
use crate::MAX_RESULT_BYTES;
use serde_json::{Map, Value as JsonValue, json};
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OnceCell, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// Runtime configuration for one named database connection.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub name: String,
    pub driver: String,
    pub dsn: String,
    pub read_dsns: Vec<String>,
    pub default: bool,
    pub max_open_conns: u32,
    pub max_idle_conns: u32,
    pub conn_max_lifetime: Duration,
    pub conn_max_idle_time: Duration,
}

impl std::fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("name", &self.name)
            .field("driver", &self.driver)
            .field("dsn", &"<redacted>")
            .field("read_dsns", &"<redacted>")
            .field("default", &self.default)
            .field("max_open_conns", &self.max_open_conns)
            .field("max_idle_conns", &self.max_idle_conns)
            .field("conn_max_lifetime", &self.conn_max_lifetime)
            .field("conn_max_idle_time", &self.conn_max_idle_time)
            .finish()
    }
}

#[derive(Clone)]
pub(crate) enum PoolSlot {
    Sqlite {
        dsn: String,
        read_only: bool,
        config: PoolConfig,
        cell: Arc<OnceCell<Arc<Pool<SqliteFactory>>>>,
    },
    MySql {
        dsn: String,
        read_only: bool,
        config: PoolConfig,
        cell: Arc<OnceCell<Arc<Pool<MySqlFactory>>>>,
    },
    Postgres {
        dsn: String,
        read_only: bool,
        config: PoolConfig,
        cell: Arc<OnceCell<Arc<Pool<PgFactory>>>>,
    },
}

impl PoolSlot {
    fn new(driver: DriverKind, dsn: String, read_only: bool, config: PoolConfig) -> Self {
        match driver {
            DriverKind::Sqlite => Self::Sqlite {
                dsn,
                read_only,
                config,
                cell: Arc::new(OnceCell::new()),
            },
            DriverKind::MySql => Self::MySql {
                dsn,
                read_only,
                config,
                cell: Arc::new(OnceCell::new()),
            },
            DriverKind::Postgres => Self::Postgres {
                dsn,
                read_only,
                config,
                cell: Arc::new(OnceCell::new()),
            },
        }
    }

    pub(crate) async fn acquire(&self, cancel: &CancellationToken) -> Result<AcquiredConn, DbError> {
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

pub(crate) enum AcquiredConn {
    Sqlite(PooledConn<SqliteFactory>),
    MySql(PooledConn<MySqlFactory>),
    Postgres(PooledConn<PgFactory>),
}

impl AcquiredConn {
    async fn query(
        &mut self,
        sql: &str,
        params: &[DbValue],
        cancel: &CancellationToken,
    ) -> Result<Vec<Map<String, JsonValue>>, DbError> {
        match self {
            Self::Sqlite(conn) => {
                let token = cancel.clone();
                sqlite_query_cancellable(
                    conn.conn_mut(),
                    sql,
                    params,
                    move || token.is_cancelled(),
                )
                .await
            }
            Self::MySql(conn) => mysql_query(conn.conn_mut(), sql, params).await,
            Self::Postgres(conn) => postgres_query(conn.conn_mut(), sql, params).await,
        }
    }

    async fn execute(
        &mut self,
        sql: &str,
        params: &[DbValue],
        cancel: &CancellationToken,
    ) -> Result<u64, DbError> {
        match self {
            Self::Sqlite(conn) => {
                let token = cancel.clone();
                sqlite_execute_cancellable(
                    conn.conn_mut(),
                    sql,
                    params,
                    move || token.is_cancelled(),
                )
                .await
            }
            Self::MySql(conn) => mysql_execute(conn.conn_mut(), sql, params).await,
            Self::Postgres(conn) => postgres_execute(conn.conn_mut(), sql, params).await,
        }
    }

    pub(crate) fn release(self) {
        match self {
            Self::Sqlite(conn) => conn.release(),
            Self::MySql(conn) => conn.release(),
            Self::Postgres(conn) => conn.release(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum StatementKind {
    Query,
    Execute,
}

pub(crate) enum StatementResult {
    Rows(Vec<Map<String, JsonValue>>),
    Affected(u64),
}

pub(crate) async fn run_statement(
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
                    .query(&statement.sql, &statement.params, cancel)
                    .await
                    .map(StatementResult::Rows),
                StatementKind::Execute => conn
                    .execute(&statement.sql, &statement.params, cancel)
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

pub(crate) struct ConnectionRuntime {
    pub(crate) driver: Option<DriverKind>,
    pub(crate) write_pool: Option<PoolSlot>,
    pub(crate) read_only_primary: Option<PoolSlot>,
    pub(crate) read_pools: Vec<PoolSlot>,
    pub(crate) round_robin: AtomicUsize,
}

pub struct DatabaseManager {
    pub(crate) site_id: String,
    pub(crate) connections: BTreeMap<String, Arc<ConnectionRuntime>>,
    pub(crate) default_name: Option<String>,
    pub(crate) transactions: Arc<TransactionRegistry>,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) next_tx_id: Arc<AtomicU64>,
    pub(crate) in_flight: Arc<Semaphore>,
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

pub(crate) fn check_result_size(output: JsonValue) -> Result<JsonValue, DbError> {
    let serialized = serde_json::to_string(&output)
        .map_err(|_| DbError::from(DbErrorKind::ResultTooLarge))?;
    if serialized.len() > MAX_RESULT_BYTES {
        return Err(DbErrorKind::ResultTooLarge.into());
    }
    Ok(output)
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

fn params_to_args(params: Vec<DbValue>) -> Result<Vec<JsonValue>, DbError> {
    params.iter().map(db_value_to_json_arg).collect()
}

impl DatabaseManager {
    pub fn new(
        site_id: String,
        configs: BTreeMap<String, DatabaseConfig>,
        runtime: tokio::runtime::Handle,
    ) -> Self {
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
            let (write_pool, read_only_primary, read_pools) = match driver {
                Some(kind) => (
                    Some(PoolSlot::new(kind, config.dsn.clone(), false, pool_config)),
                    Some(PoolSlot::new(kind, config.dsn.clone(), true, pool_config)),
                    config
                        .read_dsns
                        .iter()
                        .map(|dsn| PoolSlot::new(kind, dsn.clone(), true, pool_config))
                        .collect(),
                ),
                None => (None, None, Vec::new()),
            };
            connections.insert(
                name,
                Arc::new(ConnectionRuntime {
                    driver,
                    write_pool,
                    read_only_primary,
                    read_pools,
                    round_robin: AtomicUsize::new(0),
                }),
            );
        }
        Self {
            site_id,
            connections,
            default_name,
            transactions: Arc::new(TransactionRegistry::new()),
            runtime,
            next_tx_id: Arc::new(AtomicU64::new(1)),
            in_flight: Arc::new(Semaphore::new(64)),
        }
    }

    pub fn has_connection(&self, name: &str) -> bool {
        self.connections.contains_key(name)
    }

    pub fn has_default(&self) -> bool {
        self.default_name.is_some()
    }

    pub fn connection_names(&self) -> Vec<String> {
        self.connections.keys().cloned().collect()
    }

    pub fn default_connection_name(&self) -> Option<String> {
        self.default_name.clone()
    }

    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.clone()
    }

    pub fn resolve_connection_name(&self, connection: Option<&str>) -> Result<String, DbError> {
        match connection {
            Some(name) => {
                if self.connections.contains_key(name) {
                    Ok(name.to_string())
                } else {
                    Err(DbErrorKind::NotFound.into())
                }
            }
            None => self
                .default_name
                .clone()
                .ok_or_else(|| DbErrorKind::NoDefault.into()),
        }
    }

    pub(crate) fn try_operation_permit(&self) -> Result<OwnedSemaphorePermit, DbError> {
        self.in_flight
            .clone()
            .try_acquire_owned()
            .map_err(|_| DbErrorKind::TooManyRequests.into())
    }

    pub async fn execute_operation(
        &self,
        connection: &str,
        mode: DbMode,
        spec: &DbOperationSpec,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, DbError> {
        if cancel.is_cancelled() {
            return Err(DbErrorKind::Canceled.into());
        }
        let _permit = self.try_operation_permit()?;
        let runtime = self
            .connections
            .get(connection)
            .ok_or(DbError::from(DbErrorKind::NotFound))?;
        let driver = runtime
            .driver
            .ok_or(DbError::from(DbErrorKind::InvalidConfig))?;
        if let DbOperationSpec::Create { table, rows } = spec
            && rows.len() > 1
        {
            if mode == DbMode::Read {
                return Err(DbErrorKind::ReadOnlyWrite.into());
            }
            return self
                .execute_create_batch(runtime, driver, table, rows, cancel)
                .await;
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
        let fallback_slot = if mode == DbMode::Read {
            runtime
                .read_only_primary
                .as_ref()
                .ok_or(DbError::from(DbErrorKind::InvalidConfig))?
        } else {
            runtime
                .write_pool
                .as_ref()
                .ok_or(DbError::from(DbErrorKind::InvalidConfig))?
        };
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
                if mode == DbMode::Read
                    && last_error
                        .as_ref()
                        .is_some_and(|err| err.kind == DbErrorKind::ReadOnlyWrite)
                {
                    return Err(DbErrorKind::ReadOnlyWrite.into());
                }
                let category = last_error.map_or("operation", |err| err.category());
                tracing::warn!(
                    site = %self.site_id,
                    connection = %connection,
                    driver = %driver_name(driver),
                    error = %category,
                    "database read replica failed; falling back to primary"
                );
                run_statement(fallback_slot, cancel, &statement, kind).await?
            }
        } else {
            run_statement(fallback_slot, cancel, &statement, kind).await?
        };
        check_result_size(convert_result(spec, result)?)
    }

    pub async fn query(
        &self,
        connection: Option<&str>,
        mode: DbMode,
        sql: &str,
        params: Vec<DbValue>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Map<String, JsonValue>>, DbError> {
        let name = self.resolve_connection_name(connection)?;
        let args = params_to_args(params)?;
        let spec = DbOperationSpec::Raw {
            sql: sql.to_string(),
            args,
        };
        let value = self.execute_operation(&name, mode, &spec, cancel).await?;
        let JsonValue::Array(items) = value else {
            return Err(DbErrorKind::OperationFailed.into());
        };
        items
            .into_iter()
            .map(|item| match item {
                JsonValue::Object(map) => Ok(map),
                _ => Err(DbErrorKind::OperationFailed.into()),
            })
            .collect()
    }

    pub async fn exec(
        &self,
        connection: Option<&str>,
        mode: DbMode,
        sql: &str,
        params: Vec<DbValue>,
        cancel: &CancellationToken,
    ) -> Result<u64, DbError> {
        let name = self.resolve_connection_name(connection)?;
        let args = params_to_args(params)?;
        let spec = DbOperationSpec::Exec {
            sql: sql.to_string(),
            args,
        };
        let value = self.execute_operation(&name, mode, &spec, cancel).await?;
        value
            .get("rowsAffected")
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| DbErrorKind::OperationFailed.into())
    }

    async fn execute_create_batch(
        &self,
        runtime: &ConnectionRuntime,
        driver: DriverKind,
        table: &str,
        rows: &[JsonValue],
        cancel: &CancellationToken,
    ) -> Result<JsonValue, DbError> {
        let statements = render_create_rows(driver, table, rows)?;
        let primary = runtime
            .write_pool
            .as_ref()
            .ok_or(DbError::from(DbErrorKind::InvalidConfig))?;
        if cancel.is_cancelled() {
            return Err(DbErrorKind::Canceled.into());
        }
        let mut conn = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(DbErrorKind::Canceled.into()),
            result = primary.acquire(cancel) => result?,
        };
        let result = match (&mut conn, driver) {
            (AcquiredConn::Sqlite(pooled), DriverKind::Sqlite) => {
                cancellable(cancel, sqlite_run_insert_batch(pooled.conn_mut(), &statements)).await
            }
            (AcquiredConn::MySql(pooled), DriverKind::MySql) => {
                cancellable(cancel, mysql_run_insert_batch(pooled.conn_mut(), &statements)).await
            }
            (AcquiredConn::Postgres(pooled), DriverKind::Postgres) => {
                cancellable(
                    cancel,
                    postgres_run_insert_batch(pooled.conn_mut(), &statements),
                )
                .await
            }
            _ => Err(DbError::from(DbErrorKind::OperationFailed)),
        };
        match result {
            Ok(total) => {
                conn.release();
                Ok(json!({ "rowsAffected": total }))
            }
            Err(err) => {
                drop(conn);
                Err(err)
            }
        }
    }
}

pub(crate) async fn cancellable<F, T>(
    cancel: &CancellationToken,
    future: F,
) -> Result<T, DbError>
where
    F: Future<Output = Result<T, DbError>>,
{
    tokio::pin!(future);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
        result = &mut future => result,
    }
}

#[cfg(test)]
mod tests;

impl Drop for DatabaseManager {
    fn drop(&mut self) {
        self.cancel_all_transactions();
    }
}