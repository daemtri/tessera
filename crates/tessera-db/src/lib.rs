//! Shared asynchronous database runtime for Tessera JS and Wasm sites.

mod error;
mod manager;
mod mysql;
mod pool;
mod postgres;
mod query;
mod sqlite;
mod sqlx_common;
mod transaction;
mod value;

pub use error::{DbError, DbErrorKind};
pub use manager::{DatabaseConfig, DatabaseManager};
pub use query::{DbMode, DbOperationSpec, QuerySpec, WhereSpec};
pub use value::{DbValue, db_value_to_json_arg};

/// Maximum serialized size of a single query result.
pub const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
