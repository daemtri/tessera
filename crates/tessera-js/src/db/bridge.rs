//! Boa bridge for the async database runtime.
//!
//! The JS prelude allocates request ids, creates pending Promises, and sends a
//! JSON description through `__tessera_db_start`. This module validates the
//! request, reserves the per-site in-flight slot, and spawns the matching
//! `tessera_db::DatabaseManager` future. Completions are delivered through
//! `__tessera_complete_db` after the worker receives `WorkerEvent::DbComplete`.

use boa_engine::{Context, JsError, JsNativeError, JsResult, JsString, JsValue};
use serde::Deserialize;
use serde_json::{Value as JsonValue, json};
use std::future::Future;
use tessera_db::{DbError, DbErrorKind, DbMode, DbOperationSpec};

use super::DbCompletion;
use crate::module::{HostState, Phase};
use crate::worker::WorkerEvent;

const MAX_BRIDGE_REQUEST_ID: f64 = 9_007_199_254_740_991.0;

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum DbBridgeRequest {
    Operation {
        connection: String,
        mode: DbMode,
        spec: DbOperationSpec,
    },
    BeginTransaction {
        connection: String,
    },
    TxOperation {
        #[serde(rename = "txId")]
        tx_id: u64,
        spec: DbOperationSpec,
    },
    CommitTransaction {
        #[serde(rename = "txId")]
        tx_id: u64,
    },
    RollbackTransaction {
        #[serde(rename = "txId")]
        tx_id: u64,
    },
}

fn bridge_error(kind: DbErrorKind) -> JsError {
    let native = if kind.is_type_error() {
        JsNativeError::typ()
    } else {
        JsNativeError::error()
    };
    native.with_message(kind.message()).into()
}

fn spawn_db_future(
    event_tx: std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    future: impl Future<Output = Result<JsonValue, DbError>> + Send + 'static,
) {
    match crate::runtime::shared() {
        Ok(runtime) => {
            runtime.spawn(async move {
                let result = future.await;
                let _ = event_tx.send(WorkerEvent::DbComplete(DbCompletion {
                    op_id,
                    request_id,
                    result,
                }));
            });
        }
        Err(()) => {
            let _ = event_tx.send(WorkerEvent::DbComplete(DbCompletion {
                op_id,
                request_id,
                result: Err(DbErrorKind::OperationFailed.into()),
            }));
        }
    }
}

fn handle_terminal_tx(
    state: &HostState,
    event_tx: std::sync::mpsc::Sender<WorkerEvent>,
    op_id: u64,
    request_id: u64,
    tx_id: u64,
    cancel: tokio_util::sync::CancellationToken,
    commit: bool,
) -> Result<(), JsError> {
    if !state.transaction_owned_by(tx_id, op_id) {
        return Err(bridge_error(DbErrorKind::TransactionClosed));
    }
    if !state.try_reserve_db(op_id, request_id) {
        state.untrack_transaction(tx_id);
        if let Some(db) = state.db.clone() {
            db.cancel_transaction(tx_id);
        }
        return Err(bridge_error(DbErrorKind::TooManyRequests));
    }
    state.untrack_transaction(tx_id);
    if let Some(db) = state.db.clone() {
        spawn_db_future(event_tx, op_id, request_id, async move {
            let result = if commit {
                db.commit_transaction(tx_id, &cancel).await
            } else {
                db.rollback_transaction(tx_id, &cancel).await
            };
            result.map(|()| JsonValue::Null)
        });
    }
    Ok(())
}

pub(crate) fn native_db_start(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(request_id_raw) = args.first().and_then(JsValue::as_number) else {
        return Err(bridge_error(DbErrorKind::InvalidType));
    };
    if !request_id_raw.is_finite()
        || request_id_raw.fract() != 0.0
        || request_id_raw < 1.0
        || request_id_raw > MAX_BRIDGE_REQUEST_ID
    {
        return Err(bridge_error(DbErrorKind::InvalidArgument));
    }
    let request_id = request_id_raw as u64;

    let Some(request_json) = args.get(1).and_then(JsValue::as_string) else {
        return Err(bridge_error(DbErrorKind::InvalidType));
    };
    let request_json = request_json.to_std_string_lossy();
    let request: DbBridgeRequest = serde_json::from_str(&request_json)
        .map_err(|_| bridge_error(DbErrorKind::InvalidArgument))?;

    let Some(state) = context.get_data::<HostState>() else {
        return Err(bridge_error(DbErrorKind::NotAvailable));
    };
    if state.phase.get() != Phase::Ready {
        return Err(bridge_error(DbErrorKind::NotAvailable));
    }
    let Some(db) = state.db.clone() else {
        return Err(bridge_error(DbErrorKind::NotAvailable));
    };
    let Some(op_id) = state.current_op.get() else {
        return Err(bridge_error(DbErrorKind::OperationInactive));
    };
    let Some(cancel) = state.current_cancel.borrow().clone() else {
        return Err(bridge_error(DbErrorKind::OperationInactive));
    };
    let event_tx = state.event_tx.clone();

    match request {
        DbBridgeRequest::Operation {
            connection,
            mode,
            spec,
        } => {
            if !db.has_connection(&connection) {
                return Err(bridge_error(DbErrorKind::NotFound));
            }
            if !state.try_reserve_db(op_id, request_id) {
                return Err(bridge_error(DbErrorKind::TooManyRequests));
            }
            spawn_db_future(event_tx, op_id, request_id, async move {
                db.execute_operation(&connection, mode, &spec, &cancel)
                    .await
            });
        }
        DbBridgeRequest::BeginTransaction { connection } => {
            if !db.has_connection(&connection) {
                return Err(bridge_error(DbErrorKind::NotFound));
            }
            if state.has_active_transaction(op_id) {
                return Err(bridge_error(DbErrorKind::NestedTransaction));
            }
            if !state.try_reserve_db(op_id, request_id) {
                return Err(bridge_error(DbErrorKind::TooManyRequests));
            }
            let tx_id = request_id;
            state.track_transaction(op_id, tx_id);
            spawn_db_future(event_tx, op_id, request_id, async move {
                db.begin_transaction(&connection, tx_id, op_id, &cancel)
                    .await
                    .map(|()| json!({ "txId": tx_id }))
            });
        }
        DbBridgeRequest::TxOperation { tx_id, spec } => {
            if !state.transaction_owned_by(tx_id, op_id) {
                return Err(bridge_error(DbErrorKind::TransactionClosed));
            }
            if !state.try_reserve_db(op_id, request_id) {
                return Err(bridge_error(DbErrorKind::TooManyRequests));
            }
            spawn_db_future(event_tx, op_id, request_id, async move {
                db.transaction_operation(tx_id, &spec, &cancel).await
            });
        }
        DbBridgeRequest::CommitTransaction { tx_id } => {
            handle_terminal_tx(&state, event_tx, op_id, request_id, tx_id, cancel, true)?;
        }
        DbBridgeRequest::RollbackTransaction { tx_id } => {
            handle_terminal_tx(&state, event_tx, op_id, request_id, tx_id, cancel, false)?;
        }
    }
    Ok(JsValue::undefined())
}

pub(crate) fn settle_pending(
    context: &mut Context,
    request_id: u64,
    ok: bool,
    payload: &str,
) -> JsResult<bool> {
    let global = context.global_object().clone();
    let value = global.get(JsString::from("__tessera_complete_db"), context)?;
    let Some(hook) = value.as_object().filter(|object| object.is_callable()) else {
        return Err(JsNativeError::error()
            .with_message("database runtime hook is missing")
            .into());
    };
    let result = hook.call(
        &JsValue::undefined(),
        &[
            JsValue::from(request_id as f64),
            JsValue::from(ok),
            JsValue::from(JsString::from(payload.to_string())),
        ],
        context,
    )?;
    Ok(result.as_boolean().unwrap_or(false))
}

/// Serialize a database completion into the safe payload consumed by JS.
pub(crate) fn completion_payload(result: &Result<JsonValue, DbError>) -> (bool, String) {
    match result {
        Ok(value) => (true, value.to_string()),
        Err(err) => (
            false,
            json!({
                "message": err.message(),
                "type": err.is_type_error(),
            })
            .to_string(),
        ),
    }
}
