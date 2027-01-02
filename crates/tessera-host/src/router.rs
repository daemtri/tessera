//! Axum router, host normalization and request handling.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::Response;
use bytes::Bytes;
use http_body_util::BodyExt;
use tessera_runtime::{RuntimeError, RuntimeRequest, RuntimeResponse};

use crate::HostConfig;
use crate::middleware::{RequestId, request_middleware};
use crate::registry::{MAX_REQUEST_BODY, MAX_RESPONSE_BODY, SiteRegistry};

const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
const TEXT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
const ACME_CHALLENGE_PREFIX: &str = "/.well-known/acme-challenge/";

#[derive(Clone)]
struct HostState {
    config: Arc<HostConfig>,
    registry: Arc<SiteRegistry>,
}

pub(crate) fn build_router(config: Arc<HostConfig>, registry: Arc<SiteRegistry>) -> Router {
    let state = HostState { config, registry };
    Router::new()
        .fallback(handle_request)
        .with_state(state)
        .layer(tower_http::compression::CompressionLayer::new().gzip(true))
        .layer(axum::middleware::from_fn(request_middleware))
}

async fn handle_request(State(state): State<HostState>, req: Request) -> Response {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let path = uri.path().to_string();
    let host = extract_host(&req);
    let peer_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let request_id = req
        .extensions()
        .get::<RequestId>()
        .map(|id| id.0.clone())
        .unwrap_or_default();
    let start = Instant::now();

    let (resp, site) =
        handle_inner(state, req, host.clone(), method.clone(), uri, peer_ip).await;
    let status = resp.status().as_u16();
    tracing::info!(
        request_id = %request_id,
        site = %site,
        method = %method,
        host = %host,
        path = %path,
        status,
        duration = ?start.elapsed(),
        "http request"
    );
    resp
}

async fn handle_inner(
    state: HostState,
    req: Request,
    host: String,
    method: Method,
    uri: Uri,
    peer_ip: Option<IpAddr>,
) -> (Response, String) {
    let path = uri.path();
    let is_api = is_api_path(path);

    if let Some(resp) = handle_acme_challenge(&state, &req) {
        return (resp, "host".into());
    }

    if path == "/api/healthz" {
        return (
            healthz_response(&method, &state.config.version),
            "host".into(),
        );
    }

    if wants_https_redirect(&req)
        && let Some(base) = resolve_https_base(&state, &host, path)
    {
        let status = if matches!(method, Method::GET | Method::HEAD) {
            StatusCode::MOVED_PERMANENTLY
        } else {
            StatusCode::PERMANENT_REDIRECT
        };
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = status;
        if let Ok(location) = HeaderValue::from_str(&redirect_target(&base, &uri)) {
            resp.headers_mut().insert(header::LOCATION, location);
        }
        let site = state
            .registry
            .resolve_request(&host, path)
            .map(|matched| matched.slot.config.id.clone())
            .or_else(|| {
                state
                    .registry
                    .resolve(&host)
                    .map(|slot| slot.config.id.clone())
            })
            .unwrap_or_else(|| "-".into());
        return (resp, site);
    }

    if !host.is_empty() && !state.registry.has_host(&host) {
        let registry = state.registry.clone();
        let _ = tokio::task::spawn_blocking(move || registry.maybe_rescan()).await;
    }

    let Some(route) = state.registry.resolve_request(&host, path) else {
        let resp = if is_api {
            api_error(StatusCode::NOT_FOUND, "接口不存在")
        } else {
            text_error(StatusCode::NOT_FOUND, "Not Found")
        };
        return (resp, "-".into());
    };
    let site = route.slot.config.id.clone();
    if route.needs_trailing_slash {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::PERMANENT_REDIRECT;
        if let Ok(location) = HeaderValue::from_str(&trailing_slash_target(&route.mount_path, &uri))
        {
            resp.headers_mut().insert(header::LOCATION, location);
        }
        return (resp, site);
    }
    let internal_path = if route.mount_path == "/" {
        path.to_string()
    } else {
        path[route.mount_path.len()..].to_string()
    };
    let Some(internal_uri) = internal_uri(&uri, &internal_path) else {
        let resp = if is_api {
            api_error(StatusCode::BAD_REQUEST, "请求无效")
        } else {
            text_error(StatusCode::BAD_REQUEST, "Bad Request")
        };
        return (resp, site);
    };
    let Some(runtime) = route.slot.runtime.clone() else {
        let resp = if is_api {
            api_error(StatusCode::SERVICE_UNAVAILABLE, "服务不可用")
        } else {
            text_error(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
        };
        return (resp, site);
    };

    if state.registry.is_shutdown() {
        return (unavailable(is_api), site);
    }
    if let Some(table) = runtime.proxy_table()
        && let Some(route) = table.match_request(&method, &internal_path)
    {
        let mut proxy_req = req;
        *proxy_req.uri_mut() = internal_uri.clone();
        return (route.handle(proxy_req, peer_ip).await, site);
    }
    if let Some(length) = content_length(&req)
        && length > MAX_REQUEST_BODY as u64
    {
        return (payload_too_large(is_api), site);
    }

    let (parts, body) = req.into_parts();
    let body = match read_body_limited(body, MAX_REQUEST_BODY, &state.registry).await {
        Ok(body) => body,
        Err(BodyReadError::TooLarge) => return (payload_too_large(is_api), site),
        Err(BodyReadError::Io) => {
            let resp = if is_api {
                api_error(StatusCode::BAD_REQUEST, "请求无效")
            } else {
                text_error(StatusCode::BAD_REQUEST, "Bad Request")
            };
            return (resp, site);
        }
        Err(BodyReadError::Shutdown) => return (unavailable(is_api), site),
    };

    let runtime_req = RuntimeRequest {
        method: parts.method,
        uri: internal_uri,
        host,
        headers: parts.headers,
        body,
    };
    match runtime.handle(runtime_req).await {
        Ok(response) => {
            let resp = match convert_runtime_response(response) {
                Ok(resp) => resp,
                Err(()) => {
                    tracing::error!(
                        site = %site,
                        reason = "response_too_large",
                        "site runtime response rejected"
                    );
                    runtime_failure(
                        is_api,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "接口处理失败",
                        "Internal Server Error",
                    )
                }
            };
            (resp, site)
        }
        Err(err) => {
            let kind = match &err {
                RuntimeError::Timeout => "timeout",
                RuntimeError::Unavailable(_) => "unavailable",
                RuntimeError::Failed(_) => "failed",
                RuntimeError::InvalidResponse(_) => "invalid_response",
            };
            let (status, api_message, text_message) = match err {
                RuntimeError::Timeout => {
                    (StatusCode::GATEWAY_TIMEOUT, "处理超时", "Gateway Timeout")
                }
                RuntimeError::Unavailable(_) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "服务不可用",
                    "Service Unavailable",
                ),
                RuntimeError::Failed(_) | RuntimeError::InvalidResponse(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "接口处理失败",
                    "Internal Server Error",
                ),
            };
            tracing::error!(site = %site, kind, "site runtime request failed");
            (
                runtime_failure(is_api, status, api_message, text_message),
                site,
            )
        }
    }
}

fn handle_acme_challenge(state: &HostState, req: &Request) -> Option<Response> {
    let lookup = state.config.acme_challenges.as_ref()?;
    let token = req.uri().path().strip_prefix(ACME_CHALLENGE_PREFIX)?;
    let method = req.method().as_str();
    let is_head = method == "HEAD";
    let is_get_or_head = method == "GET" || is_head;

    let mut resp = if !is_get_or_head {
        let mut resp = text_error(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
        resp.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        resp
    } else {
        let valid_token = !token.is_empty()
            && !token.contains('/')
            && token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
        let value = if valid_token {
            lookup.lookup(token)
        } else {
            None
        };
        match value {
            Some(value) => {
                let body = if is_head {
                    Body::empty()
                } else {
                    Body::from(value)
                };
                let mut resp = Response::new(body);
                *resp.status_mut() = StatusCode::OK;
                resp.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static(TEXT_CONTENT_TYPE),
                );
                resp
            }
            None => text_error(StatusCode::NOT_FOUND, "Not Found"),
        }
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if is_head {
        *resp.body_mut() = Body::empty();
    }
    Some(resp)
}

fn extract_host(req: &Request) -> String {
    let raw = req
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| req.uri().authority().map(|authority| authority.as_str()))
        .unwrap_or("");
    normalize_host(raw)
}

fn content_length(req: &Request) -> Option<u64> {
    req.headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn wants_https_redirect(req: &Request) -> bool {
    req.headers()
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(',')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("http")
        })
        .unwrap_or(false)
}

fn resolve_https_base(state: &HostState, host: &str, path: &str) -> Option<String> {
    if let Some(base) = state.config.base_url.as_deref() {
        let base = base.trim();
        if base.to_ascii_lowercase().starts_with("https://") {
            return Some(base.trim_end_matches('/').to_string());
        }
    }
    let slot = state
        .registry
        .resolve_request(host, path)
        .map(|matched| matched.slot)
        .or_else(|| state.registry.resolve(host))?;
    https_origin(&slot.config.base_url)
}

fn https_origin(base: &str) -> Option<String> {
    let trimmed = base.trim();
    if !trimmed.to_ascii_lowercase().starts_with("https://") {
        return None;
    }
    let rest = &trimmed["https://".len()..];
    let end = rest
        .find(|c| matches!(c, '/' | '?' | '#'))
        .unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some(trimmed[.."https://".len() + end].to_string())
}

fn internal_uri(uri: &Uri, internal_path: &str) -> Option<Uri> {
    let target = match uri.query() {
        Some(query) => format!("{internal_path}?{query}"),
        None => internal_path.to_string(),
    };
    target.parse().ok()
}

fn trailing_slash_target(mount_path: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(query) if !query.is_empty() => format!("{mount_path}/?{query}"),
        _ => format!("{mount_path}/"),
    }
}

fn redirect_target(base: &str, uri: &Uri) -> String {
    let mut path_and_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    if path_and_query.is_empty() {
        path_and_query = "/";
    }
    format!("{base}{path_and_query}")
}

fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

fn healthz_response(method: &Method, version: &str) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        let mut resp = api_error(StatusCode::METHOD_NOT_ALLOWED, "方法不允许");
        resp.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return resp;
    }
    let time = rfc3339_now();
    let version_json = serde_json::Value::String(version.to_string());
    let time_json = serde_json::Value::String(time);
    let body = if *method == Method::GET {
        Body::from(format!(
            r#"{{"ok":true,"service":"tessera","version":{version_json},"time":{time_json}}}"#
        ))
    } else {
        Body::empty()
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(JSON_CONTENT_TYPE),
    );
    resp
}

enum BodyReadError {
    TooLarge,
    Io,
    Shutdown,
}

async fn read_body_limited(
    body: Body,
    limit: usize,
    registry: &SiteRegistry,
) -> Result<Bytes, BodyReadError> {
    let mut body = body;
    let mut collected = Vec::new();
    let mut shutdown = registry.subscribe_shutdown();
    if *shutdown.borrow() {
        return Err(BodyReadError::Shutdown);
    }
    loop {
        let frame = tokio::select! {
            _ = shutdown.changed() => return Err(BodyReadError::Shutdown),
            frame = body.frame() => frame,
        };
        let Some(frame) = frame else {
            break;
        };
        let frame = frame.map_err(|_| BodyReadError::Io)?;
        if let Ok(data) = frame.into_data() {
            let new_len = collected.len().saturating_add(data.len());
            if new_len > limit {
                return Err(BodyReadError::TooLarge);
            }
            collected.extend_from_slice(&data);
        }
    }
    Ok(Bytes::from(collected))
}

fn unavailable(is_api: bool) -> Response {
    if is_api {
        api_error(StatusCode::SERVICE_UNAVAILABLE, "服务不可用")
    } else {
        text_error(StatusCode::SERVICE_UNAVAILABLE, "Service Unavailable")
    }
}

fn convert_runtime_response(response: RuntimeResponse) -> Result<Response, ()> {
    let RuntimeResponse {
        status,
        headers,
        body,
    } = response;
    if body.len() > MAX_RESPONSE_BODY {
        return Err(());
    }
    let connection_tokens = connection_header_tokens(&headers);
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = status;
    let out_headers = resp.headers_mut();
    for (name, value) in headers.iter() {
        if is_hop_by_hop(name)
            || name == header::CONTENT_LENGTH
            || connection_tokens.iter().any(|token| token == name.as_str())
        {
            continue;
        }
        out_headers.append(name.clone(), value.clone());
    }
    Ok(resp)
}

fn connection_header_tokens(headers: &HeaderMap) -> Vec<String> {
    let mut tokens = Vec::new();
    for value in headers.get_all(header::CONNECTION).iter() {
        if let Ok(text) = value.to_str() {
            for token in text.split(',') {
                let token = token.trim();
                if !token.is_empty() {
                    tokens.push(token.to_ascii_lowercase());
                }
            }
        }
    }
    tokens
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn payload_too_large(is_api: bool) -> Response {
    if is_api {
        api_error(StatusCode::PAYLOAD_TOO_LARGE, "请求体过大")
    } else {
        text_error(StatusCode::PAYLOAD_TOO_LARGE, "Payload Too Large")
    }
}

fn runtime_failure(
    is_api: bool,
    status: StatusCode,
    api_message: &str,
    text_message: &'static str,
) -> Response {
    if is_api {
        api_error(status, api_message)
    } else {
        text_error(status, text_message)
    }
}

fn api_error(status: StatusCode, message: &str) -> Response {
    let escaped = serde_json::Value::String(message.to_string());
    let mut resp = Response::new(Body::from(format!(r#"{{"ok":false,"error":{escaped}}}"#)));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(JSON_CONTENT_TYPE),
    );
    resp
}

fn text_error(status: StatusCode, message: &'static str) -> Response {
    let mut resp = Response::new(Body::from(message));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(TEXT_CONTENT_TYPE),
    );
    resp
}

fn rfc3339_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = seconds.div_euclid(86_400);
    let day_seconds = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = day_seconds / 3600;
    let minute = (day_seconds % 3600) / 60;
    let second = day_seconds % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Normalize a `Host` header or authority value.
///
/// Lowercases the host, strips any port (keeping IPv6 brackets), strips
/// trailing dots and returns an empty string for empty or invalid input.
pub fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return String::new();
        };
        let inside = &rest[..close];
        let after = &rest[close + 1..];
        if inside.is_empty() {
            return String::new();
        }
        if !after.is_empty() {
            let Some(port) = after.strip_prefix(':') else {
                return String::new();
            };
            if !valid_port(port) {
                return String::new();
            }
        }
        let inside = inside.to_ascii_lowercase();
        if !inside.contains(':')
            || !inside
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return String::new();
        }
        return format!("[{inside}]");
    }

    if trimmed.contains('[') || trimmed.contains(']') {
        return String::new();
    }
    let host_part = match trimmed.split_once(':') {
        Some((host, port)) => {
            if port.contains(':') || !valid_port(port) {
                return String::new();
            }
            host
        }
        None => trimmed,
    };
    let host = host_part.to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host.is_empty() || host.starts_with('.') || host.contains("..") {
        return String::new();
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
    {
        return String::new();
    }
    host.to_string()
}

fn valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.len() <= 5
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u16>().is_ok()
}
