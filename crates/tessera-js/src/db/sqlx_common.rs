//! Shared sqlx driver helpers.

use super::error::DbErrorKind;
use super::value::DbValue;
use bigdecimal::BigDecimal;
use serde_json::Value as JsonValue;

/// Format a decoded decimal as a plain (non-scientific) decimal string.
pub(crate) fn decimal_to_json(value: BigDecimal) -> JsonValue {
    JsonValue::String(value.to_plain_string())
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_to_json_uses_plain_decimal_notation() {
        assert_eq!(
            decimal_to_json("123.4500".parse::<BigDecimal>().unwrap()),
            serde_json::json!("123.4500")
        );
        assert_eq!(
            decimal_to_json("0.0000001".parse::<BigDecimal>().unwrap()),
            serde_json::json!("0.0000001")
        );
        assert_eq!(
            decimal_to_json("-100000000000000000000.00".parse::<BigDecimal>().unwrap()),
            serde_json::json!("-100000000000000000000.00")
        );
    }
}
