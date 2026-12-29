//! Shared sqlx driver helpers.

use super::error::DbErrorKind;
use super::value::DbValue;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SqlxBind {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

impl From<&DbValue> for SqlxBind {
    fn from(value: &DbValue) -> Self {
        match value {
            DbValue::Null => Self::Null,
            DbValue::Bool(flag) => Self::Bool(*flag),
            DbValue::Int(value) => Self::Int(*value),
            DbValue::Float(value) => Self::Float(*value),
            DbValue::Text(value) => Self::Text(value.clone()),
        }
    }
}

fn classify_text(text: &str) -> DbErrorKind {
    let lower = text.to_ascii_lowercase();
    if lower.contains("readonly")
        || lower.contains("read-only")
        || lower.contains("read only")
        || lower.contains("query_only")
    {
        return DbErrorKind::ReadOnlyWrite;
    }
    if lower.contains("duplicate")
        || lower.contains("unique")
        || lower.contains("constraint")
        || lower.contains("foreign key")
        || lower.contains("check")
    {
        return DbErrorKind::ConstraintViolation;
    }
    DbErrorKind::OperationFailed
}

pub(crate) fn classify_sqlx_error(err: &sqlx::Error) -> DbErrorKind {
    match err {
        sqlx::Error::Database(db_err) => {
            if db_err.is_unique_violation()
                || db_err.is_foreign_key_violation()
                || db_err.is_check_violation()
            {
                DbErrorKind::ConstraintViolation
            } else {
                classify_text(&err.to_string())
            }
        }
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolClosed
        | sqlx::Error::PoolTimedOut => DbErrorKind::ConnectionFailed,
        sqlx::Error::Configuration(_) => DbErrorKind::InvalidConfig,
        sqlx::Error::Encode(_)
        | sqlx::Error::Decode(_)
        | sqlx::Error::ColumnDecode { .. } => DbErrorKind::UnsupportedValue,
        other => classify_text(&other.to_string()),
    }
}
