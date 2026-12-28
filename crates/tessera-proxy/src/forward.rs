//! Core HTTP forwarding for proxy routes.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;

use axum::extract::Request;
use axum::http::{HeaderMap, Uri, Version, header};
use axum::response::Response;
use percent_encoding::{AsciiSet, CONTROLS, utf8_percent_encode};

use crate::body::{limit_body, stream_response};
use crate::config::UpstreamConfig;
use crate::error::{
    default_error_response, error_response, log_proxy_failure, payload_too_large,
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
    let (limited_body, limit_state) = limit_body(body, route.config.max_body_bytes);
    let Some(guard) = route.balancer.pick(&HashSet::new()) else {
        log_proxy_failure(
            &route.site_id,
            &route.config.pattern,
            None,
            parts.method.as_str(),
            &decoded_path,
            "no upstream",
        );
        return default_error_response(&route.config);
    };
    let upstream_cfg = guard.upstream().cfg.clone();
    let upstream_log = upstream_cfg.url.as_str().to_string();
    let path = rewrite_path(&decoded_path, &route.config.rewrite, &upstream_cfg.base_path);
    let query = rewrite_query(
        parts.uri.query(),
        &route.config.rewrite.query,
    );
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
    let mut out_req = Request::new(limited_body);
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
            if limit_state.exceeded() {
                return payload_too_large();
            }
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                "timeout",
            );
            default_error_response(&route.config)
        }
        Ok(Err(_)) => {
            if limit_state.exceeded() {
                return payload_too_large();
            }
            log_proxy_failure(
                &route.site_id,
                &route.config.pattern,
                Some(&upstream_log),
                parts.method.as_str(),
                &decoded_path,
                "transport error",
            );
            default_error_response(&route.config)
        }
        Ok(Ok(response)) => {
            let status = response.status();
            let headers = build_response_headers(response.headers(), &route.config.response_headers);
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
            out
        }
    }
}
