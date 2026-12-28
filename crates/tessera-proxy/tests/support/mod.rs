#![allow(dead_code)]

pub mod tls;

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::Json;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use serde_json::{Value, json};
use tessera_proxy::{ProxyTable, ProxyTableBuilder};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use url::Url;

pub fn build_table(site_id: &str, entries: &[(&str, Value)]) -> Arc<ProxyTable> {
    let mut builder = ProxyTableBuilder::new(site_id);
    for (pattern, config) in entries {
        builder
            .register(pattern, config.clone())
            .unwrap_or_else(|err| panic!("register {pattern}: {err}"));
    }
    builder.finish()
}

pub async fn call_proxy(
    table: &Arc<ProxyTable>,
    method: &str,
    uri: &str,
    headers: HeaderMap,
    body: Body,
    peer_ip: Option<IpAddr>,
) -> Response {
    let method = Method::from_bytes(method.as_bytes()).unwrap();
    let path = uri.split('?').next().unwrap_or("/");
    let route = table
        .match_request(&method, path)
        .unwrap_or_else(|| panic!("no proxy match for {method} {uri}"));
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .body(body)
        .unwrap();
    *req.headers_mut() = headers;
    route.handle(req, peer_ip).await
}

pub async fn spawn_http_upstream(router: Router) -> (Url, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (Url::parse(&format!("http://{addr}")).unwrap(), handle)
}

pub async fn spawn_proxy_server(table: Arc<ProxyTable>) -> (Url, JoinHandle<()>) {
    let router = Router::new()
        .fallback(proxy_fallback)
        .with_state(table);
    spawn_http_upstream(router).await
}

async fn proxy_fallback(State(table): State<Arc<ProxyTable>>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    match table.match_request(&method, &path) {
        Some(route) => route.handle(req, None).await,
        None => (StatusCode::NOT_FOUND, "no proxy match").into_response(),
    }
}

pub fn echo_upstream() -> Router {
    Router::new().fallback(any(echo_handler))
}

async fn echo_handler(req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, 32 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let path = percent_encoding::percent_decode_str(parts.uri.path())
        .decode_utf8_lossy()
        .into_owned();
    let mut query: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()) {
        query
            .entry(key.into_owned())
            .or_default()
            .push(value.into_owned());
    }
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in &parts.headers {
        if let Ok(text) = value.to_str() {
            headers
                .entry(name.as_str().to_string())
                .or_default()
                .push(text.to_string());
        }
    }
    let host = parts
        .headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| parts.uri.authority().map(|value| value.to_string()))
        .unwrap_or_default();
    Json(json!({
        "method": parts.method.as_str(),
        "path": path,
        "query": query,
        "host": host,
        "headers": headers,
        "body": String::from_utf8_lossy(&bytes),
        "body_len": bytes.len(),
    }))
    .into_response()
}

pub async fn body_bytes(response: Response) -> bytes::Bytes {
    axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body")
}

pub fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            axum::http::HeaderValue::from_str(value).unwrap(),
        );
    }
    map
}

pub async fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut predicate: F) {
    let start = Instant::now();
    while !predicate() {
        if start.elapsed() >= timeout {
            panic!("condition not met within {timeout:?}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
