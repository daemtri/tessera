use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::ConfigError;

/// Convert a TOML value into a JSON value usable by both JS and Wasm runtimes.
pub(crate) fn toml_to_json(value: &toml::Value, field: &str) -> Result<Value, ConfigError> {
    match value {
        toml::Value::String(text) => Ok(Value::String(text.clone())),
        toml::Value::Integer(number) => Ok(Value::Number((*number).into())),
        toml::Value::Float(number) => serde_json::Number::from_f64(*number)
            .map(Value::Number)
            .ok_or_else(|| ConfigError::invalid(field, "浮点数必须为有限值")),
        toml::Value::Boolean(flag) => Ok(Value::Bool(*flag)),
        toml::Value::Datetime(datetime) => Ok(Value::String(datetime.to_string())),
        toml::Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                out.push(toml_to_json(item, &format!("{field}[{index}]"))?);
            }
            Ok(Value::Array(out))
        }
        toml::Value::Table(table) => {
            let mut out = Map::with_capacity(table.len());
            for (key, item) in table {
                out.insert(key.clone(), toml_to_json(item, &format!("{field}.{key}"))?);
            }
            Ok(Value::Object(out))
        }
    }
}

/// Flatten a settings JSON object into dot-separated keys/string values.
///
/// Nested non-empty objects are recursively flattened with `.`. Scalars use
/// their plain string form (`true`/`false`, decimal numbers, raw strings),
/// while arrays, empty objects and `null` are encoded as compact JSON.
pub fn flatten_settings(settings: &Map<String, Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    flatten_into("", settings, &mut out);
    out
}

fn flatten_into(prefix: &str, map: &Map<String, Value>, out: &mut BTreeMap<String, String>) {
    for (key, value) in map {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        flatten_value(&path, value, out);
    }
}

fn flatten_value(path: &str, value: &Value, out: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(map) if !map.is_empty() => flatten_into(path, map, out),
        Value::String(text) => {
            out.insert(path.to_string(), text.clone());
        }
        Value::Bool(flag) => {
            out.insert(
                path.to_string(),
                if *flag { "true" } else { "false" }.to_string(),
            );
        }
        Value::Number(number) => {
            out.insert(path.to_string(), number.to_string());
        }
        Value::Null | Value::Array(_) | Value::Object(_) => {
            let compact = serde_json::to_string(value).unwrap_or_else(|_| "null".to_string());
            out.insert(path.to_string(), compact);
        }
    }
}
