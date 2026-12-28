//! Request/response header rewriting and forwarding rules.

use std::net::IpAddr;

use http::{HeaderMap, HeaderName, HeaderValue, header};

use crate::config::{HeaderRules, ProxyConfig, UpstreamConfig};

const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
];

pub(crate) fn is_upgrade_request(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.trim().is_empty())
}

fn connection_tokens(headers: &HeaderMap) -> Vec<HeaderName> {
    let mut tokens = Vec::new();
    for value in headers.get_all(header::CONNECTION) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for token in text.split(',') {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            if let Ok(name) = HeaderName::from_bytes(token.as_bytes()) {
                tokens.push(name);
            }
        }
    }
    tokens
}

fn strip_hop_by_hop(headers: &mut HeaderMap, keep_upgrade: bool) {
    let upgrade_name = HeaderName::from_static("upgrade");
    for token in connection_tokens(headers) {
        if keep_upgrade && token == upgrade_name {
            continue;
        }
        headers.remove(token);
    }
    for name in HOP_BY_HOP {
        if keep_upgrade && (*name == "connection" || *name == "upgrade") {
            continue;
        }
        headers.remove(*name);
    }
    let proxy_names: Vec<HeaderName> = headers
        .keys()
        .filter(|name| name.as_str().starts_with("proxy-"))
        .cloned()
        .collect();
    for name in proxy_names {
        headers.remove(name);
    }
    if keep_upgrade {
        if headers.contains_key(header::UPGRADE) {
            headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        } else {
            headers.remove(header::CONNECTION);
        }
    }
}

fn apply_forwarded_headers(
    headers: &mut HeaderMap,
    client_host: &str,
    peer_ip: Option<IpAddr>,
) {
    let xff_name = HeaderName::from_static("x-forwarded-for");
    let existing = headers
        .get(&xff_name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if let Some(ip) = peer_ip {
        let combined = if existing.is_empty() {
            ip.to_string()
        } else {
            format!("{existing}, {ip}")
        };
        if let Ok(value) = HeaderValue::from_str(&combined) {
            headers.insert(xff_name, value);
        }
    }

    let proto_name = HeaderName::from_static("x-forwarded-proto");
    let proto = headers
        .get(&proto_name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("http")
        .to_string();
    if let Ok(value) = HeaderValue::from_str(&proto) {
        headers.insert(proto_name, value);
    }

    let host_name = HeaderName::from_static("x-forwarded-host");
    if let Ok(value) = HeaderValue::from_str(client_host) {
        headers.insert(host_name, value);
    }
}

pub(crate) fn apply_header_rules(headers: &mut HeaderMap, rules: &HeaderRules) {
    for name in &rules.remove {
        headers.remove(name);
    }
    for (name, values) in &rules.set {
        headers.remove(name);
        for value in values {
            headers.append(name.clone(), value.clone());
        }
    }
    for (name, values) in &rules.add {
        for value in values {
            headers.append(name.clone(), value.clone());
        }
    }
}

pub(crate) fn build_request_headers(
    incoming: &HeaderMap,
    cfg: &ProxyConfig,
    upstream: &UpstreamConfig,
    client_host: &str,
    peer_ip: Option<IpAddr>,
    is_upgrade: bool,
) -> HeaderMap {
    let mut headers = incoming.clone();
    strip_hop_by_hop(&mut headers, is_upgrade);
    if cfg.basic_auth.is_some() {
        headers.remove(header::AUTHORIZATION);
    }
    apply_forwarded_headers(&mut headers, client_host, peer_ip);
    headers.remove(header::HOST);
    apply_header_rules(&mut headers, &cfg.request_headers);

    let host = if cfg.preserve_host && !client_host.is_empty() {
        client_host.to_string()
    } else if let Some(host) = cfg.host.as_deref().filter(|host| !host.is_empty()) {
        host.to_string()
    } else {
        upstream.authority_host()
    };
    if let Ok(value) = HeaderValue::from_str(&host) {
        headers.insert(header::HOST, value);
    }
    if !cfg.compression_gzip {
        headers.remove(header::ACCEPT_ENCODING);
    }
    headers
}

pub(crate) fn build_response_headers(
    incoming: &HeaderMap,
    rules: &HeaderRules,
) -> HeaderMap {
    let mut headers = incoming.clone();
    strip_hop_by_hop(&mut headers, false);
    apply_header_rules(&mut headers, rules);
    headers
}

pub(crate) fn build_upgrade_response_headers(
    incoming: &HeaderMap,
    rules: &HeaderRules,
) -> HeaderMap {
    let original_upgrade = incoming.get(header::UPGRADE).cloned();
    let mut headers = incoming.clone();
    strip_hop_by_hop(&mut headers, true);
    apply_header_rules(&mut headers, rules);
    if !headers.contains_key(header::UPGRADE)
        && let Some(value) = original_upgrade
    {
        headers.insert(header::UPGRADE, value);
    }
    headers.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
    headers
}
