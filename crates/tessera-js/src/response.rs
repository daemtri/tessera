//! Response outcome parsing and HTTP response construction.

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::Value;
use tessera_runtime::RuntimeResponse;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResponseKind {
    Json,
    Text,
    Empty,
    Render,
    Page,
}

#[derive(Debug)]
pub(crate) struct RenderPayload {
    pub(crate) template: String,
    pub(crate) data: Value,
}

#[derive(Debug)]
pub(crate) struct PagePayload {
    pub(crate) mode: String,
    pub(crate) html: String,
    pub(crate) state: Value,
    pub(crate) props: Value,
    pub(crate) title: Option<String>,
    pub(crate) lang: Option<String>,
    pub(crate) favicon: Option<String>,
}

#[derive(Debug)]
pub(crate) struct ParsedResponse {
    pub(crate) kind: ResponseKind,
    pub(crate) status: StatusCode,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Bytes,
    pub(crate) render: Option<RenderPayload>,
    pub(crate) page: Option<PagePayload>,
}

#[derive(Debug)]
pub(crate) enum Outcome {
    Success(ParsedResponse),
    HandlerError(String),
}

pub(crate) fn parse_outcome(raw: &str) -> Result<Outcome, String> {
    let value: Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid outcome json: {err}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "outcome is not an object".to_string())?;
    let ok = obj
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or_else(|| "outcome is missing ok".to_string())?;
    if !ok {
        let error = obj
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown js error");
        return Ok(Outcome::HandlerError(truncate_chars(error, 512)));
    }

    let kind = match obj.get("kind").and_then(Value::as_str) {
        Some("json") => ResponseKind::Json,
        Some("text") => ResponseKind::Text,
        Some("empty") => ResponseKind::Empty,
        Some("render") => ResponseKind::Render,
        Some("page") => ResponseKind::Page,
        _ => return Err("invalid response kind".to_string()),
    };
    let status_num = obj
        .get("status")
        .and_then(Value::as_u64)
        .ok_or_else(|| "missing response status".to_string())?;
    if !(200..=599).contains(&status_num) {
        return Err("invalid response status".to_string());
    }
    let status = StatusCode::from_u16(status_num as u16)
        .map_err(|_| "invalid response status".to_string())?;

    let headers = parse_headers(obj.get("headers"))?;
    let body = match kind {
        ResponseKind::Empty | ResponseKind::Render | ResponseKind::Page => Bytes::new(),
        ResponseKind::Json | ResponseKind::Text => {
            let body_str = obj
                .get("body")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing response body".to_string())?;
            Bytes::from(body_str.as_bytes().to_vec())
        }
    };
    let render = if kind == ResponseKind::Render {
        let template = obj
            .get("template")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing render template".to_string())?
            .to_string();
        let data_str = obj
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing render data".to_string())?;
        let data: Value =
            serde_json::from_str(data_str).map_err(|_| "invalid render data".to_string())?;
        Some(RenderPayload { template, data })
    } else {
        None
    };
    let page = if kind == ResponseKind::Page {
        let mode = obj
            .get("mode")
            .and_then(Value::as_str)
            .filter(|mode| *mode == "ssr" || *mode == "csr")
            .ok_or_else(|| "invalid page mode".to_string())?
            .to_string();
        let html = obj
            .get("html")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing page html".to_string())?
            .to_string();
        let state_str = obj
            .get("state")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing page state".to_string())?;
        let state: Value =
            serde_json::from_str(state_str).map_err(|_| "invalid page state".to_string())?;
        let props_str = obj
            .get("props")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing page props".to_string())?;
        let props: Value =
            serde_json::from_str(props_str).map_err(|_| "invalid page props".to_string())?;
        let title = match obj.get("title") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => return Err("invalid page title".to_string()),
        };
        let lang = match obj.get("lang") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => return Err("invalid page lang".to_string()),
        };
        let favicon = match obj.get("favicon") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => return Err("invalid page favicon".to_string()),
        };
        Some(PagePayload {
            mode,
            html,
            state,
            props,
            title,
            lang,
            favicon,
        })
    } else {
        None
    };

    Ok(Outcome::Success(ParsedResponse {
        kind,
        status,
        headers,
        body,
        render,
        page,
    }))
}

fn parse_headers(value: Option<&Value>) -> Result<Vec<(String, String)>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let pairs = value
        .as_array()
        .ok_or_else(|| "response headers are not an array".to_string())?;
    let mut headers = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let arr = pair
            .as_array()
            .ok_or_else(|| "invalid response header entry".to_string())?;
        if arr.len() != 2 {
            return Err("invalid response header entry".to_string());
        }
        let name = arr[0]
            .as_str()
            .ok_or_else(|| "invalid response header name".to_string())?;
        let value = arr[1]
            .as_str()
            .ok_or_else(|| "invalid response header value".to_string())?;
        headers.push((name.to_string(), value.to_string()));
    }
    Ok(headers)
}

pub(crate) fn build_response(parsed: ParsedResponse) -> Result<RuntimeResponse, String> {
    let mut headers = HeaderMap::new();
    match parsed.kind {
        ResponseKind::Json => {
            insert_static(
                &mut headers,
                "content-type",
                "application/json; charset=utf-8",
            );
            insert_static(&mut headers, "cache-control", "no-store");
        }
        ResponseKind::Text => {
            insert_static(&mut headers, "content-type", "text/plain; charset=utf-8");
            insert_static(&mut headers, "cache-control", "no-store");
        }
        ResponseKind::Empty => {}
        ResponseKind::Render => {
            return Err("render response requires template rendering".to_string());
        }
        ResponseKind::Page => {
            return Err("page response requires frontend shell rendering".to_string());
        }
    }

    for (name, value) in parsed.headers {
        if name.is_empty() || name.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err("invalid response header name".to_string());
        }
        let lower = name.to_ascii_lowercase();
        let header_name = HeaderName::from_bytes(lower.as_bytes())
            .map_err(|_| "invalid response header name".to_string())?;
        let header_value = HeaderValue::from_str(&value)
            .map_err(|_| "invalid response header value".to_string())?;
        headers.insert(header_name, header_value);
    }

    Ok(RuntimeResponse {
        status: parsed.status,
        headers,
        body: parsed.body,
    })
}

pub(crate) fn html_response(status: StatusCode, body: String) -> RuntimeResponse {
    let mut headers = HeaderMap::new();
    insert_static(&mut headers, "content-type", "text/html; charset=utf-8");
    insert_static(&mut headers, "cache-control", "no-cache");
    RuntimeResponse {
        status,
        headers,
        body: Bytes::from(body),
    }
}

fn insert_static(headers: &mut HeaderMap, name: &'static str, value: &'static str) {
    headers.insert(
        HeaderName::from_static(name),
        HeaderValue::from_static(value),
    );
}

pub(crate) fn not_found_response() -> RuntimeResponse {
    text_fixed(StatusCode::NOT_FOUND, "404 Not Found")
}

pub(crate) fn handler_error_response(is_api: bool) -> RuntimeResponse {
    if is_api {
        json_fixed(
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"ok":false,"error":"接口处理失败"}"#,
        )
    } else {
        text_fixed(StatusCode::INTERNAL_SERVER_ERROR, "接口处理失败")
    }
}

fn json_fixed(status: StatusCode, body: &'static str) -> RuntimeResponse {
    let mut headers = HeaderMap::new();
    insert_static(
        &mut headers,
        "content-type",
        "application/json; charset=utf-8",
    );
    insert_static(&mut headers, "cache-control", "no-store");
    RuntimeResponse {
        status,
        headers,
        body: Bytes::from_static(body.as_bytes()),
    }
}

fn text_fixed(status: StatusCode, body: &'static str) -> RuntimeResponse {
    let mut headers = HeaderMap::new();
    insert_static(&mut headers, "content-type", "text/plain; charset=utf-8");
    insert_static(&mut headers, "cache-control", "no-store");
    RuntimeResponse {
        status,
        headers,
        body: Bytes::from_static(body.as_bytes()),
    }
}

pub(crate) fn truncate_chars(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in input.chars().enumerate() {
        if idx >= max_chars {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}
