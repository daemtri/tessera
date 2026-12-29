//! Boa bridge for the shared asynchronous database runtime.

pub(crate) mod bridge;

use serde_json::Value as JsonValue;
use tessera_db::DbError;

#[derive(Debug, Clone)]
pub(crate) struct DbCompletion {
    pub op_id: u64,
    pub request_id: u64,
    pub result: Result<JsonValue, DbError>,
}
