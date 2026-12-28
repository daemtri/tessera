mod support;

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::any;
use bytes::Bytes;
use futures_util::stream;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use support::{
    body_bytes, build_table, call_proxy, echo_upstream, headers, spawn_http_upstream,
};
use tessera_proxy::ProxyTable;

fn parse_json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("json body")
}

#[tokio::test]
async fn forwards_rewrite_query_headers_and_forwarded() {
    #[derive(Clone, Debug, Default)]
    struct Captured {
        method: String,
        path: String,
        query: std::collections::BTreeMap<String, Vec<String>>,
        host: String,
        headers: std::collections::BTreeMap<String, Vec<String>>,
        body: String,
    }
    let captured = Arc::new(Mutex::new(Captured::default()));
    let captured_handler = captured.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let captured = captured_handler.clone();
        async move {
            let (parts, body) = req.into_parts();
            let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
            let mut query = std::collections::BTreeMap::new();
            for (k, v) in url::form_urlencoded::parse(parts.uri.query().unwrap_or("").as_bytes()) {
                query
                    .entry(k.into_owned())
                    .or_insert_with(Vec::new)
                    .push(v.into_owned());
            }
            let mut header_map = std::collections::BTreeMap::new();
            for (name, value) in &parts.headers {
                if let Ok(text) = value.to_str() {
                    header_map
                        .entry(name.as_str().to_string())
                        .or_insert_with(Vec::new)
                        .push(text.to_string());
                }
            }
            *captured.lock().unwrap() = Captured {
                method: parts.method.to_string(),
                path: parts.uri.path().to_string(),
                query,
                host: parts
                    .headers
                    .get(header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string(),
                headers: header_map,
                body: String::from_utf8_lossy(&bytes).into_owned(),
            };
            let mut response = Response::new(Body::from("upstream-body"));
            *response.status_mut() = StatusCode::CREATED;
            let headers = response.headers_mut();
            headers.append("x-multi", "one".parse().unwrap());
            headers.append("x-multi", "two".parse().unwrap());
            headers.insert("x-remove-me", "gone".parse().unwrap());
            headers.insert("x-set-me", "old".parse().unwrap());
            headers.insert("x-add-me", "base".parse().unwrap());
            headers.insert("proxy-custom-resp", "leak".parse().unwrap());
            response
        }
    }));
    let (upstream_url, _upstream_task) = spawn_http_upstream(upstream).await;
    let upstream_base = format!("{}/base", upstream_url.as_str().trim_end_matches('/'));
    let cfg = json!({
        "upstreams": [upstream_base],
        "rewrite": {
            "stripPrefix": "/api",
            "pathRegex": "^/v1/(.*)$",
            "replacement": "/$1",
            "addPrefix": "/pre",
            "query": {
                "remove": ["debug"],
                "set": {"keep": "new"},
                "add": {"multi": "b", "extra": "e"}
            }
        },
        "host": "backend.internal",
        "headers": {
            "request": {
                "remove": ["Authorization", "Cookie"],
                "set": {"X-Custom": ["set1", "set2"]},
                "add": {"X-Added": "yes"}
            },
            "response": {
                "remove": ["X-Remove-Me"],
                "set": {"X-Set-Me": "new"},
                "add": {"X-Add-Me": "extra"}
            }
        }
    });
    let table: Arc<ProxyTable> = build_table("testsite", &[("/api", cfg)]);

    let mut incoming = headers(&[
        ("Host", "Test.Example.com:8080"),
        ("Authorization", "Bearer secret"),
        ("Cookie", "session=secret"),
        ("X-Custom", "client"),
        ("X-Added", "base"),
        ("X-Forwarded-For", "203.0.113.9"),
        ("Connection", "X-Hop"),
        ("X-Hop", "secret-hop"),
        ("Proxy-Custom", "leak"),
    ]);
    incoming.insert(header::CONTENT_LENGTH, "10".parse().unwrap());
    let response = call_proxy(
        &table,
        "POST",
        "/api/v1/items?debug=1&keep=old&multi=a&other=z",
        incoming,
        Body::from("hello-body"),
        Some(Ipv4Addr::new(192, 0, 2, 1).into()),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        response
            .headers()
            .get_all("x-multi")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["one", "two"]
    );
    assert!(response.headers().get("x-remove-me").is_none());
    assert!(response.headers().get("proxy-custom-resp").is_none());
    assert_eq!(response.headers().get("x-set-me").unwrap(), "new");
    assert_eq!(
        response
            .headers()
            .get_all("x-add-me")
            .iter()
            .map(|value| value.to_str().unwrap())
            .collect::<Vec<_>>(),
        vec!["base", "extra"]
    );
    assert_eq!(body_bytes(response).await.as_ref(), b"upstream-body");

    let got = captured.lock().unwrap().clone();
    assert_eq!(got.method, "POST");
    assert_eq!(got.path, "/base/pre/items");
    assert_eq!(
        got.query,
        std::collections::BTreeMap::from([
            ("extra".to_string(), vec!["e".to_string()]),
            ("keep".to_string(), vec!["new".to_string()]),
            (
                "multi".to_string(),
                vec!["a".to_string(), "b".to_string()]
            ),
            ("other".to_string(), vec!["z".to_string()]),
        ])
    );
    assert_eq!(got.host, "backend.internal");
    assert_eq!(got.body, "hello-body");
    for absent in [
        "authorization",
        "cookie",
        "x-hop",
        "connection",
        "proxy-custom",
    ] {
        assert!(
            !got.headers.contains_key(absent),
            "header {absent} leaked: {:?}",
            got.headers
        );
    }
    assert_eq!(
        got.headers.get("x-custom").cloned(),
        Some(vec!["set1".to_string(), "set2".to_string()])
    );
    assert_eq!(
        got.headers.get("x-added").cloned(),
        Some(vec!["base".to_string(), "yes".to_string()])
    );
    assert_eq!(
        got.headers.get("x-forwarded-for").cloned(),
        Some(vec!["203.0.113.9, 192.0.2.1".to_string()])
    );
    assert_eq!(
        got.headers.get("x-forwarded-proto").cloned(),
        Some(vec!["http".to_string()])
    );
    assert_eq!(
        got.headers.get("x-forwarded-host").cloned(),
        Some(vec!["Test.Example.com:8080".to_string()])
    );

    let response = call_proxy(
        &table,
        "GET",
        "/api/v1/items",
        headers(&[
            ("Host", "Test.Example.com:8080"),
            ("X-Forwarded-Proto", "https, http"),
        ]),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let _ = body_bytes(response).await;
    let got = captured.lock().unwrap().clone();
    assert_eq!(
        got.headers.get("x-forwarded-proto").cloned(),
        Some(vec!["https".to_string()])
    );
}

#[tokio::test]
async fn host_modes_and_upstream_base_path() {
    let upstream = echo_upstream();
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let upstream_base = format!("{}/base", upstream_url.as_str().trim_end_matches('/'));
    let table = build_table(
        "site",
        &[
            (
                "/default",
                json!({"upstreams": [upstream_base]}),
            ),
            (
                "/preserve",
                json!({"upstreams": [upstream_url.as_str()], "preserveHost": true}),
            ),
            (
                "/named",
                json!({"upstreams": [upstream_url.as_str()], "host": "named.internal"}),
            ),
        ],
    );

    let response = call_proxy(
        &table,
        "GET",
        "/default/x",
        headers(&[("Host", "Test.Example.com:8080")]),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    let upstream_host = upstream_url.authority().to_string();
    assert_eq!(echoed["path"], "/base/default/x");
    assert_eq!(echoed["host"], upstream_host.as_str());

    let response = call_proxy(
        &table,
        "GET",
        "/preserve/x",
        headers(&[("Host", "Test.Example.com:8080")]),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(echoed["host"], "Test.Example.com:8080");

    let response = call_proxy(
        &table,
        "GET",
        "/named/x",
        headers(&[("Host", "Test.Example.com:8080")]),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(echoed["host"], "named.internal");
}

#[tokio::test]
async fn compression_gzip_controls_accept_encoding() {
    let upstream = echo_upstream();
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[
            (
                "/gz-off",
                json!({"upstreams": [upstream_url.as_str()], "compression": {"gzip": false}}),
            ),
            (
                "/gz-on",
                json!({"upstreams": [upstream_url.as_str()], "compression": {"gzip": true}}),
            ),
        ],
    );

    let response = call_proxy(
        &table,
        "GET",
        "/gz-off/x",
        headers(&[("Accept-Encoding", "gzip")]),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(echoed["headers"].get("accept-encoding"), None);

    let response = call_proxy(
        &table,
        "GET",
        "/gz-on/x",
        headers(&[("Accept-Encoding", "gzip")]),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(
        echoed["headers"]["accept-encoding"],
        json!(["gzip"])
    );

    let response = call_proxy(
        &table,
        "GET",
        "/gz-on/no-header",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(echoed["headers"].get("accept-encoding"), None);
}

#[tokio::test]
async fn empty_host_falls_back_to_upstream_authority() {
    let upstream = echo_upstream();
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({"upstreams": [upstream_url.as_str()], "host": ""}),
        )],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        headers(&[("Host", "Test.Example.com:8080")]),
        Body::empty(),
        None,
    )
    .await;
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(
        echoed["host"],
        upstream_url.authority().to_string().as_str()
    );
}

#[tokio::test]
async fn proxy_failure_logs_do_not_emit_control_characters_from_path() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let closed_url = format!("http://{addr}");
    let table = build_table(
        "testsite",
        &[("/def", json!({"upstreams": [closed_url.as_str()]}))],
    );
    let buffer = Arc::new(Mutex::new(Vec::new()));
    #[derive(Clone)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let writer = SharedWriter(buffer.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let response = call_proxy(
        &table,
        "POST",
        "/def/secret%0a2026-01-01%20forged%20log%1b%5b31m",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    drop(guard);
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let logs = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
    assert!(!logs.contains("\n2026-01-01"), "log injected newline: {logs}");
    assert!(!logs.contains('\u{1b}'), "log injected escape: {logs}");
}

#[tokio::test]
async fn body_limit_known_exact_and_chunked() {
    let hits = Arc::new(AtomicUsize::new(0));
    let last_body = Arc::new(AtomicUsize::new(0));
    let hits_handler = hits.clone();
    let last_handler = last_body.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let hits = hits_handler.clone();
        let last = last_handler.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let mut body = req.into_body();
            let mut total = 0usize;
            loop {
                match body.frame().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            total += data.len();
                            last.store(total, Ordering::SeqCst);
                        }
                    }
                    Some(Err(_)) | None => break,
                }
            }
            last.store(total, Ordering::SeqCst);
            format!("len={total}")
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({"upstreams": [upstream_url.as_str()], "maxBodyBytes": 10}),
        )],
    );

    let mut too_big_headers = headers(&[("Content-Length", "11")]);
    too_big_headers.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
    let response = call_proxy(
        &table,
        "POST",
        "/api/x",
        too_big_headers,
        Body::from("0123456789A"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = parse_json(&body_bytes(response).await);
    assert_eq!(body, json!({"ok": false, "error": "请求内容过大"}));
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let response = call_proxy(
        &table,
        "POST",
        "/api/x",
        headers(&[("Content-Length", "10")]),
        Body::from("0123456789"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await.as_ref(), b"len=10");

    let chunked = Body::from_stream(stream::iter(vec![Ok::<Bytes, std::io::Error>(
        Bytes::from_static(b"0123456789A"),
    )]));
    let response = call_proxy(&table, "POST", "/api/chunked", HeaderMap::new(), chunked, None).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let body = parse_json(&body_bytes(response).await);
    assert_eq!(body["error"], "请求内容过大");
    assert!(
        last_body.load(Ordering::SeqCst) <= 10,
        "upstream received {} bytes",
        last_body.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn error_response_default_custom_and_log_safety() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let closed_url = format!("http://{addr}");
    let table = build_table(
        "testsite",
        &[
            ("/def", json!({"upstreams": [closed_url.as_str()]})),
            (
                "/custom",
                json!({
                    "upstreams": [closed_url.as_str()],
                    "errorResponse": {
                        "status": 503,
                        "body": "down",
                        "headers": {"X-Err": "1", "Content-Type": "application/json"}
                    }
                }),
            ),
        ],
    );

    let response = call_proxy(
        &table,
        "GET",
        "/def/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert_eq!(body_bytes(response).await.as_ref(), b"Bad Gateway");

    let response = call_proxy(
        &table,
        "GET",
        "/custom/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers().get("x-err").unwrap(), "1");
    assert_eq!(response.headers().get(header::CONTENT_TYPE).unwrap(), "application/json");
    assert_eq!(body_bytes(response).await.as_ref(), b"down");

    let buffer = Arc::new(Mutex::new(Vec::new()));
    #[derive(Clone)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let writer = SharedWriter(buffer.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let response = call_proxy(
        &table,
        "POST",
        "/def/secret?token=querysecret",
        headers(&[
            ("Authorization", "Bearer topsecret"),
            ("Cookie", "cookie=secretcookie"),
        ]),
        Body::from("bodysecret"),
        None,
    )
    .await;
    drop(guard);
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let logs = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
    assert!(logs.contains("/def/secret"), "logs missing path: {logs}");
    for secret in ["topsecret", "querysecret", "bodysecret", "secretcookie"] {
        assert!(!logs.contains(secret), "log leaked {secret}: {logs}");
    }
}

#[tokio::test]
async fn response_header_timeout_returns_error_response() {
    let upstream = Router::new().fallback(any(|| async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        "late"
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[
            (
                "/timeout",
                json!({
                    "upstreams": [upstream_url.as_str()],
                    "timeouts": {"connectMs": 500, "responseMs": 60, "idleMs": 500}
                }),
            ),
            (
                "/timeout-custom",
                json!({
                    "upstreams": [upstream_url.as_str()],
                    "timeouts": {"connectMs": 500, "responseMs": 60, "idleMs": 500},
                    "errorResponse": {"status": 504, "body": "timed-out"}
                }),
            ),
        ],
    );
    let start = Instant::now();
    let response = call_proxy(
        &table,
        "GET",
        "/timeout/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert!(start.elapsed() < Duration::from_millis(300));
    assert_eq!(body_bytes(response).await.as_ref(), b"Bad Gateway");

    let start = Instant::now();
    let response = call_proxy(
        &table,
        "GET",
        "/timeout-custom/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    assert!(start.elapsed() < Duration::from_millis(300));
    assert_eq!(body_bytes(response).await.as_ref(), b"timed-out");
}

#[tokio::test]
async fn idle_timeout_terminates_stream_body() {
    let upstream = Router::new().fallback(any(|| async {
        let body_stream = stream::unfold(0u8, |state| async move {
            match state {
                0 => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    Some((
                        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"first")),
                        1,
                    ))
                }
                1 => {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    Some((
                        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"final")),
                        2,
                    ))
                }
                _ => None,
            }
        });
        Response::new(Body::from_stream(body_stream))
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [upstream_url.as_str()],
                "timeouts": {"connectMs": 500, "responseMs": 1000, "idleMs": 60}
            }),
        )],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let first = tokio::time::timeout(Duration::from_millis(300), body.frame())
        .await
        .expect("first frame timeout")
        .expect("first frame exists")
        .expect("first frame ok");
    let data = first.into_data().expect("data frame");
    assert_eq!(data.as_ref(), b"first");

    let start = Instant::now();
    let mut all = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_millis(300), body.frame()).await {
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    all.extend_from_slice(&data);
                }
            }
            Ok(Some(Err(_))) | Ok(None) => break,
            Err(_) => panic!("idle timeout did not terminate body in time"),
        }
    }
    assert!(start.elapsed() < Duration::from_millis(300));
    assert!(!String::from_utf8_lossy(&all).contains("final"));
}

#[tokio::test]
async fn streams_large_response_without_16mib_limit() {
    let upstream = Router::new().fallback(any(|| async {
        let chunks: Vec<Result<Bytes, std::io::Error>> = (0..17)
            .map(|_| Ok::<Bytes, std::io::Error>(Bytes::from(vec![b'x'; 1 << 20])))
            .collect();
        Response::new(Body::from_stream(stream::iter(chunks)))
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[("/api", json!({"upstreams": [upstream_url.as_str()]}))],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/big",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_bytes(response).await;
    assert_eq!(body.len(), 17 * (1 << 20));
}
