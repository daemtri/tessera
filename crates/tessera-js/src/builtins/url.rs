//! `url` built-in module: URL parsing/formatting, query and percent-encoding helpers.

use std::collections::HashMap;

use boa_engine::object::ObjectInitializer;
use boa_engine::object::builtins::JsArray;
use boa_engine::property::{Attribute, PropertyKey};
use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, js_string};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use url::Url;

use crate::builtins::encoding::check_sync_size;
use crate::builtins::{
    arg_string, error, is_plain_object, module_object, native_function, option_value, type_error,
};

/// RFC 3986 unreserved characters are emitted verbatim; everything else is `%XX`.
const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

enum QueryValue {
    Single(String),
    Multiple(Vec<String>),
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Strictly percent-decode one query component, treating `+` as a space.
fn decode_component(input: &str, plus_as_space: bool) -> JsResult<String> {
    let bytes = input.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' if plus_as_space => {
                decoded.push(b' ');
                index += 1;
            }
            b'%' => {
                if index + 2 >= bytes.len() {
                    return Err(error("invalid percent encoding"));
                }
                let high = hex_nibble(bytes[index + 1])
                    .ok_or_else(|| error("invalid percent encoding"))?;
                let low = hex_nibble(bytes[index + 2])
                    .ok_or_else(|| error("invalid percent encoding"))?;
                decoded.push((high << 4) | low);
                index += 3;
            }
            byte => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).map_err(|_| error("invalid utf-8 in query"))
}

/// Parse an `application/x-www-form-urlencoded` query string without dropping
/// keys or coercing invalid escapes.
fn decode_query_entries(input: &str) -> JsResult<Vec<(String, QueryValue)>> {
    check_sync_size(input.len(), "input")?;
    let mut entries: Vec<(String, QueryValue)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for segment in input.split('&') {
        if segment.is_empty() {
            continue;
        }
        let (raw_key, raw_value) = match segment.split_once('=') {
            Some((key, value)) => (key, value),
            None => (segment, ""),
        };
        let key = decode_component(raw_key, true)?;
        let value = decode_component(raw_value, true)?;
        if let Some(&position) = index_by_key.get(&key) {
            match &mut entries[position].1 {
                QueryValue::Single(first) => {
                    let first = first.clone();
                    entries[position].1 = QueryValue::Multiple(vec![first, value]);
                }
                QueryValue::Multiple(values) => values.push(value),
            }
        } else {
            index_by_key.insert(key.clone(), entries.len());
            entries.push((key, QueryValue::Single(value)));
        }
    }
    Ok(entries)
}

/// Materialize decoded query entries as a plain JS object.
fn query_object(entries: Vec<(String, QueryValue)>, context: &mut Context) -> JsValue {
    let mut properties: Vec<(String, JsValue)> = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        let js_value: JsValue = match value {
            QueryValue::Single(text) => JsString::from(text).into(),
            QueryValue::Multiple(values) => {
                let array = JsArray::from_iter(
                    values
                        .into_iter()
                        .map(|text| JsValue::from(JsString::from(text))),
                    context,
                );
                array.into()
            }
        };
        properties.push((key, js_value));
    }
    let mut builder = ObjectInitializer::new(context);
    for (key, value) in properties {
        builder.property(JsString::from(key), value, Attribute::all());
    }
    builder.build().into()
}

/// Convert one scalar query value to its string form; `null`/`undefined` are omitted.
fn scalar_query_string(value: &JsValue, context: &mut Context) -> JsResult<Option<String>> {
    if value.is_null_or_undefined() {
        return Ok(None);
    }
    if let Some(text) = value.as_string() {
        return Ok(Some(text.to_std_string_lossy()));
    }
    if let Some(boolean) = value.as_boolean() {
        return Ok(Some(if boolean { "true" } else { "false" }.to_string()));
    }
    if let Some(number) = value.as_number() {
        if !number.is_finite() {
            return Err(type_error("query numbers must be finite"));
        }
        let text = value.to_string(context)?;
        return Ok(Some(text.to_std_string_lossy()));
    }
    Err(type_error(
        "query values must be strings, finite numbers, booleans, or scalar arrays",
    ))
}

fn plain_object(value: &JsValue, context: &mut Context, name: &str) -> JsResult<JsObject> {
    let Some(object) = value.as_object() else {
        return Err(type_error(&format!("{name} must be a plain object")));
    };
    if value.is_callable() || object.is_array() || !is_plain_object(&object, context) {
        return Err(type_error(&format!("{name} must be a plain object")));
    }
    Ok(object)
}

/// Collect own query fields in stable lexicographic key order.
///
/// Keys with only `null`/`undefined` values remain present with an empty value
/// list so `http` query overrides can replace existing URL keys. `encodeQuery`
/// simply appends no pairs for such keys.
pub(crate) fn collect_query_entries(
    value: &JsValue,
    context: &mut Context,
) -> JsResult<Vec<(String, Vec<String>)>> {
    let object = plain_object(value, context, "query")?;
    let mut keys: Vec<(String, JsString)> = Vec::new();
    for key in object.own_property_keys(context)? {
        match key {
            PropertyKey::String(text) => keys.push((text.to_std_string_lossy(), text)),
            PropertyKey::Index(index) => {
                let name = index.get().to_string();
                keys.push((name.clone(), JsString::from(name)));
            }
            PropertyKey::Symbol(_) => {}
        }
    }
    keys.sort_by(|left, right| left.0.cmp(&right.0));

    let mut entries = Vec::with_capacity(keys.len());
    for (name, key) in keys {
        let value = object.get(key, context)?;
        let mut values = Vec::new();
        if let Some(array_object) = value.as_object().filter(|object| object.is_array()) {
            let array = JsArray::from_object(array_object)?;
            let length = array.length(context)?;
            for index in 0..length {
                let item = array.get(index as u32, context)?;
                let scalar = scalar_query_string(&item, context)?.ok_or_else(|| {
                    type_error(
                        "query arrays must contain only strings, finite numbers, or booleans",
                    )
                })?;
                values.push(scalar);
            }
        } else if let Some(scalar) = scalar_query_string(&value, context)? {
            values.push(scalar);
        }
        entries.push((name, values));
    }
    Ok(entries)
}

fn encode_query_value(value: &JsValue, context: &mut Context) -> JsResult<String> {
    let entries = collect_query_entries(value, context)?;
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, values) in entries {
        for scalar in values {
            serializer.append_pair(&name, &scalar);
        }
    }
    let encoded = serializer.finish();
    check_sync_size(encoded.len(), "output")?;
    Ok(encoded)
}

fn native_parse(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let input = arg_string(args, 0, "input")?;
    check_sync_size(input.len(), "input")?;
    let parsed = Url::parse(input.trim()).map_err(|_| error("invalid url"))?;

    let protocol = format!("{}:", parsed.scheme());
    let raw_host = parsed.host_str().unwrap_or("");
    let hostname = raw_host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(raw_host)
        .to_string();
    let port = parsed.port().map(|p| p.to_string()).unwrap_or_default();
    let host = if hostname.is_empty() {
        String::new()
    } else {
        let bracketed = if hostname.contains(':') {
            format!("[{hostname}]")
        } else {
            hostname.clone()
        };
        if port.is_empty() {
            bracketed
        } else {
            format!("{bracketed}:{port}")
        }
    };
    let pathname = parsed.path().to_string();
    let search = parsed
        .query()
        .map(|query| format!("?{query}"))
        .unwrap_or_default();
    let entries = decode_query_entries(parsed.query().unwrap_or(""))?;
    let hash = parsed
        .fragment()
        .map(|fragment| format!("#{fragment}"))
        .unwrap_or_default();

    let mut output_size = protocol
        .len()
        .saturating_add(hostname.len())
        .saturating_add(port.len())
        .saturating_add(host.len())
        .saturating_add(pathname.len())
        .saturating_add(search.len())
        .saturating_add(hash.len());
    for (key, value) in &entries {
        output_size = output_size.saturating_add(key.len());
        match value {
            QueryValue::Single(text) => output_size = output_size.saturating_add(text.len()),
            QueryValue::Multiple(values) => {
                for text in values {
                    output_size = output_size.saturating_add(text.len());
                }
            }
        }
    }
    check_sync_size(output_size, "output")?;
    let query = query_object(entries, context);

    let mut builder = ObjectInitializer::new(context);
    builder.property(
        js_string!("protocol"),
        JsString::from(protocol),
        Attribute::all(),
    );
    builder.property(
        js_string!("hostname"),
        JsString::from(hostname),
        Attribute::all(),
    );
    builder.property(js_string!("port"), JsString::from(port), Attribute::all());
    builder.property(js_string!("host"), JsString::from(host), Attribute::all());
    builder.property(
        js_string!("pathname"),
        JsString::from(pathname),
        Attribute::all(),
    );
    builder.property(
        js_string!("search"),
        JsString::from(search),
        Attribute::all(),
    );
    builder.property(js_string!("query"), query, Attribute::all());
    builder.property(js_string!("hash"), JsString::from(hash), Attribute::all());
    Ok(builder.build().into())
}

fn string_field(
    parts: Option<&JsObject>,
    name: &str,
    context: &mut Context,
) -> JsResult<Option<String>> {
    match option_value(parts, name, context)? {
        Some(value) => match value.as_string() {
            Some(text) => {
                let text = text.to_std_string_lossy();
                check_sync_size(text.len(), name)?;
                Ok(Some(text))
            }
            None => Err(type_error(&format!("{name} must be a string"))),
        },
        None => Ok(None),
    }
}

fn validate_scheme(scheme: &str) -> JsResult<()> {
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else {
        return Err(error("invalid url protocol"));
    };
    let valid = first.is_ascii_alphabetic()
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
    if valid {
        Ok(())
    } else {
        Err(error("invalid url protocol"))
    }
}

fn validate_host_component(value: &str) -> JsResult<()> {
    if value.is_empty()
        || value.chars().any(|ch| {
            ch.is_whitespace() || ch.is_control() || matches!(ch, '@' | '/' | '\\' | '?' | '#')
        })
    {
        return Err(error("invalid host"));
    }
    Ok(())
}

fn parse_port(value: &JsValue) -> JsResult<Option<u16>> {
    if let Some(text) = value.as_string() {
        let text = text.to_std_string_lossy();
        check_sync_size(text.len(), "port")?;
        if text.is_empty() {
            return Ok(None);
        }
        if !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(error("invalid port"));
        }
        let port = text.parse::<u16>().map_err(|_| error("invalid port"))?;
        return Ok(Some(port));
    }
    if let Some(number) = value.as_number() {
        if !number.is_finite() || number.fract() != 0.0 || number < 0.0 {
            return Err(type_error("port must be a string or non-negative integer"));
        }
        if number > f64::from(u16::MAX) {
            return Err(error("invalid port"));
        }
        return Ok(Some(number as u16));
    }
    Err(type_error("port must be a string or non-negative integer"))
}

fn native_format(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let value = args
        .first()
        .ok_or_else(|| type_error("parts must be a plain object"))?;
    let object = plain_object(value, context, "parts")?;
    let parts = Some(&object);

    let protocol_raw = string_field(parts, "protocol", context)?
        .ok_or_else(|| type_error("protocol is required"))?;
    let scheme = protocol_raw.trim_end_matches(':');
    validate_scheme(scheme)?;

    let mut parsed = match string_field(parts, "host", context)? {
        Some(host) if !host.is_empty() => {
            validate_host_component(&host)?;
            Url::parse(&format!("{scheme}://{host}/")).map_err(|_| error("invalid url"))?
        }
        _ => {
            let hostname = string_field(parts, "hostname", context)?
                .ok_or_else(|| type_error("hostname is required"))?;
            validate_host_component(&hostname)?;
            let bracketed = if hostname.starts_with('[') {
                hostname
            } else if hostname.contains(':') {
                format!("[{hostname}]")
            } else {
                hostname
            };
            let mut parsed = Url::parse(&format!("{scheme}://{bracketed}/"))
                .map_err(|_| error("invalid url"))?;
            if let Some(value) = option_value(parts, "port", context)? {
                if let Some(port) = parse_port(&value)? {
                    parsed
                        .set_port(Some(port))
                        .map_err(|_| error("invalid url"))?;
                }
            }
            parsed
        }
    };

    let pathname = match string_field(parts, "pathname", context)? {
        None => "/".to_string(),
        Some(path) if path.is_empty() || path == "/" => "/".to_string(),
        Some(path) if path.starts_with('/') => path,
        Some(_) => return Err(error("pathname must start with /")),
    };
    parsed.set_path(&pathname);

    let query = match option_value(parts, "query", context)? {
        Some(query) => {
            let encoded = encode_query_value(&query, context)?;
            if encoded.is_empty() {
                None
            } else {
                Some(encoded)
            }
        }
        None => match string_field(parts, "search", context)? {
            Some(search) => {
                let stripped = search.strip_prefix('?').unwrap_or(&search);
                if stripped.is_empty() {
                    None
                } else {
                    Some(stripped.to_string())
                }
            }
            None => None,
        },
    };
    parsed.set_query(query.as_deref());

    let hash = match string_field(parts, "hash", context)? {
        Some(hash) => {
            let stripped = hash.strip_prefix('#').unwrap_or(&hash);
            if stripped.is_empty() {
                None
            } else {
                Some(stripped.to_string())
            }
        }
        None => None,
    };
    parsed.set_fragment(hash.as_deref());

    let formatted = parsed.as_str().to_string();
    check_sync_size(formatted.len(), "url")?;
    Ok(JsValue::from(JsString::from(formatted)))
}

fn native_encode_query(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let value = args
        .first()
        .ok_or_else(|| type_error("value must be a plain object"))?;
    let encoded = encode_query_value(value, context)?;
    Ok(JsValue::from(JsString::from(encoded)))
}

fn native_decode_query(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let input = arg_string(args, 0, "input")?;
    check_sync_size(input.len(), "input")?;
    let input = input.strip_prefix('?').unwrap_or(&input);
    let entries = decode_query_entries(input)?;
    Ok(query_object(entries, context))
}

fn native_percent_encode(
    _this: &JsValue,
    args: &[JsValue],
    _context: &mut Context,
) -> JsResult<JsValue> {
    let value = arg_string(args, 0, "value")?;
    check_sync_size(value.len(), "value")?;
    let encoded = utf8_percent_encode(&value, UNRESERVED).to_string();
    check_sync_size(encoded.len(), "output")?;
    Ok(JsValue::from(JsString::from(encoded)))
}

/// Build the `url` module exports object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let parse = native_function(context, "parse", 1, native_parse);
    let format = native_function(context, "format", 1, native_format);
    let encode_query = native_function(context, "encodeQuery", 1, native_encode_query);
    let decode_query = native_function(context, "decodeQuery", 1, native_decode_query);
    let percent_encode = native_function(context, "percentEncode", 1, native_percent_encode);
    Ok(module_object(
        context,
        vec![
            ("parse", parse),
            ("format", format),
            ("encodeQuery", encode_query),
            ("decodeQuery", decode_query),
            ("percentEncode", percent_encode),
        ],
    ))
}
