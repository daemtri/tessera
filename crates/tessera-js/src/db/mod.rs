//! Database runtime for JS sites (query layer, pools, drivers, manager, bridge).

pub(crate) mod bridge;
pub(crate) mod error;
pub(crate) mod mysql;
pub(crate) mod pool;
pub(crate) mod postgres;
pub(crate) mod query;
pub(crate) mod sqlite;
pub(crate) mod sqlx_common;
pub(crate) mod value;

use crate::JsDatabaseConfig;
use crate::worker::WorkerEvent;
use error::{DbError, DbErrorKind};
use mysql::{
    MySqlFactory, create_mysql_pool, mysql_execute, mysql_execute_on, mysql_query,
    mysql_query_on, mysql_run_insert_batch,
};
use pool::{Pool, PoolConfig, PooledConn};
use postgres::{
    PgFactory, create_postgres_pool, postgres_execute, postgres_execute_on, postgres_query,
    postgres_query_on, postgres_run_insert_batch,
};
use query::{DbMode, DbOperationSpec, DriverKind, SqlStatement, render_create_rows, render_operation};
use serde_json::{Map, Value as JsonValue, json};
use sqlite::{
    SqliteFactory, create_sqlite_pool, map_turso_error, sqlite_execute, sqlite_execute_on,
    sqlite_query, sqlite_query_on, sqlite_run_insert_batch,
};
use sqlx::Connection as SqlxConnection;
use sqlx_common::classify_sqlx_error;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_util::sync::CancellationToken;
use value::DbValue;

const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct DbCompletion {
    pub op_id: u64,
    pub request_id: u64,
    pub result: Result<JsonValue, DbError>,
}

#[derive(Clone)]
enum PoolSlot {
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

pub(crate) enum TxCommand {
    Operation {
        request_id: u64,
        op_id: u64,
        spec: DbOperationSpec,
    },
    Commit {
        request_id: u64,
        op_id: u64,
    },
    Rollback {
        request_id: u64,
        op_id: u64,
    },
}

struct TxHandle {
    sender: tokio_mpsc::UnboundedSender<TxCommand>,
    op_id: u64,
    cancel: CancellationToken,
}

#[derive(Clone)]
pub(crate) struct DatabaseManager {
    site_id: String,
    connections: BTreeMap<String, Arc<ConnectionRuntime>>,
    default_name: Option<String>,
    transactions: Arc<Mutex<BTreeMap<u64, TxHandle>>>,
}

fn remove_tx(transactions: &Arc<Mutex<BTreeMap<u64, TxHandle>>>, tx_id: u64) {
    transactions
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .remove(&tx_id);
}

fn send_completion(
    event_tx: &std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    result: Result<JsonValue, DbError>,
) {
    let _ = event_tx.send(WorkerEvent::DbComplete(DbCompletion {
        op_id,
        request_id,
        result,
    }));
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

fn check_result_size(output: JsonValue) -> Result<JsonValue, DbError> {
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
                Arc::new(ConnectionRuntime {
                    driver,
                    write_pool,
                    read_pools,
                    round_robin: AtomicUsize::new(0),
                }),
            );
        }
        Self {
            site_id,
            connections,
            default_name,
            transactions: Arc::new(Mutex::new(BTreeMap::new())),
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

    pub(crate) fn start_operation(
        &self,
        event_tx: std::sync::mpsc::Sender<WorkerEvent>,
        op_id: u64,
        request_id: u64,
        connection: String,
        mode: DbMode,
        spec: DbOperationSpec,
        cancel: CancellationToken,
    ) {
        let Ok(runtime) = crate::runtime::shared() else {
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::OperationFailed.into()),
            );
            return;
        };
        let manager = self.clone();
        runtime.spawn(async move {
            let result = manager
                .execute_operation(&connection, mode, &spec, &cancel)
                .await;
            send_completion(&event_tx, op_id, request_id, result);
        });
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
        check_result_size(convert_result(spec, result)?)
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

    pub(crate) fn start_transaction(
        &self,
        event_tx: std::sync::mpsc::Sender<WorkerEvent>,
        op_id: u64,
        request_id: u64,
        tx_id: u64,
        connection: &str,
        cancel: CancellationToken,
    ) {
        if cancel.is_cancelled() {
            send_completion(&event_tx, op_id, request_id, Err(DbErrorKind::Canceled.into()));
            return;
        }
        let Some(runtime) = self.connections.get(connection) else {
            send_completion(&event_tx, op_id, request_id, Err(DbErrorKind::NotFound.into()));
            return;
        };
        let Some(driver) = runtime.driver else {
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::InvalidConfig.into()),
            );
            return;
        };
        let Some(slot) = runtime.write_pool.clone() else {
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::InvalidConfig.into()),
            );
            return;
        };
        let tx_cancel = cancel.child_token();
        let (sender, receiver) = tokio_mpsc::unbounded_channel();
        {
            let mut transactions = self
                .transactions
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            if transactions.contains_key(&tx_id) {
                drop(transactions);
                send_completion(
                    &event_tx,
                    op_id,
                    request_id,
                    Err(DbErrorKind::InvalidArgument.into()),
                );
                return;
            }
            transactions.insert(
                tx_id,
                TxHandle {
                    sender,
                    op_id,
                    cancel: tx_cancel.clone(),
                },
            );
        }
        let Ok(tokio_runtime) = crate::runtime::shared() else {
            remove_tx(&self.transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::OperationFailed.into()),
            );
            return;
        };
        let transactions = self.transactions.clone();
        tokio_runtime.spawn(run_transaction_actor(
            slot,
            driver,
            receiver,
            event_tx,
            op_id,
            request_id,
            tx_id,
            tx_cancel,
            transactions,
        ));
    }

    pub(crate) fn send_tx_command(
        &self,
        tx_id: u64,
        command: TxCommand,
    ) -> Result<(), DbError> {
        let terminal = matches!(
            command,
            TxCommand::Commit { .. } | TxCommand::Rollback { .. }
        );
        let sender = {
            let mut transactions = self
                .transactions
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let Some(handle) = transactions.get(&tx_id) else {
                return Err(DbErrorKind::TransactionClosed.into());
            };
            let sender = handle.sender.clone();
            if terminal {
                transactions.remove(&tx_id);
            }
            sender
        };
        if sender.send(command).is_err() {
            remove_tx(&self.transactions, tx_id);
            return Err(DbErrorKind::TransactionClosed.into());
        }
        Ok(())
    }

    pub(crate) fn cancel_transaction(&self, tx_id: u64) {
        let handle = self
            .transactions
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&tx_id);
        if let Some(handle) = handle {
            handle.cancel.cancel();
        }
    }

    pub(crate) fn cancel_operation_transactions(&self, op_id: u64) {
        let mut cancels = Vec::new();
        {
            let mut transactions = self
                .transactions
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let ids: Vec<u64> = transactions
                .iter()
                .filter(|(_, handle)| handle.op_id == op_id)
                .map(|(tx_id, _)| *tx_id)
                .collect();
            for tx_id in ids {
                if let Some(handle) = transactions.remove(&tx_id) {
                    cancels.push(handle.cancel);
                }
            }
        }
        for cancel in cancels {
            cancel.cancel();
        }
    }

    pub(crate) fn cancel_all_transactions(&self) {
        let mut cancels = Vec::new();
        {
            let mut transactions = self
                .transactions
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            for (_, handle) in std::mem::take(&mut *transactions) {
                cancels.push(handle.cancel);
            }
        }
        for cancel in cancels {
            cancel.cancel();
        }
    }
}

async fn cancellable<F, T>(cancel: &CancellationToken, future: F) -> Result<T, DbError>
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

async fn race_cancel<F, T>(cancel: &CancellationToken, future: F) -> Option<T>
where
    F: Future<Output = T>,
{
    tokio::pin!(future);
    tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        result = &mut future => Some(result),
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TestTxPhase {
    Begin,
    Terminal,
}

#[cfg(test)]
static TEST_TX_DELAYS: Mutex<Option<BTreeMap<(u64, TestTxPhase), std::time::Duration>>> =
    Mutex::new(None);

#[cfg(test)]
fn set_test_tx_delay(tx_id: u64, phase: TestTxPhase, delay: std::time::Duration) {
    let mut delays = TEST_TX_DELAYS
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    delays
        .get_or_insert_with(BTreeMap::new)
        .insert((tx_id, phase), delay);
}

#[cfg(test)]
fn clear_test_tx_delays() {
    let mut delays = TEST_TX_DELAYS
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    *delays = None;
}

#[cfg(test)]
async fn test_tx_delay(tx_id: u64, phase: TestTxPhase) {
    let delay = {
        let delays = TEST_TX_DELAYS
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        delays
            .as_ref()
            .and_then(|map| map.get(&(tx_id, phase)).copied())
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
}

enum TxPlan {
    Single {
        kind: StatementKind,
        statement: SqlStatement,
    },
    CreateBatch(Vec<SqlStatement>),
}

fn prepare_tx_plan(driver: DriverKind, spec: &DbOperationSpec) -> Result<TxPlan, DbError> {
    if let DbOperationSpec::Create { table, rows } = spec
        && rows.len() > 1
    {
        return Ok(TxPlan::CreateBatch(render_create_rows(driver, table, rows)?));
    }
    let kind = if matches!(
        spec,
        DbOperationSpec::Find { .. }
            | DbOperationSpec::First { .. }
            | DbOperationSpec::Count { .. }
            | DbOperationSpec::Pluck { .. }
            | DbOperationSpec::Raw { .. }
    ) {
        StatementKind::Query
    } else {
        StatementKind::Execute
    };
    Ok(TxPlan::Single {
        kind,
        statement: render_operation(driver, DbMode::Auto, spec)?,
    })
}

async fn sqlite_tx_spec(
    transaction: &turso::Connection,
    spec: &DbOperationSpec,
) -> Result<JsonValue, DbError> {
    match prepare_tx_plan(DriverKind::Sqlite, spec)? {
        TxPlan::Single { kind, statement } => {
            let result = match kind {
                StatementKind::Query => StatementResult::Rows(
                    sqlite_query_on(transaction, &statement.sql, &statement.params).await?,
                ),
                StatementKind::Execute => StatementResult::Affected(
                    sqlite_execute_on(transaction, &statement.sql, &statement.params).await?,
                ),
            };
            check_result_size(convert_result(spec, result)?)
        }
        TxPlan::CreateBatch(statements) => {
            let mut total = 0u64;
            for statement in &statements {
                total += sqlite_execute_on(transaction, &statement.sql, &statement.params).await?;
            }
            Ok(json!({ "rowsAffected": total }))
        }
    }
}

async fn mysql_tx_spec(
    transaction: &mut sqlx::Transaction<'_, sqlx::MySql>,
    spec: &DbOperationSpec,
) -> Result<JsonValue, DbError> {
    match prepare_tx_plan(DriverKind::MySql, spec)? {
        TxPlan::Single { kind, statement } => {
            let result = match kind {
                StatementKind::Query => StatementResult::Rows(
                    mysql_query_on(&mut **transaction, &statement.sql, &statement.params).await?,
                ),
                StatementKind::Execute => StatementResult::Affected(
                    mysql_execute_on(&mut **transaction, &statement.sql, &statement.params).await?,
                ),
            };
            check_result_size(convert_result(spec, result)?)
        }
        TxPlan::CreateBatch(statements) => {
            let mut total = 0u64;
            for statement in &statements {
                total += mysql_execute_on(
                    &mut **transaction,
                    &statement.sql,
                    &statement.params,
                )
                .await?;
            }
            Ok(json!({ "rowsAffected": total }))
        }
    }
}

async fn postgres_tx_spec(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    spec: &DbOperationSpec,
) -> Result<JsonValue, DbError> {
    match prepare_tx_plan(DriverKind::Postgres, spec)? {
        TxPlan::Single { kind, statement } => {
            let result = match kind {
                StatementKind::Query => StatementResult::Rows(
                    postgres_query_on(&mut **transaction, &statement.sql, &statement.params)
                        .await?,
                ),
                StatementKind::Execute => StatementResult::Affected(
                    postgres_execute_on(&mut **transaction, &statement.sql, &statement.params)
                        .await?,
                ),
            };
            check_result_size(convert_result(spec, result)?)
        }
        TxPlan::CreateBatch(statements) => {
            let mut total = 0u64;
            for statement in &statements {
                total += postgres_execute_on(
                    &mut **transaction,
                    &statement.sql,
                    &statement.params,
                )
                .await?;
            }
            Ok(json!({ "rowsAffected": total }))
        }
    }
}

async fn run_transaction_actor(
    slot: PoolSlot,
    driver: DriverKind,
    receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    event_tx: std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<Mutex<BTreeMap<u64, TxHandle>>>,
) {
    if cancel.is_cancelled() {
        remove_tx(&transactions, tx_id);
        send_completion(&event_tx, op_id, request_id, Err(DbErrorKind::Canceled.into()));
        return;
    }
    let acquired = match slot.acquire(&cancel).await {
        Ok(acquired) => acquired,
        Err(err) => {
            remove_tx(&transactions, tx_id);
            send_completion(&event_tx, op_id, request_id, Err(err));
            return;
        }
    };
    match (driver, acquired) {
        (DriverKind::Sqlite, AcquiredConn::Sqlite(pooled)) => {
            run_sqlite_transaction(
                pooled, receiver, event_tx, op_id, request_id, tx_id, cancel, transactions,
            )
            .await
        }
        (DriverKind::MySql, AcquiredConn::MySql(pooled)) => {
            run_mysql_transaction(
                pooled, receiver, event_tx, op_id, request_id, tx_id, cancel, transactions,
            )
            .await
        }
        (DriverKind::Postgres, AcquiredConn::Postgres(pooled)) => {
            run_postgres_transaction(
                pooled, receiver, event_tx, op_id, request_id, tx_id, cancel, transactions,
            )
            .await
        }
        _ => {
            remove_tx(&transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::OperationFailed.into()),
            );
        }
    }
}

async fn run_sqlite_transaction(
    mut pooled: PooledConn<SqliteFactory>,
    mut receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    event_tx: std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<Mutex<BTreeMap<u64, TxHandle>>>,
) {
    #[cfg(test)]
    if race_cancel(&cancel, async {
        test_tx_delay(tx_id, TestTxPhase::Begin).await;
    })
    .await
    .is_none()
    {
        remove_tx(&transactions, tx_id);
        send_completion(
            &event_tx,
            op_id,
            request_id,
            Err(DbErrorKind::Canceled.into()),
        );
        return;
    }
    let transaction = match race_cancel(
        &cancel,
        pooled.conn_mut().connection.unchecked_transaction(),
    )
    .await
    {
        Some(Ok(transaction)) => transaction,
        Some(Err(err)) => {
            remove_tx(&transactions, tx_id);
            send_completion(&event_tx, op_id, request_id, Err(map_turso_error(err)));
            return;
        }
        None => {
            remove_tx(&transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::Canceled.into()),
            );
            return;
        }
    };
    if cancel.is_cancelled() {
        drop(transaction);
        remove_tx(&transactions, tx_id);
        send_completion(
            &event_tx,
            op_id,
            request_id,
            Err(DbErrorKind::Canceled.into()),
        );
        return;
    }
    if event_tx
        .send(WorkerEvent::DbComplete(DbCompletion {
            op_id,
            request_id,
            result: Ok(json!({ "txId": tx_id })),
        }))
        .is_err()
    {
        drop(transaction);
        remove_tx(&transactions, tx_id);
        return;
    }
    let end = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break None,
            command = receiver.recv() => {
                let Some(command) = command else { break None; };
                match command {
                    TxCommand::Operation { request_id: req, op_id: op, spec } => {
                        let outcome = {
                            let future = sqlite_tx_spec(&transaction, &spec);
                            tokio::pin!(future);
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => None,
                                result = &mut future => Some(result),
                            }
                        };
                        let Some(result) = outcome else { break None; };
                        if event_tx
                            .send(WorkerEvent::DbComplete(DbCompletion {
                                op_id: op,
                                request_id: req,
                                result,
                            }))
                            .is_err()
                        {
                            break None;
                        }
                    }
                    TxCommand::Commit { request_id: req, op_id: op } => {
                        break Some((true, req, op));
                    }
                    TxCommand::Rollback { request_id: req, op_id: op } => {
                        break Some((false, req, op));
                    }
                }
            }
        }
    };
    match end {
        Some((commit, req, op)) => {
            #[cfg(test)]
            if race_cancel(&cancel, async {
                test_tx_delay(tx_id, TestTxPhase::Terminal).await;
            })
            .await
            .is_none()
            {
                drop(transaction);
                drop(pooled);
                remove_tx(&transactions, tx_id);
                return;
            }
            if cancel.is_cancelled() {
                drop(transaction);
                drop(pooled);
                remove_tx(&transactions, tx_id);
                return;
            }
            let result = if commit {
                race_cancel(&cancel, transaction.commit())
                    .await
                    .map(|res| res.map(|_| JsonValue::Null).map_err(map_turso_error))
            } else {
                race_cancel(&cancel, transaction.rollback())
                    .await
                    .map(|res| res.map(|_| JsonValue::Null).map_err(map_turso_error))
            };
            match result {
                Some(Ok(value)) => {
                    if cancel.is_cancelled() {
                        drop(pooled);
                        remove_tx(&transactions, tx_id);
                    } else {
                        pooled.release();
                        remove_tx(&transactions, tx_id);
                        send_completion(&event_tx, op, req, Ok(value));
                    }
                }
                Some(Err(err)) => {
                    drop(pooled);
                    remove_tx(&transactions, tx_id);
                    if !cancel.is_cancelled() {
                        send_completion(&event_tx, op, req, Err(err));
                    }
                }
                None => {
                    drop(pooled);
                    remove_tx(&transactions, tx_id);
                }
            }
        }
        None => {
            drop(transaction);
            drop(pooled);
            remove_tx(&transactions, tx_id);
        }
    }
}

async fn run_mysql_transaction(
    mut pooled: PooledConn<MySqlFactory>,
    mut receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    event_tx: std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<Mutex<BTreeMap<u64, TxHandle>>>,
) {
    #[cfg(test)]
    if race_cancel(&cancel, async {
        test_tx_delay(tx_id, TestTxPhase::Begin).await;
    })
    .await
    .is_none()
    {
        remove_tx(&transactions, tx_id);
        send_completion(
            &event_tx,
            op_id,
            request_id,
            Err(DbErrorKind::Canceled.into()),
        );
        return;
    }
    let mut transaction = match race_cancel(
        &cancel,
        SqlxConnection::begin(&mut pooled.conn_mut().connection),
    )
    .await
    {
        Some(Ok(transaction)) => transaction,
        Some(Err(err)) => {
            remove_tx(&transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbError::from(classify_sqlx_error(&err))),
            );
            return;
        }
        None => {
            remove_tx(&transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::Canceled.into()),
            );
            return;
        }
    };
    if cancel.is_cancelled() {
        drop(transaction);
        remove_tx(&transactions, tx_id);
        send_completion(
            &event_tx,
            op_id,
            request_id,
            Err(DbErrorKind::Canceled.into()),
        );
        return;
    }
    if event_tx
        .send(WorkerEvent::DbComplete(DbCompletion {
            op_id,
            request_id,
            result: Ok(json!({ "txId": tx_id })),
        }))
        .is_err()
    {
        drop(transaction);
        remove_tx(&transactions, tx_id);
        return;
    }
    let end = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break None,
            command = receiver.recv() => {
                let Some(command) = command else { break None; };
                match command {
                    TxCommand::Operation { request_id: req, op_id: op, spec } => {
                        let outcome = {
                            let future = mysql_tx_spec(&mut transaction, &spec);
                            tokio::pin!(future);
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => None,
                                result = &mut future => Some(result),
                            }
                        };
                        let Some(result) = outcome else { break None; };
                        if event_tx
                            .send(WorkerEvent::DbComplete(DbCompletion {
                                op_id: op,
                                request_id: req,
                                result,
                            }))
                            .is_err()
                        {
                            break None;
                        }
                    }
                    TxCommand::Commit { request_id: req, op_id: op } => {
                        break Some((true, req, op));
                    }
                    TxCommand::Rollback { request_id: req, op_id: op } => {
                        break Some((false, req, op));
                    }
                }
            }
        }
    };
    match end {
        Some((commit, req, op)) => {
            #[cfg(test)]
            if race_cancel(&cancel, async {
                test_tx_delay(tx_id, TestTxPhase::Terminal).await;
            })
            .await
            .is_none()
            {
                drop(transaction);
                drop(pooled);
                remove_tx(&transactions, tx_id);
                return;
            }
            if cancel.is_cancelled() {
                drop(transaction);
                drop(pooled);
                remove_tx(&transactions, tx_id);
                return;
            }
            let result = if commit {
                race_cancel(&cancel, transaction.commit()).await.map(|res| {
                    res.map(|_| JsonValue::Null)
                        .map_err(|err| DbError::from(classify_sqlx_error(&err)))
                })
            } else {
                race_cancel(&cancel, transaction.rollback()).await.map(|res| {
                    res.map(|_| JsonValue::Null)
                        .map_err(|err| DbError::from(classify_sqlx_error(&err)))
                })
            };
            match result {
                Some(Ok(value)) => {
                    if cancel.is_cancelled() {
                        drop(pooled);
                        remove_tx(&transactions, tx_id);
                    } else {
                        pooled.release();
                        remove_tx(&transactions, tx_id);
                        send_completion(&event_tx, op, req, Ok(value));
                    }
                }
                Some(Err(err)) => {
                    drop(pooled);
                    remove_tx(&transactions, tx_id);
                    if !cancel.is_cancelled() {
                        send_completion(&event_tx, op, req, Err(err));
                    }
                }
                None => {
                    drop(pooled);
                    remove_tx(&transactions, tx_id);
                }
            }
        }
        None => {
            drop(transaction);
            drop(pooled);
            remove_tx(&transactions, tx_id);
        }
    }
}

async fn run_postgres_transaction(
    mut pooled: PooledConn<PgFactory>,
    mut receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    event_tx: std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<Mutex<BTreeMap<u64, TxHandle>>>,
) {
    #[cfg(test)]
    if race_cancel(&cancel, async {
        test_tx_delay(tx_id, TestTxPhase::Begin).await;
    })
    .await
    .is_none()
    {
        remove_tx(&transactions, tx_id);
        send_completion(
            &event_tx,
            op_id,
            request_id,
            Err(DbErrorKind::Canceled.into()),
        );
        return;
    }
    let mut transaction = match race_cancel(
        &cancel,
        SqlxConnection::begin(&mut pooled.conn_mut().connection),
    )
    .await
    {
        Some(Ok(transaction)) => transaction,
        Some(Err(err)) => {
            remove_tx(&transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbError::from(classify_sqlx_error(&err))),
            );
            return;
        }
        None => {
            remove_tx(&transactions, tx_id);
            send_completion(
                &event_tx,
                op_id,
                request_id,
                Err(DbErrorKind::Canceled.into()),
            );
            return;
        }
    };
    if cancel.is_cancelled() {
        drop(transaction);
        remove_tx(&transactions, tx_id);
        send_completion(
            &event_tx,
            op_id,
            request_id,
            Err(DbErrorKind::Canceled.into()),
        );
        return;
    }
    if event_tx
        .send(WorkerEvent::DbComplete(DbCompletion {
            op_id,
            request_id,
            result: Ok(json!({ "txId": tx_id })),
        }))
        .is_err()
    {
        drop(transaction);
        remove_tx(&transactions, tx_id);
        return;
    }
    let end = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break None,
            command = receiver.recv() => {
                let Some(command) = command else { break None; };
                match command {
                    TxCommand::Operation { request_id: req, op_id: op, spec } => {
                        let outcome = {
                            let future = postgres_tx_spec(&mut transaction, &spec);
                            tokio::pin!(future);
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => None,
                                result = &mut future => Some(result),
                            }
                        };
                        let Some(result) = outcome else { break None; };
                        if event_tx
                            .send(WorkerEvent::DbComplete(DbCompletion {
                                op_id: op,
                                request_id: req,
                                result,
                            }))
                            .is_err()
                        {
                            break None;
                        }
                    }
                    TxCommand::Commit { request_id: req, op_id: op } => {
                        break Some((true, req, op));
                    }
                    TxCommand::Rollback { request_id: req, op_id: op } => {
                        break Some((false, req, op));
                    }
                }
            }
        }
    };
    match end {
        Some((commit, req, op)) => {
            #[cfg(test)]
            if race_cancel(&cancel, async {
                test_tx_delay(tx_id, TestTxPhase::Terminal).await;
            })
            .await
            .is_none()
            {
                drop(transaction);
                drop(pooled);
                remove_tx(&transactions, tx_id);
                return;
            }
            if cancel.is_cancelled() {
                drop(transaction);
                drop(pooled);
                remove_tx(&transactions, tx_id);
                return;
            }
            let result = if commit {
                race_cancel(&cancel, transaction.commit()).await.map(|res| {
                    res.map(|_| JsonValue::Null)
                        .map_err(|err| DbError::from(classify_sqlx_error(&err)))
                })
            } else {
                race_cancel(&cancel, transaction.rollback()).await.map(|res| {
                    res.map(|_| JsonValue::Null)
                        .map_err(|err| DbError::from(classify_sqlx_error(&err)))
                })
            };
            match result {
                Some(Ok(value)) => {
                    if cancel.is_cancelled() {
                        drop(pooled);
                        remove_tx(&transactions, tx_id);
                    } else {
                        pooled.release();
                        remove_tx(&transactions, tx_id);
                        send_completion(&event_tx, op, req, Ok(value));
                    }
                }
                Some(Err(err)) => {
                    drop(pooled);
                    remove_tx(&transactions, tx_id);
                    if !cancel.is_cancelled() {
                        send_completion(&event_tx, op, req, Err(err));
                    }
                }
                None => {
                    drop(pooled);
                    remove_tx(&transactions, tx_id);
                }
            }
        }
        None => {
            drop(transaction);
            drop(pooled);
            remove_tx(&transactions, tx_id);
        }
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

    async fn recv_db(rx: &std::sync::mpsc::Receiver<crate::worker::WorkerEvent>) -> DbCompletion {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            match rx.try_recv() {
                Ok(crate::worker::WorkerEvent::DbComplete(completion)) => return completion,
                Ok(_) => continue,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if std::time::Instant::now() >= deadline {
                        panic!("db completion timeout");
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("db completion channel closed")
                }
            }
        }
    }

    fn tx_command_operation(
        request_id: u64,
        op_id: u64,
        spec: DbOperationSpec,
    ) -> TxCommand {
        TxCommand::Operation {
            request_id,
            op_id,
            spec,
        }
    }

    #[tokio::test]
    async fn transaction_commit_rollback_and_callback_commands() {
        let dir = tempfile::tempdir().unwrap();
        let primary = dir.path().join("primary.db");
        let read1 = dir.path().join("read1.db");
        let manager = make_manager(vec![db_config(
            "main",
            &file_dsn(&primary),
            vec![file_dsn(&read1)],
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
        let (event_tx, event_rx) = std::sync::mpsc::channel::<crate::worker::WorkerEvent>();

        // commit path
        manager.start_transaction(
            event_tx.clone(),
            1,
            100,
            10,
            "main",
            CancellationToken::new(),
        );
        let begin = recv_db(&event_rx).await;
        assert_eq!(begin.op_id, 1);
        assert_eq!(begin.request_id, 100);
        assert_eq!(begin.result.unwrap(), json!({"txId": 10}));

        manager
            .send_tx_command(
                10,
                tx_command_operation(
                    101,
                    1,
                    create(
                        "items",
                        vec![json!({"id": "t1", "name": "tx", "n": 1, "score": 2.0})],
                    ),
                ),
            )
            .unwrap();
        let inserted = recv_db(&event_rx).await;
        assert_eq!(inserted.request_id, 101);
        assert_eq!(inserted.result.unwrap(), json!({"rowsAffected": 1}));

        manager
            .send_tx_command(10, tx_command_operation(102, 1, find("items")))
            .unwrap();
        let found = recv_db(&event_rx).await;
        assert_eq!(found.result.unwrap()[0]["id"], json!("t1"));

        manager
            .send_tx_command(
                10,
                TxCommand::Commit {
                    request_id: 103,
                    op_id: 1,
                },
            )
            .unwrap();
        let committed = recv_db(&event_rx).await;
        assert_eq!(committed.result.unwrap(), JsonValue::Null);
        assert_eq!(
            manager
                .send_tx_command(
                    10,
                    TxCommand::Commit {
                        request_id: 104,
                        op_id: 1,
                    },
                )
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result.as_array().unwrap().len(), 1);
        assert_eq!(result[0]["id"], json!("t1"));

        // rollback path
        manager.start_transaction(
            event_tx.clone(),
            2,
            200,
            11,
            "main",
            CancellationToken::new(),
        );
        let begin = recv_db(&event_rx).await;
        assert_eq!(begin.result.unwrap(), json!({"txId": 11}));
        manager
            .send_tx_command(
                11,
                tx_command_operation(
                    201,
                    2,
                    create("items", vec![json!({"id": "t2", "name": "rollback", "n": 2, "score": 1.0})]),
                ),
            )
            .unwrap();
        assert_eq!(
            recv_db(&event_rx).await.result.unwrap(),
            json!({"rowsAffected": 1})
        );
        manager
            .send_tx_command(
                11,
                TxCommand::Rollback {
                    request_id: 202,
                    op_id: 2,
                },
            )
            .unwrap();
        assert_eq!(recv_db(&event_rx).await.result.unwrap(), JsonValue::Null);
        assert_eq!(
            manager
                .send_tx_command(
                    11,
                    TxCommand::Rollback {
                        request_id: 203,
                        op_id: 2,
                    },
                )
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result.as_array().unwrap().len(), 1);

        // rollback after an operation error
        manager.start_transaction(
            event_tx.clone(),
            3,
            300,
            12,
            "main",
            CancellationToken::new(),
        );
        let _ = recv_db(&event_rx).await;
        manager
            .send_tx_command(12, tx_command_operation(301, 3, exec("NOT VALID SQL")))
            .unwrap();
        let failed = recv_db(&event_rx).await;
        assert_eq!(failed.result.unwrap_err().kind, DbErrorKind::OperationFailed);
        manager
            .send_tx_command(
                12,
                TxCommand::Rollback {
                    request_id: 302,
                    op_id: 3,
                },
            )
            .unwrap();
        assert_eq!(recv_db(&event_rx).await.result.unwrap(), JsonValue::Null);

        assert_eq!(
            manager
                .send_tx_command(
                    999,
                    TxCommand::Rollback {
                        request_id: 1,
                        op_id: 1,
                    },
                )
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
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
        let (event_tx, event_rx) = std::sync::mpsc::channel::<crate::worker::WorkerEvent>();

        // pre-canceled token fails begin closed
        let canceled = CancellationToken::new();
        canceled.cancel();
        manager.start_transaction(event_tx.clone(), 20, 200, 20, "main", canceled);
        let begin = recv_db(&event_rx).await;
        assert_eq!(begin.result.unwrap_err().kind, DbErrorKind::Canceled);
        assert_eq!(
            manager
                .send_tx_command(
                    20,
                    TxCommand::Operation {
                        request_id: 201,
                        op_id: 20,
                        spec: find("items"),
                    },
                )
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );

        // cancel_operation_transactions closes an active transaction without commit
        manager.start_transaction(
            event_tx.clone(),
            21,
            210,
            21,
            "main",
            CancellationToken::new(),
        );
        assert_eq!(
            recv_db(&event_rx).await.result.unwrap(),
            json!({"txId": 21})
        );
        manager
            .send_tx_command(
                21,
                tx_command_operation(211, 21, create("items", vec![json!({"id": "c1"})])),
            )
            .unwrap();
        assert_eq!(
            recv_db(&event_rx).await.result.unwrap(),
            json!({"rowsAffected": 1})
        );
        manager.cancel_operation_transactions(21);
        assert_eq!(
            manager
                .send_tx_command(
                    21,
                    TxCommand::Rollback {
                        request_id: 212,
                        op_id: 21,
                    },
                )
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        let result = manager
            .execute_operation("main", DbMode::Auto, &find("items"), &cancel)
            .await
            .unwrap();
        assert_eq!(result, json!([]));

        // cancel_transaction closes the transaction directly
        manager.start_transaction(
            event_tx.clone(),
            22,
            220,
            22,
            "main",
            CancellationToken::new(),
        );
        let _ = recv_db(&event_rx).await;
        manager.cancel_transaction(22);
        assert_eq!(
            manager
                .send_tx_command(
                    22,
                    TxCommand::Commit {
                        request_id: 221,
                        op_id: 22,
                    },
                )
                .unwrap_err()
                .kind,
            DbErrorKind::TransactionClosed
        );
    }

    fn sqlite_write_pool_idle(manager: &DatabaseManager, name: &str) -> usize {
        let runtime = manager.connections.get(name).expect("connection");
        let slot = runtime.write_pool.as_ref().expect("write pool");
        match slot {
            PoolSlot::Sqlite { cell, .. } => cell.get().map_or(0, |pool| pool.idle_count()),
            _ => panic!("expected sqlite write pool"),
        }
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
        let (event_tx, event_rx) = std::sync::mpsc::channel::<crate::worker::WorkerEvent>();
        let op_token = CancellationToken::new();
        manager.start_transaction(event_tx.clone(), 30, 300, 1030, "main", op_token.clone());
        let begin = recv_db(&event_rx).await;
        assert_eq!(begin.result.unwrap(), json!({"txId": 1030}));
        manager
            .send_tx_command(
                1030,
                tx_command_operation(301, 30, create("items", vec![json!({"id": "ghost"})])),
            )
            .unwrap();
        let inserted = recv_db(&event_rx).await;
        assert_eq!(inserted.result.unwrap(), json!({"rowsAffected": 1}));

        set_test_tx_delay(1030, TestTxPhase::Terminal, Duration::from_millis(250));
        manager
            .send_tx_command(
                1030,
                TxCommand::Commit {
                    request_id: 302,
                    op_id: 30,
                },
            )
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        op_token.cancel();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            event_rx.try_recv().is_err(),
            "canceled commit must not send a completion"
        );
        assert_eq!(
            sqlite_write_pool_idle(&manager, "main"),
            0,
            "canceled terminal connection must be discarded"
        );
        clear_test_tx_delays();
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
        let (event_tx, event_rx) = std::sync::mpsc::channel::<crate::worker::WorkerEvent>();
        let op_token = CancellationToken::new();
        set_test_tx_delay(1031, TestTxPhase::Begin, Duration::from_millis(250));
        manager.start_transaction(event_tx.clone(), 31, 310, 1031, "main", op_token.clone());
        tokio::time::sleep(Duration::from_millis(50)).await;
        op_token.cancel();
        let begin = recv_db(&event_rx).await;
        assert_eq!(begin.result.unwrap_err().kind, DbErrorKind::Canceled);
        clear_test_tx_delays();
        assert_eq!(
            sqlite_write_pool_idle(&manager, "main"),
            0,
            "canceled begin connection must be discarded"
        );
        assert_eq!(
            manager
                .send_tx_command(
                    1031,
                    TxCommand::Rollback {
                        request_id: 311,
                        op_id: 31,
                    },
                )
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
        let (event_tx, event_rx) = std::sync::mpsc::channel::<crate::worker::WorkerEvent>();
        manager.start_transaction(
            event_tx.clone(),
            32,
            320,
            1032,
            "main",
            CancellationToken::new(),
        );
        assert_eq!(
            recv_db(&event_rx).await.result.unwrap(),
            json!({"txId": 1032})
        );
        manager
            .send_tx_command(
                1032,
                tx_command_operation(
                    321,
                    32,
                    create(
                        "children",
                        vec![json!({"id": "c1", "parent_id": "missing-parent"})],
                    ),
                ),
            )
            .unwrap();
        assert_eq!(
            recv_db(&event_rx).await.result.unwrap(),
            json!({"rowsAffected": 1})
        );
        manager
            .send_tx_command(
                1032,
                TxCommand::Commit {
                    request_id: 322,
                    op_id: 32,
                },
            )
            .unwrap();
        let committed = recv_db(&event_rx).await;
        let err = committed.result.unwrap_err();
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
}
