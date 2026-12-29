//! `http` built-in module: async outbound HTTP requests bound to site operations.

use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use boa_engine::object::builtins::JsArray;
use boa_engine::property::PropertyKey;
use boa_engine::{Context, JsObject, JsResult, JsString, JsValue, js_string};
use serde_json::Value;
use url::Url;

use crate::builtins::encoding::check_sync_size;
use crate::builtins::http_client::{
    self, CompiledTls, HttpErrorCode, HttpRequestSpec, HttpResponseData, HttpTaskError,
    ResponseType, TlsSettings,
};
use crate::builtins::url::collect_query_entries;
use crate::builtins::{
    arg_string, error, is_plain_object, module_object, native_function, option_value,
    options_object, type_error,
};
use crate::module::HostState;
use crate::worker::{HttpCompletion, WorkerEvent};

const DEFAULT_MAX_BYTES: usize = 4 * 1024 * 1024;
const HARD_MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

const HTTP_OPTIONS: &[&str] = &[
    "method",
    "headers",
    "query",
    "body",
    "timeoutMs",
    "followRedirects",
    "maxRedirects",
    "maxRequestBytes",
    "maxResponseBytes",
    "decompress",
    "responseType",
    "tls",
];

const TLS_OPTIONS: &[&str] = &[
    "insecureSkipVerify",
    "serverName",
    "caPem",
    "clientCertPem",
    "clientKeyPem",
];

fn shared_runtime() -> Result<&'static tokio::runtime::Runtime, ()> {
    static RUNTIME: OnceLock<Result<tokio::runtime::Runtime, ()>> = OnceLock::new();
    match RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("tessera-http")
            .build()
            .map_err(|_| ())
    }) {
        Ok(runtime) => Ok(runtime),
        Err(_) => Err(()),
    }
}

fn call_http_hook(context: &mut Context, name: &str, args: &[JsValue]) -> JsResult<JsValue> {
    let global = context.global_object().clone();
    let value = global.get(JsString::from(name), context)?;
    let Some(object) = value.as_object().filter(|object| object.is_callable()) else {
        return Err(error("http runtime hook is missing"));
    };
    object.call(&JsValue::undefined(), args, context)
}

pub(crate) fn create_pending(
    context: &mut Context,
    request_id: u64,
    op_id: u64,
) -> JsResult<JsValue> {
    call_http_hook(
        context,
        "__tessera_http_create",
        &[
            JsValue::from(request_id as f64),
            JsValue::from(op_id as f64),
        ],
    )
}

pub(crate) fn settle_pending(
    context: &mut Context,
    request_id: u64,
    ok: bool,
    payload: &str,
) -> JsResult<bool> {
    let result = call_http_hook(
        context,
        "__tessera_http_settle",
        &[
            JsValue::from(request_id as f64),
            JsValue::from(ok),
            JsValue::from(JsString::from(payload.to_string())),
        ],
    )?;
    Ok(result.as_boolean().unwrap_or(false))
}

/// Serialize a completion into the safe payload consumed by the prelude.
pub(crate) fn completion_payload(
    result: &Result<HttpResponseData, HttpTaskError>,
) -> (bool, String) {
    match result {
        Ok(data) => {
            let mut headers = serde_json::Map::new();
            for (name, value) in &data.headers {
                let key = name.to_ascii_lowercase();
                match headers.get_mut(&key) {
                    Some(Value::String(existing)) => {
                        existing.push_str(", ");
                        existing.push_str(value);
                    }
                    Some(_) => {}
                    None => {
                        headers.insert(key, Value::String(value.clone()));
                    }
                }
            }
            let payload = serde_json::json!({
                "status": data.status,
                "ok": data.ok,
                "url": data.url,
                "headers": headers,
                "body": data.body,
                "bytes": data.bytes,
            });
            (true, payload.to_string())
        }
        Err(err) => {
            let payload = serde_json::json!({
                "code": err.code.as_str(),
                "message": err.message,
            });
            (false, payload.to_string())
        }
    }
}

fn parse_url(args: &[JsValue]) -> JsResult<Url> {
    let raw = arg_string(args, 0, "url")?;
    check_sync_size(raw.len(), "url")?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(type_error("invalid url"));
    }
    let url = Url::parse(trimmed).map_err(|_| type_error("invalid url"))?;
    validate_http_url(&url)?;
    Ok(url)
}

fn validate_http_url(url: &Url) -> JsResult<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(type_error("url must use http or https"));
    }
    if url.host_str().is_none() {
        return Err(type_error("invalid url"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(type_error("url must not contain credentials"));
    }
    let after_scheme = url
        .as_str()
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    if after_scheme[..authority_end].contains('@') {
        return Err(type_error("url must not contain credentials"));
    }
    Ok(())
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn parse_method(
    options: Option<&JsObject>,
    fixed: Option<&str>,
    context: &mut Context,
) -> JsResult<String> {
    if let Some(method) = fixed {
        if option_value(options, "method", context)?.is_some() {
            return Err(type_error("method cannot be overridden for http shorthand"));
        }
        return Ok(method.to_string());
    }
    match option_value(options, "method", context)? {
        None => Ok("GET".to_string()),
        Some(value) => {
            let Some(text) = value.as_string() else {
                return Err(type_error("option method must be a string"));
            };
            let method = text.to_std_string_lossy();
            check_sync_size(method.len(), "method")?;
            if method.is_empty() || !method.bytes().all(is_token_byte) {
                return Err(type_error("invalid http method"));
            }
            Ok(method.to_ascii_uppercase())
        }
    }
}

fn is_forbidden_header(name: &str) -> bool {
    matches!(
        name,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "keep-alive"
            | "proxy-connection"
            | "te"
            | "trailer"
    ) || name.starts_with("proxy-")
}

fn parse_headers(
    options: Option<&JsObject>,
    context: &mut Context,
) -> JsResult<Vec<(String, String)>> {
    let Some(value) = option_value(options, "headers", context)? else {
        return Ok(Vec::new());
    };
    let Some(object) = value.as_object() else {
        return Err(type_error("headers must be a plain object"));
    };
    if value.is_callable() || object.is_array() || !is_plain_object(&object, context) {
        return Err(type_error("headers must be a plain object"));
    }
    let mut entries: Vec<(String, JsString)> = Vec::new();
    for key in object.own_property_keys(context)? {
        match key {
            PropertyKey::String(text) => entries.push((text.to_std_string_lossy(), text)),
            PropertyKey::Index(index) => {
                let name = index.get().to_string();
                entries.push((name.clone(), JsString::from(name)));
            }
            PropertyKey::Symbol(_) => {}
        }
    }
    let mut headers = Vec::new();
    for (name, key) in entries {
        let header_value = object.get(key, context)?;
        if header_value.is_null_or_undefined() {
            continue;
        }
        check_sync_size(name.len(), "header name")?;
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err(type_error("invalid header name"));
        }
        let lower = name.to_ascii_lowercase();
        if is_forbidden_header(&lower) {
            return Err(type_error("forbidden request header"));
        }
        let mut values = Vec::new();
        if let Some(text) = header_value.as_string() {
            values.push(text.to_std_string_lossy());
        } else if let Some(array_object) =
            header_value.as_object().filter(|object| object.is_array())
        {
            let array = JsArray::from_object(array_object)?;
            let length = array.length(context)?;
            for index in 0..length {
                let item = array.get(index as u32, context)?;
                let Some(text) = item.as_string() else {
                    return Err(type_error("header values must be strings or string arrays"));
                };
                values.push(text.to_std_string_lossy());
            }
        } else {
            return Err(type_error("header values must be strings or string arrays"));
        }
        for text in values {
            check_sync_size(text.len(), "header value")?;
            if http::header::HeaderValue::from_str(&text).is_err() {
                return Err(type_error("invalid header value"));
            }
            headers.push((lower.clone(), text));
        }
    }
    Ok(headers)
}

fn apply_query_override(url: &mut Url, value: &JsValue, context: &mut Context) -> JsResult<()> {
    let entries = collect_query_entries(value, context)?;
    if entries.is_empty() {
        return Ok(());
    }
    let override_keys: BTreeSet<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
    let mut kept_segments = Vec::new();
    if let Some(query) = url.query() {
        for segment in query.split('&') {
            if segment.is_empty() {
                continue;
            }
            let decoded_key = url::form_urlencoded::parse(segment.as_bytes())
                .next()
                .map(|(key, _)| key.into_owned())
                .unwrap_or_default();
            if !override_keys.contains(decoded_key.as_str()) {
                kept_segments.push(segment.to_string());
            }
        }
    }
    let mut overrides = url::form_urlencoded::Serializer::new(String::new());
    for (key, values) in &entries {
        for value in values {
            overrides.append_pair(key, value);
        }
    }
    let override_query = overrides.finish();
    let mut output = kept_segments.join("&");
    if !override_query.is_empty() {
        if !output.is_empty() {
            output.push('&');
        }
        output.push_str(&override_query);
    }
    check_sync_size(output.len(), "query")?;
    if output.is_empty() {
        url.set_query(None);
    } else {
        url.set_query(Some(&output));
    }
    Ok(())
}

fn bool_option(
    options: Option<&JsObject>,
    name: &str,
    default: bool,
    context: &mut Context,
) -> JsResult<bool> {
    match option_value(options, name, context)? {
        Some(value) => value
            .as_boolean()
            .ok_or_else(|| type_error(&format!("option {name} must be a boolean"))),
        None => Ok(default),
    }
}

fn integer_option(
    options: Option<&JsObject>,
    name: &str,
    context: &mut Context,
) -> JsResult<Option<f64>> {
    match option_value(options, name, context)? {
        Some(value) => {
            let Some(number) = value.as_number() else {
                return Err(type_error(&format!("option {name} must be an integer")));
            };
            if !number.is_finite() || number.fract() != 0.0 {
                return Err(type_error(&format!("option {name} must be an integer")));
            }
            Ok(Some(number))
        }
        None => Ok(None),
    }
}

fn timeout_option(options: Option<&JsObject>, context: &mut Context) -> JsResult<Option<Duration>> {
    match integer_option(options, "timeoutMs", context)? {
        Some(number) if (1.0..=MAX_SAFE_INTEGER).contains(&number) => {
            Ok(Some(Duration::from_millis(number as u64)))
        }
        Some(_) => Err(type_error("option timeoutMs must be a positive integer")),
        None => Ok(None),
    }
}

fn max_redirects_option(options: Option<&JsObject>, context: &mut Context) -> JsResult<usize> {
    match integer_option(options, "maxRedirects", context)? {
        Some(number) if (0.0..=MAX_SAFE_INTEGER).contains(&number) => Ok(number as usize),
        Some(_) => Err(type_error(
            "option maxRedirects must be a non-negative integer",
        )),
        None => Ok(5),
    }
}

fn size_option(options: Option<&JsObject>, name: &str, context: &mut Context) -> JsResult<usize> {
    match integer_option(options, name, context)? {
        Some(number) if number >= 1.0 && number <= HARD_MAX_BYTES as f64 => Ok(number as usize),
        Some(_) => Err(type_error(&format!(
            "option {name} must be an integer between 1 and 16 MiB"
        ))),
        None => Ok(DEFAULT_MAX_BYTES),
    }
}

fn response_type_option(
    options: Option<&JsObject>,
    context: &mut Context,
) -> JsResult<ResponseType> {
    match option_value(options, "responseType", context)? {
        None => Ok(ResponseType::Text),
        Some(value) => {
            let Some(text) = value.as_string() else {
                return Err(type_error("option responseType must be a string"));
            };
            match text.to_std_string_lossy().as_str() {
                "text" => Ok(ResponseType::Text),
                "base64" => Ok(ResponseType::Base64),
                _ => Err(type_error("option responseType must be text or base64")),
            }
        }
    }
}

fn json_stringify_body(value: &JsValue, context: &mut Context) -> JsResult<String> {
    let json = context.intrinsics().objects().json();
    let stringify = json.get(js_string!("stringify"), context)?;
    let Some(function) = stringify.as_object().filter(|object| object.is_callable()) else {
        return Err(type_error("body is not JSON serializable"));
    };
    let result = function
        .call(&JsValue::undefined(), &[value.clone()], context)
        .map_err(|_| type_error("body is not JSON serializable"))?;
    let Some(text) = result.as_string() else {
        return Err(type_error("body is not JSON serializable"));
    };
    check_sync_size(text.len(), "body")?;
    Ok(text.to_std_string_lossy())
}

fn parse_body(
    options: Option<&JsObject>,
    max_request_bytes: usize,
    context: &mut Context,
) -> JsResult<(Option<Vec<u8>>, bool)> {
    let Some(value) = option_value(options, "body", context)? else {
        return Ok((None, false));
    };
    let (bytes, is_json) = if let Some(text) = value.as_string() {
        (text.to_std_string_lossy().into_bytes(), false)
    } else if let Some(object) = value.as_object() {
        if value.is_callable() || (!object.is_array() && !is_plain_object(&object, context)) {
            return Err(type_error("body must be a string, plain object, or array"));
        }
        let text = json_stringify_body(&value, context)?;
        (text.into_bytes(), true)
    } else {
        return Err(type_error("body must be a string, plain object, or array"));
    };
    if bytes.len() > max_request_bytes {
        return Err(error("request body exceeds maxRequestBytes"));
    }
    Ok((Some(bytes), is_json))
}

fn optional_pem(
    options: Option<&JsObject>,
    name: &str,
    context: &mut Context,
) -> JsResult<Option<String>> {
    match option_value(options, name, context)? {
        Some(value) => {
            let Some(text) = value.as_string() else {
                return Err(type_error(&format!("option {name} must be a string")));
            };
            let text = text.to_std_string_lossy();
            check_sync_size(text.len(), name)?;
            Ok(Some(text))
        }
        None => Ok(None),
    }
}

fn parse_tls(
    options: Option<&JsObject>,
    url: &Url,
    context: &mut Context,
) -> JsResult<Option<CompiledTls>> {
    let Some(value) = option_value(options, "tls", context)? else {
        return Ok(None);
    };
    if url.scheme() != "https" {
        return Err(type_error("tls options require an https url"));
    }
    let Some(tls_options) = options_object(Some(&value), TLS_OPTIONS, context)? else {
        return Err(type_error("tls must be a plain object"));
    };
    let insecure_skip_verify =
        bool_option(Some(&tls_options), "insecureSkipVerify", false, context)?;
    let server_name = match option_value(Some(&tls_options), "serverName", context)? {
        Some(value) => {
            let Some(text) = value.as_string() else {
                return Err(type_error("option serverName must be a string"));
            };
            let text = text.to_std_string_lossy();
            if text.is_empty() {
                return Err(type_error("option serverName must not be empty"));
            }
            check_sync_size(text.len(), "tls.serverName")?;
            if rustls::pki_types::ServerName::try_from(text.as_str()).is_err() {
                return Err(type_error(
                    "option serverName must be a valid DNS name or IP address",
                ));
            }
            text
        }
        None => String::new(),
    };
    let ca_pem = match optional_pem(Some(&tls_options), "caPem", context)? {
        Some(pem) => {
            if pem.is_empty() {
                return Err(error("invalid TLS CA certificate"));
            }
            pem
        }
        None => String::new(),
    };
    let client_cert_pem = optional_pem(Some(&tls_options), "clientCertPem", context)?;
    let client_key_pem = optional_pem(Some(&tls_options), "clientKeyPem", context)?;
    if client_cert_pem.is_some() != client_key_pem.is_some() {
        return Err(error(
            "TLS client certificate and key must be provided together",
        ));
    }
    let (client_cert_pem, client_key_pem) = match (client_cert_pem, client_key_pem) {
        (Some(cert), Some(key)) => {
            if cert.is_empty() || key.is_empty() {
                return Err(error("invalid TLS client certificate or key"));
            }
            (cert, key)
        }
        _ => (String::new(), String::new()),
    };
    let settings = TlsSettings {
        insecure_skip_verify,
        server_name,
        ca_pem,
        client_cert_pem,
        client_key_pem,
    };
    let compiled = settings.compile().map_err(|message| error(&message))?;
    Ok(Some(compiled))
}

fn handle_http(
    fixed_method: Option<&str>,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (op_id, cancel, deadline, event_tx) = {
        let Some(state) = context.get_data::<HostState>() else {
            return Err(error("http is not available"));
        };
        let Some(op_id) = state.current_op.get() else {
            return Err(error("http requires an active operation"));
        };
        let Some(cancel) = state.current_cancel.borrow().clone() else {
            return Err(error("http requires an active operation"));
        };
        let deadline = state.op_deadlines.borrow().get(&op_id).copied();
        (op_id, cancel, deadline, state.event_tx.clone())
    };

    let mut url = parse_url(args)?;
    let options = options_object(args.get(1), HTTP_OPTIONS, context)?;
    let method = parse_method(options.as_ref(), fixed_method, context)?;
    let mut headers = parse_headers(options.as_ref(), context)?;
    if let Some(query) = option_value(options.as_ref(), "query", context)? {
        apply_query_override(&mut url, &query, context)?;
    }
    let max_request_bytes = size_option(options.as_ref(), "maxRequestBytes", context)?;
    let max_response_bytes = size_option(options.as_ref(), "maxResponseBytes", context)?;
    let timeout_ms = timeout_option(options.as_ref(), context)?;
    let follow_redirects = bool_option(options.as_ref(), "followRedirects", true, context)?;
    let max_redirects = max_redirects_option(options.as_ref(), context)?;
    let decompress = bool_option(options.as_ref(), "decompress", true, context)?;
    let response_type = response_type_option(options.as_ref(), context)?;
    let tls = parse_tls(options.as_ref(), &url, context)?;
    let (body, is_json_body) = parse_body(options.as_ref(), max_request_bytes, context)?;
    if is_json_body
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
    {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }

    // Operation deadline always bounds the request: if the deadline is at least
    // as early as timeoutMs, let the event loop cancel and report 504 timeout.
    let timeout = match (timeout_ms, deadline) {
        (Some(ms), Some(deadline)) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if ms < remaining { Some(ms) } else { None }
        }
        (Some(ms), None) => Some(ms),
        (None, _) => None,
    };

    let spec = HttpRequestSpec {
        url: url.to_string(),
        method,
        headers,
        body,
        timeout,
        follow_redirects,
        max_redirects,
        max_response_bytes,
        decompress,
        response_type,
        tls,
    };

    let runtime = match shared_runtime() {
        Ok(runtime) => runtime,
        Err(()) => return Err(error("failed to initialize http runtime")),
    };

    let request_id = {
        let Some(state) = context.get_data::<HostState>() else {
            return Err(error("http is not available"));
        };
        state.next_http_request_id()
    };
    let reserved = {
        let Some(state) = context.get_data::<HostState>() else {
            return Err(error("http is not available"));
        };
        state.try_reserve_http(op_id, request_id)
    };
    if !reserved {
        let busy_result: Result<HttpResponseData, HttpTaskError> =
            Err(HttpTaskError::new(HttpErrorCode::Busy));
        let (_, payload) = completion_payload(&busy_result);
        let promise = create_pending(context, request_id, op_id)?;
        settle_pending(context, request_id, false, &payload)?;
        return Ok(promise);
    }

    let promise = match create_pending(context, request_id, op_id) {
        Ok(promise) => promise,
        Err(err) => {
            if let Some(state) = context.get_data::<HostState>() {
                state.release_http_request(op_id, request_id);
            }
            return Err(err);
        }
    };

    runtime.spawn(async move {
        let result = http_client::execute(spec, cancel).await;
        let completion = HttpCompletion {
            op_id,
            request_id,
            result,
        };
        let _ = event_tx.send(WorkerEvent::HttpComplete(completion));
    });
    Ok(promise)
}

fn native_request(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(None, args, context)
}

fn native_get(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(Some("GET"), args, context)
}

fn native_head(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(Some("HEAD"), args, context)
}

fn native_post(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(Some("POST"), args, context)
}

fn native_put(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(Some("PUT"), args, context)
}

fn native_patch(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(Some("PATCH"), args, context)
}

fn native_delete(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    handle_http(Some("DELETE"), args, context)
}

/// Build the `http` module exports object.
pub(crate) fn build(context: &mut Context) -> JsResult<JsValue> {
    let request = native_function(context, "request", 2, native_request);
    let get = native_function(context, "get", 2, native_get);
    let head = native_function(context, "head", 2, native_head);
    let post = native_function(context, "post", 2, native_post);
    let put = native_function(context, "put", 2, native_put);
    let patch = native_function(context, "patch", 2, native_patch);
    let delete = native_function(context, "delete", 2, native_delete);
    Ok(module_object(
        context,
        vec![
            ("request", request),
            ("get", get),
            ("head", head),
            ("post", post),
            ("put", put),
            ("patch", patch),
            ("delete", delete),
        ],
    ))
}
