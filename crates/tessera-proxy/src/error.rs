//! Proxy error responses and sanitized logging.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::json;

use crate::config::{ErrorResponseConfig, ProxyConfig};

pub(crate) fn error_response(cfg: &ErrorResponseConfig) -> Response {
    let mut response = Response::new(Body::from(cfg.body.clone()));
    *response.status_mut() = cfg.status;
    let headers = response.headers_mut();
    let mut has_content_type = false;
    for (name, values) in &cfg.headers {
        if name == header::CONTENT_TYPE {
            has_content_type = true;
        }
        for value in values {
            headers.append(name.clone(), value.clone());
        }
    }
    if !has_content_type {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
    }
    response
}

pub(crate) fn default_error_response(cfg: &ProxyConfig) -> Response {
    error_response(&cfg.error_response)
}

fn json_response(status: StatusCode, value: serde_json::Value) -> Response {
    let body = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    response
}

pub(crate) fn payload_too_large() -> Response {
    json_response(
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"ok": false, "error": "请求内容过大"}),
    )
}

#[allow(dead_code)]
pub(crate) fn bad_request_body() -> Response {
    json_response(
        StatusCode::BAD_REQUEST,
        json!({"ok": false, "error": "请求内容读取失败"}),
    )
}

#[allow(dead_code)]
pub(crate) fn unauthorized(challenge: &HeaderValue) -> Response {
    let mut response = Response::new(Body::from("Unauthorized"));
    *response.status_mut() = StatusCode::UNAUTHORIZED;
    let headers = response.headers_mut();
    headers.insert(header::WWW_AUTHENTICATE, challenge.clone());
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

pub(crate) fn upgrade_required() -> Response {
    let mut response = Response::new(Body::from("Upgrade Not Supported\n"));
    *response.status_mut() = StatusCode::UPGRADE_REQUIRED;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

pub(crate) fn log_proxy_failure(
    site_id: &str,
    pattern: &str,
    upstream: Option<&str>,
    method: &str,
    path: &str,
    summary: &str,
) {
    tracing::warn!(
        site = %site_id,
        pattern = %pattern,
        upstream = upstream.unwrap_or(""),
        method = %method,
        path = %path,
        error = %summary,
        "proxy request failed"
    );
}
