//! Core HTTP forwarding for proxy routes.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, Uri, Version, header};
use axum::response::Response;
use http_body_util::BodyExt;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use crate::body::{LimitState, limit_body, stream_response};
use crate::config::UpstreamConfig;
use crate::error::{
    bad_request_body, default_error_response, error_response, log_proxy_failure,
    payload_too_large,
};
use crate::headers::{build_request_headers, build_response_headers};
use crate::path::{decode_and_validate_path, rewrite_path, rewrite_query};
use crate::route::ProxyRoute;

const PATH_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'#')
    .add(b'?')
    .add(b'{')
    .add(b'}')
    .add(b'%')
    .add(b'\\')
    .add(b'^')
    .add(b'|')
    .add(b'[')
    .add(b']');

fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn raw_client_host(headers: &HeaderMap, uri: &Uri) -> String {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .filter(|host| !host.is_empty())
        .or_else(|| uri.authority().map(|authority| authority.to_string()))
        .unwrap_or_default()
}

fn build_upstream_uri(upstream: &UpstreamConfig, path: &str, query: &str) -> Option<Uri> {
    let origin = upstream.url.origin().ascii_serialization();
    let mut target = format!("{origin}{}", utf8_percent_encode(path, PATH_ENCODE_SET));
    if !query.is_empty() {
        target.push('?');
        target.push_str(query);
    }
    target.parse::<Uri>().ok()
}

enum BufferError {
    TooLarge,
    Read,
}

async fn buffer_body(mut body: Body, max: u64) -> Result<Vec<u8>, BufferError> {
    let mut data = Vec::new();
    let mut total = 0u64;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| BufferError::Read)?;
        if let Ok(chunk) = frame.into_data() {
            let len = chunk.len() as u64;
            if total.saturating_add(len) > max {
                return Err(BufferError::TooLarge);
            }
            total += len;
            data.extend_from_slice(&chunk);
        }
    }
    Ok(data)
}

pub(crate) async fn handle_normal(
    route: Arc<ProxyRoute>,
    req: Request,
    peer_ip: Option<IpAddr>,
) -> Response {
    let (parts, body) = req.into_parts();
    let Some(decoded_path) = decode_and_validate_path(parts.uri.path()) else {
        return error_response(&route.config.error_response);
    };
    let client_host = raw_client_host(&parts.headers, &parts.uri);
    if let Some(length) = content_length(&parts.headers)
        && length > route.config.max_body_bytes
    {
        return payload_too_large();
    }

    let retry_method = route.config.retry.methods.contains(&parts.method);
    let attempts = if retry_method {
        usize::from(route.config.retry.attempts).max(1)
    } else {
        1
    };
    let (buffered, mut streaming_body, limit_state): (
        Option<Vec<u8>>,
        Option<Body>,
        Option<LimitState>,
    ) = if attempts > 1 && retry_method {
        let bytes = match buffer_body(body, route.config.max_body_bytes).await {
            Ok(bytes) => bytes,
            Err(BufferError::TooLarge) => return payload_too_large(),
            Err(BufferError::Read) => return bad_request_body(),
        };
        (Some(bytes), None, None)
    } else {
        let (body, state) = limit_body(body, route.config.max_body_bytes);
        (None, Some(body), Some(state))
    };

    let mut exclude = HashSet::new();
    let mut last_error: Option<&'static str> = None;
    let mut last_upstream: Option<String> = None;

    for attempt in 0..attempts {
        if attempt > 0 {
            let backoff = route
                .config
                .retry
                .backoff
                .saturating_mul(attempt as u32);
            if !backoff.is_zero() {
                tokio::time::sleep(backoff).await;
            }
        }

        let guard = match route.balancer.pick(&exclude) {
            Some(guard) => guard,
            None if attempt > 0 => {
                exclude.clear();
                match route.balancer.pick(&exclude) {
                    Some(guard) => guard,
                    None => {
                        let summary = last_error.unwrap_or("no upstream");
                        log_proxy_failure(
                            &route.site_id,
                            &route.config.pattern,
                            last_upstream.as_deref(),
                            parts.method.as_str(),
                            &decoded_path,
                            summary,
                        );
                        return default_error_response(&route.config);
                    }
                }
            }
            None => {
                log_proxy_failure(
                    &route.site_id,
                    &route.config.pattern,
                    None,
                    parts.method.as_str(),
                    &decoded_path,
                    "no upstream",
                );
                return default_error_response(&route.config);
            }
        };
        exclude.insert(guard.index);

        let upstream_cfg = guard.upstream().cfg.clone();
        let upstream_log = upstream_cfg.url.as_str().to_string();
        last_upstream = Some(upstream_log.clone());
        let path = rewrite_path(
            &decoded_path,
            &route.config.rewrite,
            &upstream_cfg.base_path,
        );
        let query = rewrite_query(parts.uri.query(), &route.config.rewrite.query);
        let Some(uri) = build_upstream_uri(&upstream_cfg, &path, &query) else {
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                "invalid upstream uri",
            );
            return default_error_response(&route.config);
        };
        let headers = build_request_headers(
            &parts.headers,
            &route.config,
            &upstream_cfg,
            &client_host,
            peer_ip,
            false,
        );
        let request_body = if let Some(bytes) = &buffered {
            Body::from(bytes.clone())
        } else {
            streaming_body
                .take()
                .expect("streaming body is only used for a single attempt")
        };
        let mut out_req = Request::new(request_body);
        *out_req.method_mut() = parts.method.clone();
        *out_req.uri_mut() = uri;
        *out_req.version_mut() = Version::HTTP_11;
        *out_req.headers_mut() = headers;

        let result = tokio::time::timeout(
            route.config.timeouts.response,
            route.client.send(out_req),
        )
        .await;
        match result {
            Err(_) => {
                if limit_state.as_ref().is_some_and(LimitState::exceeded) {
                    return payload_too_large();
                }
                last_error = Some("timeout");
                if attempt + 1 < attempts {
                    drop(guard);
                    continue;
                }
                log_proxy_failure(
                    &route.site_id,
                    &route.config.pattern,
                    Some(&upstream_log),
                    parts.method.as_str(),
                    &decoded_path,
                    "timeout",
                );
                return default_error_response(&route.config);
            }
            Ok(Err(_)) => {
                if limit_state.as_ref().is_some_and(LimitState::exceeded) {
                    return payload_too_large();
                }
                last_error = Some("transport error");
                if attempt + 1 < attempts {
                    drop(guard);
                    continue;
                }
                log_proxy_failure(
                    &route.site_id,
                    &route.config.pattern,
                    Some(&upstream_log),
                    parts.method.as_str(),
                    &decoded_path,
                    "transport error",
                );
                return default_error_response(&route.config);
            }
            Ok(Ok(response)) => {
                let status = response.status();
                if status != StatusCode::SWITCHING_PROTOCOLS
                    && route.config.retry.statuses.contains(&status)
                    && attempt + 1 < attempts
                {
                    drop(response);
                    drop(guard);
                    continue;
                }
                let headers =
                    build_response_headers(response.headers(), &route.config.response_headers);
                let body = stream_response(
                    response.into_body(),
                    route.config.timeouts.idle,
                    route.config.streaming.flush_interval_ms,
                    guard,
                    route.clone(),
                );
                let mut out = Response::new(body);
                *out.status_mut() = status;
                *out.headers_mut() = headers;
                return out;
            }
        }
    }

    log_proxy_failure(
        &route.site_id,
        &route.config.pattern,
        last_upstream.as_deref(),
        parts.method.as_str(),
        &decoded_path,
        last_error.unwrap_or("no upstream"),
    );
    default_error_response(&route.config)
}
