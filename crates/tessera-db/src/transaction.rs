//! Cancellable transaction actor and manager transaction API.

use crate::error::{DbError, DbErrorKind};
use crate::manager::{
    AcquiredConn, DatabaseManager, PoolSlot, StatementKind, StatementResult, check_result_size,
};
use crate::mysql::{MySqlFactory, mysql_execute_on, mysql_query_on};
use crate::pool::PooledConn;
use crate::postgres::{PgFactory, postgres_execute_on, postgres_query_on};
use crate::query::{
    DbMode, DbOperationSpec, DriverKind, SqlStatement, render_create_rows, render_operation,
};
use crate::sqlite::{
    SqliteFactory, map_turso_error, sqlite_execute_on_cancellable, sqlite_query_on_cancellable,
};
use crate::sqlx_common::classify_sqlx_error;
use serde_json::{Value as JsonValue, json};
use sqlx::Connection as SqlxConnection;
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::time::Duration;
use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub(crate) struct TxHandle {
    sender: tokio_mpsc::UnboundedSender<TxCommand>,
    op_id: u64,
    cancel: CancellationToken,
}

pub(crate) enum TxCommand {
    Operation {
        spec: DbOperationSpec,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<JsonValue, DbError>>,
    },
    Commit {
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<(), DbError>>,
    },
    Rollback {
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<(), DbError>>,
    },
}

pub(crate) struct TransactionRegistry {
    transactions: Mutex<BTreeMap<u64, TxHandle>>,
}

impl TransactionRegistry {
    pub(crate) fn new() -> Self {
        Self {
            transactions: Mutex::new(BTreeMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<u64, TxHandle>> {
        self.transactions
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn insert(&self, tx_id: u64, handle: TxHandle) -> bool {
        let mut transactions = self.lock();
        if transactions.contains_key(&tx_id) {
            return false;
        }
        transactions.insert(tx_id, handle);
        true
    }

    pub(crate) fn remove(&self, tx_id: u64) -> Option<TxHandle> {
        self.lock().remove(&tx_id)
    }

    pub(crate) fn cancel_transaction(&self, tx_id: u64) {
        let handle = self.remove(tx_id);
        if let Some(handle) = handle {
            handle.cancel.cancel();
        }
    }

    pub(crate) fn cancel_operation(&self, op_id: u64) {
        let mut cancels = Vec::new();
        {
            let mut transactions = self.lock();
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

    pub(crate) fn cancel_all(&self) {
        let mut cancels = Vec::new();
        for (_, handle) in std::mem::take(&mut *self.lock()) {
            cancels.push(handle.cancel);
        }
        for cancel in cancels {
            cancel.cancel();
        }
    }

    fn sender(
        &self,
        tx_id: u64,
        terminal: bool,
    ) -> Result<tokio_mpsc::UnboundedSender<TxCommand>, DbError> {
        let mut transactions = self.lock();
        let Some(handle) = transactions.get(&tx_id) else {
            return Err(DbErrorKind::TransactionClosed.into());
        };
        let sender = handle.sender.clone();
        if terminal {
            transactions.remove(&tx_id);
        }
        Ok(sender)
    }
}

impl Drop for TransactionRegistry {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

impl DatabaseManager {
    pub fn allocate_tx_id(&self) -> u64 {
        loop {
            let id = self.next_tx_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }

    pub async fn begin_transaction(
        &self,
        connection: &str,
        tx_id: u64,
        op_id: u64,
        cancel: &CancellationToken,
    ) -> Result<(), DbError> {
        if cancel.is_cancelled() {
            return Err(DbErrorKind::Canceled.into());
        }
        let _permit = self.try_operation_permit()?;
        let Some(runtime) = self.connections.get(connection) else {
            return Err(DbErrorKind::NotFound.into());
        };
        let Some(driver) = runtime.driver else {
            return Err(DbErrorKind::InvalidConfig.into());
        };
        let Some(slot) = runtime.write_pool.clone() else {
            return Err(DbErrorKind::InvalidConfig.into());
        };
        let tx_cancel = cancel.child_token();
        let (sender, receiver) = tokio_mpsc::unbounded_channel();
        if !self.transactions.insert(
            tx_id,
            TxHandle {
                sender,
                op_id,
                cancel: tx_cancel.clone(),
            },
        ) {
            return Err(DbErrorKind::InvalidArgument.into());
        }
        let (begin_tx, mut begin_rx) = oneshot::channel();
        let transactions = self.transactions.clone();
        self.runtime.spawn(run_transaction_actor(
            slot,
            driver,
            receiver,
            begin_tx,
            tx_id,
            tx_cancel,
            transactions,
        ));
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.cancel_transaction(tx_id);
                let _ = (&mut begin_rx).await;
                Err(DbErrorKind::Canceled.into())
            }
            res = &mut begin_rx => match res {
                Ok(result) => result,
                Err(_) => Err(DbErrorKind::OperationFailed.into()),
            },
        };
        if result.is_err() {
            self.transactions.remove(tx_id);
        }
        result
    }

    pub async fn transaction_operation(
        &self,
        tx_id: u64,
        spec: &DbOperationSpec,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, DbError> {
        if cancel.is_cancelled() {
            self.cancel_transaction(tx_id);
            return Err(DbErrorKind::Canceled.into());
        }
        let _permit = self.try_operation_permit()?;
        let (reply_tx, mut reply_rx) = oneshot::channel();
        self.send_tx_command(
            tx_id,
            TxCommand::Operation {
                spec: spec.clone(),
                cancel: cancel.clone(),
                reply: reply_tx,
            },
            false,
        )?;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.cancel_transaction(tx_id);
                let _ = (&mut reply_rx).await;
                Err(DbErrorKind::Canceled.into())
            }
            res = &mut reply_rx => match res {
                Ok(result) => result,
                Err(_) => Err(DbErrorKind::OperationFailed.into()),
            },
        };
        if let Err(err) = &result
            && matches!(err.kind, DbErrorKind::Canceled | DbErrorKind::TransactionClosed)
        {
            self.cancel_transaction(tx_id);
        }
        result
    }

    pub async fn commit_transaction(
        &self,
        tx_id: u64,
        cancel: &CancellationToken,
    ) -> Result<(), DbError> {
        if cancel.is_cancelled() {
            self.cancel_transaction(tx_id);
            return Err(DbErrorKind::Canceled.into());
        }
        let _permit = self.try_operation_permit()?;
        let (reply_tx, mut reply_rx) = oneshot::channel();
        self.send_tx_command(
            tx_id,
            TxCommand::Commit {
                cancel: cancel.clone(),
                reply: reply_tx,
            },
            true,
        )?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.cancel_transaction(tx_id);
                let _ = (&mut reply_rx).await;
                Err(DbErrorKind::Canceled.into())
            }
            res = &mut reply_rx => match res {
                Ok(result) => result,
                Err(_) => Err(DbErrorKind::OperationFailed.into()),
            },
        }
    }

    pub async fn rollback_transaction(
        &self,
        tx_id: u64,
        cancel: &CancellationToken,
    ) -> Result<(), DbError> {
        if cancel.is_cancelled() {
            self.cancel_transaction(tx_id);
            return Err(DbErrorKind::Canceled.into());
        }
        let _permit = self.try_operation_permit()?;
        let (reply_tx, mut reply_rx) = oneshot::channel();
        self.send_tx_command(
            tx_id,
            TxCommand::Rollback {
                cancel: cancel.clone(),
                reply: reply_tx,
            },
            true,
        )?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                self.cancel_transaction(tx_id);
                let _ = (&mut reply_rx).await;
                Err(DbErrorKind::Canceled.into())
            }
            res = &mut reply_rx => match res {
                Ok(result) => result,
                Err(_) => Err(DbErrorKind::OperationFailed.into()),
            },
        }
    }

    fn send_tx_command(
        &self,
        tx_id: u64,
        command: TxCommand,
        terminal: bool,
    ) -> Result<(), DbError> {
        let sender = self.transactions.sender(tx_id, terminal)?;
        if sender.send(command).is_err() {
            self.transactions.remove(tx_id);
            return Err(DbErrorKind::TransactionClosed.into());
        }
        Ok(())
    }

    pub fn cancel_transaction(&self, tx_id: u64) {
        self.transactions.cancel_transaction(tx_id);
    }

    pub fn cancel_operation_transactions(&self, op_id: u64) {
        self.transactions.cancel_operation(op_id);
    }

    pub fn cancel_all_transactions(&self) {
        self.transactions.cancel_all();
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
pub(crate) enum TestTxPhase {
    Begin,
    Terminal,
}

#[cfg(test)]
static TEST_TX_DELAYS: Mutex<Option<BTreeMap<(u64, TestTxPhase), Duration>>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_tx_delay(tx_id: u64, phase: TestTxPhase, delay: Duration) {
    let mut delays = TEST_TX_DELAYS
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    delays
        .get_or_insert_with(BTreeMap::new)
        .insert((tx_id, phase), delay);
}

#[cfg(test)]
pub(crate) fn clear_test_tx_delays() {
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

fn sqlite_tx_cancel_check(
    cancel: &CancellationToken,
    command_cancel: &CancellationToken,
) -> impl Fn() -> bool + Send + Sync + 'static {
    let cancel = cancel.clone();
    let command_cancel = command_cancel.clone();
    move || cancel.is_cancelled() || command_cancel.is_cancelled()
}

async fn sqlite_tx_spec(
    transaction: &turso::Connection,
    spec: &DbOperationSpec,
    cancel: &CancellationToken,
    command_cancel: &CancellationToken,
) -> Result<JsonValue, DbError> {
    match prepare_tx_plan(DriverKind::Sqlite, spec)? {
        TxPlan::Single { kind, statement } => {
            let result = match kind {
                StatementKind::Query => StatementResult::Rows(
                    sqlite_query_on_cancellable(
                        transaction,
                        &statement.sql,
                        &statement.params,
                        sqlite_tx_cancel_check(cancel, command_cancel),
                    )
                    .await?,
                ),
                StatementKind::Execute => StatementResult::Affected(
                    sqlite_execute_on_cancellable(
                        transaction,
                        &statement.sql,
                        &statement.params,
                        sqlite_tx_cancel_check(cancel, command_cancel),
                    )
                    .await?,
                ),
            };
            check_result_size(convert_result(spec, result)?)
        }
        TxPlan::CreateBatch(statements) => {
            let mut total = 0u64;
            for statement in &statements {
                total += sqlite_execute_on_cancellable(
                    transaction,
                    &statement.sql,
                    &statement.params,
                    sqlite_tx_cancel_check(cancel, command_cancel),
                )
                .await?;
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
                total +=
                    mysql_execute_on(&mut **transaction, &statement.sql, &statement.params).await?;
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
                total +=
                    postgres_execute_on(&mut **transaction, &statement.sql, &statement.params)
                        .await?;
            }
            Ok(json!({ "rowsAffected": total }))
        }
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
        (DbOperationSpec::Count { .. }, StatementResult::Rows(rows)) => {
            let value = rows
                .into_iter()
                .next()
                .and_then(|row| row.into_iter().next().map(|(_, value)| value));
            match value {
                None | Some(JsonValue::Null) => Ok(JsonValue::from(0)),
                Some(JsonValue::Number(number)) => Ok(JsonValue::Number(number)),
                Some(JsonValue::String(text)) => text
                    .parse::<i64>()
                    .map(JsonValue::from)
                    .or_else(|_| text.parse::<u64>().map(JsonValue::from))
                    .map_err(|_| DbError::from(DbErrorKind::OperationFailed)),
                Some(_) => Err(DbErrorKind::OperationFailed.into()),
            }
        }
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

async fn run_transaction_actor(
    slot: PoolSlot,
    driver: DriverKind,
    receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    begin_tx: oneshot::Sender<Result<(), DbError>>,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<TransactionRegistry>,
) {
    if cancel.is_cancelled() {
        transactions.remove(tx_id);
        let _ = begin_tx.send(Err(DbErrorKind::Canceled.into()));
        return;
    }
    let acquired = match race_cancel(&cancel, slot.acquire(&cancel)).await {
        Some(Ok(acquired)) => acquired,
        Some(Err(err)) => {
            transactions.remove(tx_id);
            let _ = begin_tx.send(Err(err));
            return;
        }
        None => {
            transactions.remove(tx_id);
            let _ = begin_tx.send(Err(DbErrorKind::Canceled.into()));
            return;
        }
    };
    match (driver, acquired) {
        (DriverKind::Sqlite, AcquiredConn::Sqlite(pooled)) => {
            run_sqlite_transaction(
                pooled,
                receiver,
                begin_tx,
                tx_id,
                cancel,
                transactions,
            )
            .await
        }
        (DriverKind::MySql, AcquiredConn::MySql(pooled)) => {
            run_mysql_transaction(pooled, receiver, begin_tx, tx_id, cancel, transactions).await
        }
        (DriverKind::Postgres, AcquiredConn::Postgres(pooled)) => {
            run_postgres_transaction(pooled, receiver, begin_tx, tx_id, cancel, transactions).await
        }
        _ => {
            transactions.remove(tx_id);
            let _ = begin_tx.send(Err(DbErrorKind::OperationFailed.into()));
        }
    }
}

fn send_begin_err(
    transactions: &Arc<TransactionRegistry>,
    tx_id: u64,
    begin_tx: oneshot::Sender<Result<(), DbError>>,
    err: DbError,
) {
    transactions.remove(tx_id);
    let _ = begin_tx.send(Err(err));
}

async fn run_sqlite_transaction(
    mut pooled: PooledConn<SqliteFactory>,
    mut receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    begin_tx: oneshot::Sender<Result<(), DbError>>,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<TransactionRegistry>,
) {
    #[cfg(test)]
    if race_cancel(&cancel, async {
        test_tx_delay(tx_id, TestTxPhase::Begin).await;
    })
    .await
    .is_none()
    {
        send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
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
            send_begin_err(&transactions, tx_id, begin_tx, map_turso_error(err));
            return;
        }
        None => {
            send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
            return;
        }
    };
    if cancel.is_cancelled() {
        send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
        return;
    }
    if begin_tx.send(Ok(())).is_err() {
        transactions.remove(tx_id);
        return;
    }
    let end = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break None,
            command = receiver.recv() => {
                let Some(command) = command else { break None; };
                match command {
                    TxCommand::Operation { spec, cancel: cmd_cancel, reply } => {
                        let result = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
                            _ = cmd_cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
                            result = sqlite_tx_spec(&transaction, &spec, &cancel, &cmd_cancel) => result,
                        };
                        let cancelled = cancel.is_cancelled() || cmd_cancel.is_cancelled();
                        let _ = reply.send(result);
                        if cancelled {
                            break None;
                        }
                    }
                    TxCommand::Commit { cancel: cmd_cancel, reply } => {
                        break Some((true, cmd_cancel, reply));
                    }
                    TxCommand::Rollback { cancel: cmd_cancel, reply } => {
                        break Some((false, cmd_cancel, reply));
                    }
                }
            }
        }
    };
    match end {
        Some((commit, cmd_cancel, reply)) => {
            #[cfg(test)]
            if race_cancel(&cancel, async {
                test_tx_delay(tx_id, TestTxPhase::Terminal).await;
            })
            .await
            .is_none()
            {
                drop(transaction);
                drop(pooled);
                transactions.remove(tx_id);
                let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                return;
            }
            if cancel.is_cancelled() || cmd_cancel.is_cancelled() {
                drop(transaction);
                drop(pooled);
                transactions.remove(tx_id);
                let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                return;
            }
            let result = if commit {
                let future = transaction.commit();
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    _ = cmd_cancel.cancelled() => None,
                    result = &mut future => Some(result.map(|_| ()).map_err(map_turso_error)),
                }
            } else {
                let future = transaction.rollback();
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    _ = cmd_cancel.cancelled() => None,
                    result = &mut future => Some(result.map(|_| ()).map_err(map_turso_error)),
                }
            };
            match result {
                Some(Ok(())) => {
                    pooled.release();
                    transactions.remove(tx_id);
                    let _ = reply.send(Ok(()));
                }
                Some(Err(err)) => {
                    drop(pooled);
                    transactions.remove(tx_id);
                    let _ = reply.send(Err(err));
                }
                None => {
                    drop(pooled);
                    transactions.remove(tx_id);
                    let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                }
            }
        }
        None => {
            drop(transaction);
            drop(pooled);
            transactions.remove(tx_id);
        }
    }
}

async fn run_mysql_transaction(
    mut pooled: PooledConn<MySqlFactory>,
    mut receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    begin_tx: oneshot::Sender<Result<(), DbError>>,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<TransactionRegistry>,
) {
    #[cfg(test)]
    if race_cancel(&cancel, async {
        test_tx_delay(tx_id, TestTxPhase::Begin).await;
    })
    .await
    .is_none()
    {
        send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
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
            send_begin_err(
                &transactions,
                tx_id,
                begin_tx,
                DbError::from(classify_sqlx_error(&err)),
            );
            return;
        }
        None => {
            send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
            return;
        }
    };
    if cancel.is_cancelled() {
        send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
        return;
    }
    if begin_tx.send(Ok(())).is_err() {
        transactions.remove(tx_id);
        return;
    }
    let end = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break None,
            command = receiver.recv() => {
                let Some(command) = command else { break None; };
                match command {
                    TxCommand::Operation { spec, cancel: cmd_cancel, reply } => {
                        let result = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
                            _ = cmd_cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
                            result = mysql_tx_spec(&mut transaction, &spec) => result,
                        };
                        let cancelled = cancel.is_cancelled() || cmd_cancel.is_cancelled();
                        let _ = reply.send(result);
                        if cancelled {
                            break None;
                        }
                    }
                    TxCommand::Commit { cancel: cmd_cancel, reply } => {
                        break Some((true, cmd_cancel, reply));
                    }
                    TxCommand::Rollback { cancel: cmd_cancel, reply } => {
                        break Some((false, cmd_cancel, reply));
                    }
                }
            }
        }
    };
    match end {
        Some((commit, cmd_cancel, reply)) => {
            #[cfg(test)]
            if race_cancel(&cancel, async {
                test_tx_delay(tx_id, TestTxPhase::Terminal).await;
            })
            .await
            .is_none()
            {
                drop(transaction);
                drop(pooled);
                transactions.remove(tx_id);
                let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                return;
            }
            if cancel.is_cancelled() || cmd_cancel.is_cancelled() {
                drop(transaction);
                drop(pooled);
                transactions.remove(tx_id);
                let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                return;
            }
            let result = if commit {
                let future = transaction.commit();
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    _ = cmd_cancel.cancelled() => None,
                    result = &mut future => Some(result.map(|_| ()).map_err(|err| DbError::from(classify_sqlx_error(&err)))),
                }
            } else {
                let future = transaction.rollback();
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    _ = cmd_cancel.cancelled() => None,
                    result = &mut future => Some(result.map(|_| ()).map_err(|err| DbError::from(classify_sqlx_error(&err)))),
                }
            };
            match result {
                Some(Ok(())) => {
                    pooled.release();
                    transactions.remove(tx_id);
                    let _ = reply.send(Ok(()));
                }
                Some(Err(err)) => {
                    drop(pooled);
                    transactions.remove(tx_id);
                    let _ = reply.send(Err(err));
                }
                None => {
                    drop(pooled);
                    transactions.remove(tx_id);
                    let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                }
            }
        }
        None => {
            drop(transaction);
            drop(pooled);
            transactions.remove(tx_id);
        }
    }
}

async fn run_postgres_transaction(
    mut pooled: PooledConn<PgFactory>,
    mut receiver: tokio_mpsc::UnboundedReceiver<TxCommand>,
    begin_tx: oneshot::Sender<Result<(), DbError>>,
    tx_id: u64,
    cancel: CancellationToken,
    transactions: Arc<TransactionRegistry>,
) {
    #[cfg(test)]
    if race_cancel(&cancel, async {
        test_tx_delay(tx_id, TestTxPhase::Begin).await;
    })
    .await
    .is_none()
    {
        send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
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
            send_begin_err(
                &transactions,
                tx_id,
                begin_tx,
                DbError::from(classify_sqlx_error(&err)),
            );
            return;
        }
        None => {
            send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
            return;
        }
    };
    if cancel.is_cancelled() {
        send_begin_err(&transactions, tx_id, begin_tx, DbErrorKind::Canceled.into());
        return;
    }
    if begin_tx.send(Ok(())).is_err() {
        transactions.remove(tx_id);
        return;
    }
    let end = loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => break None,
            command = receiver.recv() => {
                let Some(command) = command else { break None; };
                match command {
                    TxCommand::Operation { spec, cancel: cmd_cancel, reply } => {
                        let result = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
                            _ = cmd_cancel.cancelled() => Err(DbErrorKind::Canceled.into()),
                            result = postgres_tx_spec(&mut transaction, &spec) => result,
                        };
                        let cancelled = cancel.is_cancelled() || cmd_cancel.is_cancelled();
                        let _ = reply.send(result);
                        if cancelled {
                            break None;
                        }
                    }
                    TxCommand::Commit { cancel: cmd_cancel, reply } => {
                        break Some((true, cmd_cancel, reply));
                    }
                    TxCommand::Rollback { cancel: cmd_cancel, reply } => {
                        break Some((false, cmd_cancel, reply));
                    }
                }
            }
        }
    };
    match end {
        Some((commit, cmd_cancel, reply)) => {
            #[cfg(test)]
            if race_cancel(&cancel, async {
                test_tx_delay(tx_id, TestTxPhase::Terminal).await;
            })
            .await
            .is_none()
            {
                drop(transaction);
                drop(pooled);
                transactions.remove(tx_id);
                let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                return;
            }
            if cancel.is_cancelled() || cmd_cancel.is_cancelled() {
                drop(transaction);
                drop(pooled);
                transactions.remove(tx_id);
                let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                return;
            }
            let result = if commit {
                let future = transaction.commit();
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    _ = cmd_cancel.cancelled() => None,
                    result = &mut future => Some(result.map(|_| ()).map_err(|err| DbError::from(classify_sqlx_error(&err)))),
                }
            } else {
                let future = transaction.rollback();
                tokio::pin!(future);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    _ = cmd_cancel.cancelled() => None,
                    result = &mut future => Some(result.map(|_| ()).map_err(|err| DbError::from(classify_sqlx_error(&err)))),
                }
            };
            match result {
                Some(Ok(())) => {
                    pooled.release();
                    transactions.remove(tx_id);
                    let _ = reply.send(Ok(()));
                }
                Some(Err(err)) => {
                    drop(pooled);
                    transactions.remove(tx_id);
                    let _ = reply.send(Err(err));
                }
                None => {
                    drop(pooled);
                    transactions.remove(tx_id);
                    let _ = reply.send(Err(DbErrorKind::Canceled.into()));
                }
            }
        }
        None => {
            drop(transaction);
            drop(pooled);
            transactions.remove(tx_id);
        }
    }
}
