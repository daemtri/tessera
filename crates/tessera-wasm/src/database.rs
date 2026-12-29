//! Host implementation of the `tessera:database@0.1.0` WIT interface.

use std::future::Future;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value as JsonValue};
use tessera_db::{
    DatabaseManager, DbError, DbErrorKind, DbMode, DbOperationSpec, DbValue, MAX_RESULT_BYTES,
    db_value_to_json_arg,
};
use tokio_util::sync::CancellationToken;
use wasmtime::component::{Accessor, Resource, ResourceTable, StreamReader};

mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "database-imports",
        with: {
            "tessera:database/database.connection": crate::database::DbConnectionResource,
            "tessera:database/database.transaction": crate::database::DbTransactionResource,
        },
    });
}

use bindings::tessera::database::database as wit;

async fn run_db_future<T: Send + 'static>(
    runtime: tokio::runtime::Handle,
    future: impl Future<Output = Result<T, DbError>> + Send + 'static,
    cancel: &CancellationToken,
) -> Result<T, wit::Error> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    runtime.spawn(async move {
        let _ = tx.send(future.await);
    });
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(wit::Error::Canceled),
        result = rx => match result {
            Ok(result) => result.map_err(map_db_error),
            Err(_) => Err(wit::Error::OperationFailed),
        },
    }
}

pub struct DbConnectionResource {
    name: String,
    mode: DbMode,
    active_tx: Arc<Mutex<Option<u64>>>,
}

pub struct DbTransactionResource {
    manager: Arc<DatabaseManager>,
    tx_id: u64,
    active_tx: Arc<Mutex<Option<u64>>>,
}

impl Drop for DbTransactionResource {
    fn drop(&mut self) {
        self.manager.cancel_transaction(self.tx_id);
        clear_active_tx(&self.active_tx, self.tx_id);
    }
}

fn clear_active_tx(active_tx: &Arc<Mutex<Option<u64>>>, tx_id: u64) {
    let mut active = active_tx
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if *active == Some(tx_id) {
        *active = None;
    }
}

pub(crate) struct DatabaseView<'a> {
    databases: &'a Arc<DatabaseManager>,
    cancel: &'a CancellationToken,
    table: &'a mut ResourceTable,
}

impl<'a> DatabaseView<'a> {
    pub(crate) fn new(
        databases: &'a Arc<DatabaseManager>,
        cancel: &'a CancellationToken,
        table: &'a mut ResourceTable,
    ) -> Self {
        Self {
            databases,
            cancel,
            table,
        }
    }
}

fn wit_value_to_db_value(value: wit::Value) -> Result<DbValue, DbError> {
    match value {
        wit::Value::Null => Ok(DbValue::Null),
        wit::Value::Boolean(flag) => Ok(DbValue::Bool(flag)),
        wit::Value::Integer(integer) => Ok(DbValue::Int(integer)),
        wit::Value::Float(float) if float.is_finite() => Ok(DbValue::Float(float)),
        wit::Value::Float(_) => Err(DbErrorKind::InvalidType.into()),
        wit::Value::Text(text) => Ok(DbValue::Text(text)),
        wit::Value::Json(_) => Err(DbErrorKind::InvalidType.into()),
    }
}

fn params_to_db_values(params: Vec<wit::Value>) -> Result<Vec<DbValue>, DbError> {
    params.into_iter().map(wit_value_to_db_value).collect()
}

fn params_to_args(params: Vec<wit::Value>) -> Result<Vec<JsonValue>, DbError> {
    let values = params_to_db_values(params)?;
    values.iter().map(db_value_to_json_arg).collect()
}

fn json_value_to_wit_value(value: &JsonValue) -> wit::Value {
    match value {
        JsonValue::Null => wit::Value::Null,
        JsonValue::Bool(flag) => wit::Value::Boolean(*flag),
        JsonValue::Number(number) => {
            if let Some(integer) = number.as_i64() {
                wit::Value::Integer(integer)
            } else if let Some(float) = number.as_f64() {
                if float.is_finite() {
                    wit::Value::Float(float)
                } else {
                    wit::Value::Null
                }
            } else {
                wit::Value::Text(number.to_string())
            }
        }
        JsonValue::String(text) => wit::Value::Text(text.clone()),
        JsonValue::Array(_) | JsonValue::Object(_) => wit::Value::Json(
            serde_json::to_string(value).unwrap_or_else(|_| "null".to_string()),
        ),
    }
}

fn json_row_to_wit(row: Map<String, JsonValue>) -> wit::Row {
    let mut columns: Vec<wit::Column> = row
        .into_iter()
        .map(|(name, value)| wit::Column {
            name,
            value: json_value_to_wit_value(&value),
        })
        .collect();
    columns.sort_by(|a, b| a.name.cmp(&b.name));
    columns
}

fn rows_from_json(value: JsonValue) -> Result<Vec<Map<String, JsonValue>>, DbError> {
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

fn rows_to_wit(rows: Vec<Map<String, JsonValue>>) -> Result<Vec<wit::Row>, DbError> {
    let converted: Vec<wit::Row> = rows.into_iter().map(json_row_to_wit).collect();
    check_rows_size(&converted)?;
    Ok(converted)
}

fn check_rows_size(rows: &[wit::Row]) -> Result<(), DbError> {
    fn value_size(value: &wit::Value) -> usize {
        match value {
            wit::Value::Null => 0,
            wit::Value::Boolean(_) => 1,
            wit::Value::Integer(_) | wit::Value::Float(_) => 8,
            wit::Value::Text(text) | wit::Value::Json(text) => text.len(),
        }
    }
    let mut total = 0usize;
    for row in rows {
        for column in row {
            total = total
                .saturating_add(column.name.len())
                .saturating_add(value_size(&column.value));
            if total > MAX_RESULT_BYTES {
                return Err(DbErrorKind::ResultTooLarge.into());
            }
        }
    }
    Ok(())
}

fn wit_mode_to_db_mode(mode: wit::Mode) -> DbMode {
    match mode {
        wit::Mode::Auto => DbMode::Auto,
        wit::Mode::Read => DbMode::Read,
        wit::Mode::Write => DbMode::Write,
    }
}

fn map_db_error(err: DbError) -> wit::Error {
    match err.kind {
        DbErrorKind::InvalidArgument => wit::Error::InvalidArgument,
        DbErrorKind::NotFound => wit::Error::NotFound,
        DbErrorKind::NoDefault => wit::Error::NoDefaultConnection,
        DbErrorKind::NotAvailable => wit::Error::OperationFailed,
        DbErrorKind::ReadOnlyWrite => wit::Error::ReadOnlyConnection,
        DbErrorKind::ReadOnlyTransaction => wit::Error::ReadOnlyTransaction,
        DbErrorKind::NestedTransaction => wit::Error::NestedTransaction,
        DbErrorKind::TransactionClosed => wit::Error::TransactionClosed,
        DbErrorKind::InvalidConfig => wit::Error::InvalidConfig,
        DbErrorKind::ConnectionFailed => wit::Error::ConnectionFailed,
        DbErrorKind::ConstraintViolation => wit::Error::ConstraintViolation,
        DbErrorKind::TooManyRequests => wit::Error::TooManyRequests,
        DbErrorKind::ResultTooLarge => wit::Error::ResultTooLarge,
        DbErrorKind::InvalidType | DbErrorKind::UnsupportedValue => wit::Error::UnsupportedValue,
        DbErrorKind::Canceled => wit::Error::Canceled,
        DbErrorKind::UpdateRequiresWhere
        | DbErrorKind::DeleteRequiresWhere
        | DbErrorKind::OperationFailed
        | DbErrorKind::OperationInactive => wit::Error::OperationFailed,
    }
}

fn connection_data(
    table: &mut ResourceTable,
    resource: &Resource<DbConnectionResource>,
) -> Result<(String, DbMode, Arc<Mutex<Option<u64>>>), wit::Error> {
    table
        .get_mut(resource)
        .map(|connection| {
            (
                connection.name.clone(),
                connection.mode,
                connection.active_tx.clone(),
            )
        })
        .map_err(|_| wit::Error::OperationFailed)
}

fn transaction_data(
    table: &mut ResourceTable,
    resource: &Resource<DbTransactionResource>,
) -> Result<(Arc<DatabaseManager>, u64, Arc<Mutex<Option<u64>>>), wit::Error> {
    table
        .get_mut(resource)
        .map(|transaction| {
            (
                transaction.manager.clone(),
                transaction.tx_id,
                transaction.active_tx.clone(),
            )
        })
        .map_err(|_| wit::Error::TransactionClosed)
}

impl wit::Host for DatabaseView<'_> {}

impl wit::HostConnection for DatabaseView<'_> {
    fn drop(&mut self, connection: Resource<DbConnectionResource>) -> wasmtime::Result<()> {
        self.table.delete(connection)?;
        Ok(())
    }
}

impl wit::HostTransaction for DatabaseView<'_> {
    fn drop(&mut self, transaction: Resource<DbTransactionResource>) -> wasmtime::Result<()> {
        self.table.delete(transaction)?;
        Ok(())
    }
}

impl<T> wit::HostWithStore<T> for HasDatabase {
    async fn open(
        accessor: &Accessor<T, Self>,
        name: Option<String>,
        mode: wit::Mode,
    ) -> Result<Resource<DbConnectionResource>, wit::Error> {
        accessor.with(|mut access| {
            let view = access.get();
            let resolved = view
                .databases
                .resolve_connection_name(name.as_deref())
                .map_err(map_db_error)?;
            let resource = DbConnectionResource {
                name: resolved,
                mode: wit_mode_to_db_mode(mode),
                active_tx: Arc::new(Mutex::new(None)),
            };
            view.table
                .push(resource)
                .map_err(|_| wit::Error::OperationFailed)
        })
    }
}

impl<T> wit::HostConnectionWithStore<T> for HasDatabase {
    async fn query(
        accessor: &Accessor<T, Self>,
        connection: Resource<DbConnectionResource>,
        sql: String,
        params: Vec<wit::Value>,
    ) -> Result<StreamReader<wit::Row>, wit::Error> {
        let (name, mode, _) = accessor.with(|mut access| {
            let view = access.get();
            connection_data(view.table, &connection)
        })?;
        let params = params_to_db_values(params).map_err(map_db_error)?;
        let (manager, cancel) = accessor.with(|mut access| {
            let view = access.get();
            (view.databases.clone(), view.cancel.clone())
        });
        let runtime = manager.runtime_handle();
        let select_cancel = cancel.clone();
        let rows = run_db_future(
            runtime,
            async move { manager.query(Some(&name), mode, &sql, params, &cancel).await },
            &select_cancel,
        )
        .await?;
        let rows = rows_to_wit(rows).map_err(map_db_error)?;
        accessor.with(|mut access| {
            StreamReader::new(&mut access, rows).map_err(|_| wit::Error::OperationFailed)
        })
    }

    async fn exec(
        accessor: &Accessor<T, Self>,
        connection: Resource<DbConnectionResource>,
        sql: String,
        params: Vec<wit::Value>,
    ) -> Result<u64, wit::Error> {
        let (name, mode, _) = accessor.with(|mut access| {
            let view = access.get();
            connection_data(view.table, &connection)
        })?;
        let params = params_to_db_values(params).map_err(map_db_error)?;
        let (manager, cancel) = accessor.with(|mut access| {
            let view = access.get();
            (view.databases.clone(), view.cancel.clone())
        });
        let runtime = manager.runtime_handle();
        let select_cancel = cancel.clone();
        run_db_future(
            runtime,
            async move { manager.exec(Some(&name), mode, &sql, params, &cancel).await },
            &select_cancel,
        )
        .await
    }

    async fn begin_transaction(
        accessor: &Accessor<T, Self>,
        connection: Resource<DbConnectionResource>,
    ) -> Result<Resource<DbTransactionResource>, wit::Error> {
        let (name, mode, active_tx) = accessor.with(|mut access| {
            let view = access.get();
            connection_data(view.table, &connection)
        })?;
        if mode == DbMode::Read {
            return Err(wit::Error::ReadOnlyTransaction);
        }
        {
            let active = active_tx.lock().unwrap_or_else(|err| err.into_inner());
            if active.is_some() {
                return Err(wit::Error::NestedTransaction);
            }
        }
        let (manager, cancel) = accessor.with(|mut access| {
            let view = access.get();
            (view.databases.clone(), view.cancel.clone())
        });
        let tx_id = manager.allocate_tx_id();
        manager
            .begin_transaction(&name, tx_id, 0, &cancel)
            .await
            .map_err(map_db_error)?;
        *active_tx.lock().unwrap_or_else(|err| err.into_inner()) = Some(tx_id);
        let resource = DbTransactionResource {
            manager: manager.clone(),
            tx_id,
            active_tx,
        };
        match accessor.with(|mut access| {
            let view = access.get();
            view.table.push(resource)
        }) {
            Ok(handle) => Ok(handle),
            Err(_) => {
                manager.cancel_transaction(tx_id);
                Err(wit::Error::OperationFailed)
            }
        }
    }
}

impl<T> wit::HostTransactionWithStore<T> for HasDatabase {
    async fn query(
        accessor: &Accessor<T, Self>,
        transaction: Resource<DbTransactionResource>,
        sql: String,
        params: Vec<wit::Value>,
    ) -> Result<StreamReader<wit::Row>, wit::Error> {
        let (manager, tx_id, active_tx) = accessor.with(|mut access| {
            let view = access.get();
            transaction_data(view.table, &transaction)
        })?;
        let args = params_to_args(params).map_err(map_db_error)?;
        let spec = DbOperationSpec::Raw { sql, args };
        let cancel = accessor.with(|mut access| access.get().cancel.clone());
        match manager.transaction_operation(tx_id, &spec, &cancel).await {
            Ok(value) => {
                let rows = rows_from_json(value)
                    .and_then(rows_to_wit)
                    .map_err(map_db_error)?;
                accessor.with(|mut access| {
                    StreamReader::new(&mut access, rows).map_err(|_| wit::Error::OperationFailed)
                })
            }
            Err(err) => {
                if matches!(err.kind, DbErrorKind::Canceled | DbErrorKind::TransactionClosed) {
                    clear_active_tx(&active_tx, tx_id);
                }
                Err(map_db_error(err))
            }
        }
    }

    async fn exec(
        accessor: &Accessor<T, Self>,
        transaction: Resource<DbTransactionResource>,
        sql: String,
        params: Vec<wit::Value>,
    ) -> Result<u64, wit::Error> {
        let (manager, tx_id, active_tx) = accessor.with(|mut access| {
            let view = access.get();
            transaction_data(view.table, &transaction)
        })?;
        let args = params_to_args(params).map_err(map_db_error)?;
        let spec = DbOperationSpec::Exec { sql, args };
        let cancel = accessor.with(|mut access| access.get().cancel.clone());
        match manager.transaction_operation(tx_id, &spec, &cancel).await {
            Ok(value) => value
                .get("rowsAffected")
                .and_then(JsonValue::as_u64)
                .ok_or(wit::Error::OperationFailed),
            Err(err) => {
                if matches!(err.kind, DbErrorKind::Canceled | DbErrorKind::TransactionClosed) {
                    clear_active_tx(&active_tx, tx_id);
                }
                Err(map_db_error(err))
            }
        }
    }

    async fn commit(
        accessor: &Accessor<T, Self>,
        transaction: Resource<DbTransactionResource>,
    ) -> Result<(), wit::Error> {
        let (manager, tx_id, active_tx) = accessor.with(|mut access| {
            let view = access.get();
            transaction_data(view.table, &transaction)
        })?;
        let cancel = accessor.with(|mut access| access.get().cancel.clone());
        let result = manager.commit_transaction(tx_id, &cancel).await;
        clear_active_tx(&active_tx, tx_id);
        result.map_err(map_db_error)
    }

    async fn rollback(
        accessor: &Accessor<T, Self>,
        transaction: Resource<DbTransactionResource>,
    ) -> Result<(), wit::Error> {
        let (manager, tx_id, active_tx) = accessor.with(|mut access| {
            let view = access.get();
            transaction_data(view.table, &transaction)
        })?;
        let cancel = accessor.with(|mut access| access.get().cancel.clone());
        let result = manager.rollback_transaction(tx_id, &cancel).await;
        clear_active_tx(&active_tx, tx_id);
        result.map_err(map_db_error)
    }
}
struct HasDatabase;

impl wasmtime::component::HasData for HasDatabase {
    type Data<'a> = DatabaseView<'a>;
}

pub(crate) fn add_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    view: fn(&mut T) -> DatabaseView<'_>,
) -> wasmtime::Result<()> {
    bindings::tessera::database::database::add_to_linker::<T, HasDatabase>(linker, view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assert_wit_value(actual: wit::Value, expected: wit::Value) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    fn assert_wit_error(actual: wit::Error, expected: wit::Error) {
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
    }

    #[test]
    fn wit_params_convert_and_reject_json_and_nonfinite() {
        assert_eq!(
            wit_value_to_db_value(wit::Value::Null).unwrap(),
            DbValue::Null
        );
        assert_eq!(
            wit_value_to_db_value(wit::Value::Boolean(true)).unwrap(),
            DbValue::Bool(true)
        );
        assert_eq!(
            wit_value_to_db_value(wit::Value::Integer(-7)).unwrap(),
            DbValue::Int(-7)
        );
        assert_eq!(
            wit_value_to_db_value(wit::Value::Float(1.5)).unwrap(),
            DbValue::Float(1.5)
        );
        assert_eq!(
            wit_value_to_db_value(wit::Value::Text("hello".into())).unwrap(),
            DbValue::Text("hello".into())
        );
        for value in [
            wit::Value::Json("{}".into()),
            wit::Value::Float(f64::NAN),
            wit::Value::Float(f64::INFINITY),
        ] {
            assert_eq!(
                wit_value_to_db_value(value).unwrap_err().kind,
                DbErrorKind::InvalidType
            );
        }
    }

    #[test]
    fn json_results_map_to_typed_wit_values() {
        assert_wit_value(json_value_to_wit_value(&json!(null)), wit::Value::Null);
        assert_wit_value(
            json_value_to_wit_value(&json!(true)),
            wit::Value::Boolean(true),
        );
        assert_wit_value(
            json_value_to_wit_value(&json!(42)),
            wit::Value::Integer(42),
        );
        assert_wit_value(
            json_value_to_wit_value(&json!(1.5)),
            wit::Value::Float(1.5),
        );
        assert_wit_value(
            json_value_to_wit_value(&json!("9007199254740992")),
            wit::Value::Text("9007199254740992".into()),
        );
        assert_wit_value(
            json_value_to_wit_value(&json!({"a": 1})),
            wit::Value::Json("{\"a\":1}".into()),
        );
        assert_wit_value(
            json_value_to_wit_value(&json!([1, "x"])),
            wit::Value::Json("[1,\"x\"]".into()),
        );
        let row = json_row_to_wit(
            [("b".to_string(), json!("x")), ("a".to_string(), json!(1))]
                .into_iter()
                .collect(),
        );
        assert_eq!(row.len(), 2);
        assert_eq!(row[0].name, "a");
        assert_wit_value(row[0].value.clone(), wit::Value::Integer(1));
        assert_eq!(row[1].name, "b");
        assert_wit_value(row[1].value.clone(), wit::Value::Text("x".into()));
    }

    #[test]
    fn all_db_error_kinds_map_to_wit_error_variants() {
        let cases = [
            (DbErrorKind::InvalidArgument, wit::Error::InvalidArgument),
            (DbErrorKind::NotFound, wit::Error::NotFound),
            (DbErrorKind::NoDefault, wit::Error::NoDefaultConnection),
            (
                DbErrorKind::ReadOnlyWrite,
                wit::Error::ReadOnlyConnection,
            ),
            (
                DbErrorKind::ReadOnlyTransaction,
                wit::Error::ReadOnlyTransaction,
            ),
            (
                DbErrorKind::NestedTransaction,
                wit::Error::NestedTransaction,
            ),
            (
                DbErrorKind::TransactionClosed,
                wit::Error::TransactionClosed,
            ),
            (DbErrorKind::InvalidConfig, wit::Error::InvalidConfig),
            (DbErrorKind::ConnectionFailed, wit::Error::ConnectionFailed),
            (DbErrorKind::OperationFailed, wit::Error::OperationFailed),
            (
                DbErrorKind::ConstraintViolation,
                wit::Error::ConstraintViolation,
            ),
            (DbErrorKind::TooManyRequests, wit::Error::TooManyRequests),
            (DbErrorKind::ResultTooLarge, wit::Error::ResultTooLarge),
            (DbErrorKind::InvalidType, wit::Error::UnsupportedValue),
            (DbErrorKind::UnsupportedValue, wit::Error::UnsupportedValue),
            (
                DbErrorKind::UpdateRequiresWhere,
                wit::Error::OperationFailed,
            ),
            (
                DbErrorKind::DeleteRequiresWhere,
                wit::Error::OperationFailed,
            ),
            (DbErrorKind::NotAvailable, wit::Error::OperationFailed),
            (DbErrorKind::OperationInactive, wit::Error::OperationFailed),
            (DbErrorKind::Canceled, wit::Error::Canceled),
        ];
        for (kind, expected) in cases {
            assert_wit_error(map_db_error(DbError::new(kind)), expected);
        }
    }

    #[test]
    fn wit_result_size_is_rechecked_after_conversion() {
        let small = vec![vec![wit::Column {
            name: "a".into(),
            value: wit::Value::Integer(1),
        }]];
        assert!(check_rows_size(&small).is_ok());
        let large = vec![vec![wit::Column {
            name: "a".into(),
            value: wit::Value::Text("x".repeat(tessera_db::MAX_RESULT_BYTES + 1)),
        }]];
        assert_eq!(
            check_rows_size(&large).unwrap_err().kind,
            DbErrorKind::ResultTooLarge
        );
    }
}
