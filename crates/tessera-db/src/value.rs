//! Shared scalar database values and safe JSON conversion helpers.

use super::error::{DbError, DbErrorKind};
use serde_json::{Map, Value as JsonValue};

pub(crate) const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, PartialEq)]
pub enum DbValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
}

/// Convert a typed database argument into the JSON scalar accepted by the
/// existing query renderer, preserving full `i64` integers and rejecting
/// non-finite floats.
pub fn db_value_to_json_arg(value: &DbValue) -> Result<JsonValue, DbError> {
    match value {
        DbValue::Null => Ok(JsonValue::Null),
        DbValue::Bool(flag) => Ok(JsonValue::Bool(*flag)),
        DbValue::Int(integer) => Ok(JsonValue::from(*integer)),
        DbValue::Float(float) => {
            if float.is_finite() {
                serde_json::Number::from_f64(*float)
                    .map(JsonValue::Number)
                    .ok_or_else(|| DbErrorKind::InvalidType.into())
            } else {
                Err(DbErrorKind::InvalidType.into())
            }
        }
        DbValue::Text(text) => Ok(JsonValue::String(text.clone())),
    }
}

impl DbValue {
    pub(crate) fn from_json_scalar(value: &JsonValue) -> Result<Self, DbError> {
        match value {
            JsonValue::Null => Ok(Self::Null),
            JsonValue::Bool(flag) => Ok(Self::Bool(*flag)),
            JsonValue::Number(number) => {
                if let Some(integer) = number.as_i64() {
                    Ok(Self::Int(integer))
                } else if let Some(unsigned) = number.as_u64() {
                    if let Ok(integer) = i64::try_from(unsigned) {
                        Ok(Self::Int(integer))
                    } else if let Some(float) = number.as_f64()
                        && float.is_finite()
                    {
                        Ok(Self::Float(float))
                    } else {
                        Err(DbErrorKind::InvalidType.into())
                    }
                } else if let Some(float) = number.as_f64()
                    && float.is_finite()
                {
                    Ok(Self::Float(float))
                } else {
                    Err(DbErrorKind::InvalidType.into())
                }
            }
            JsonValue::String(text) => Ok(Self::Text(text.clone())),
            JsonValue::Array(_) | JsonValue::Object(_) => {
                Err(DbErrorKind::InvalidType.into())
            }
        }
    }

}

pub(crate) fn int_to_json(value: i64) -> JsonValue {
    if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        JsonValue::from(value)
    } else {
        JsonValue::String(value.to_string())
    }
}

pub(crate) fn u64_to_json(value: u64) -> JsonValue {
    if value <= MAX_SAFE_INTEGER as u64 {
        JsonValue::from(value)
    } else {
        JsonValue::String(value.to_string())
    }
}

pub(crate) fn float_to_json(value: f64) -> JsonValue {
    if value.is_finite() {
        JsonValue::from(value)
    } else {
        JsonValue::Null
    }
}

pub(crate) fn bytes_to_json_string(bytes: &[u8]) -> JsonValue {
    JsonValue::String(String::from_utf8_lossy(bytes).into_owned())
}

/// Insert a result column without invoking any prototype setters.
pub(crate) fn insert_own_property(map: &mut Map<String, JsonValue>, key: String, value: JsonValue) {
    map.insert(key, value);
}
