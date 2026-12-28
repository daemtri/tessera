mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::any;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use support::{
    body_bytes, build_table, call_proxy, echo_upstream, headers, spawn_http_upstream,
    spawn_proxy_server,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn basic_value(username: &str, password: &str) -> String {
    format!("Basic {}", STANDARD.encode(format!("{username}:{password}")))
}

fn auth_headers(username: &str, password: &str) -> HeaderMap {
    let mut map = headers(&[("Host", "test.local")]);
    map.insert(
        header::AUTHORIZATION,
        basic_value(username, password).parse().unwrap(),
    );
    map
}

fn parse_json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).expect("json body")
}

#[tokio::test]
async fn accepts_each_configured_user_and_strips_authorization() {
    let upstream = echo_upstream();
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let url = upstream_url.as_str().trim_end_matches('/');
    let table = build_table(
        "site",
        &[
            (
                "/admin",
                json!({
                    "upstreams": [url],
                    "basicAuth": {
                        "realm": "Admin Area",
                        "users": {"alice": "secret", "bob": "pa:ss"}
                    }
                }),
            ),
            (
                "/backend-auth",
                json!({
                    "upstreams": [url],
                    "basicAuth": {
                        "realm": "Admin Area",
                        "users": {"alice": "secret"}
                    },
                    "headers": {
                        "request": {"set": {"Authorization": "Bearer upstream"}}
                    }
                }),
            ),
        ],
    );

    for (user, password) in [("alice", "secret"), ("bob", "pa:ss")] {
        let response = call_proxy(
            &table,
            "GET",
            "/admin/x",
            auth_headers(user, password),
            Body::empty(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let echoed = parse_json(&body_bytes(response).await);
        assert_eq!(echoed["path"], "/admin/x");
        assert_eq!(
            echoed["headers"].get("authorization"),
            None,
            "credentials leaked upstream"
        );
    }

    let response = call_proxy(
        &table,
        "GET",
        "/backend-auth/x",
        auth_headers("alice", "secret"),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let echoed = parse_json(&body_bytes(response).await);
    assert_eq!(
        echoed["headers"]["authorization"],
        json!(["Bearer upstream"])
    );
}

#[tokio::test]
async fn rejects_missing_malformed_and_wrong_credentials() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_handler = hits.clone();
    let upstream = Router::new().fallback(any(move || {
        let hits = hits_handler.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            "upstream"
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let url = upstream_url.as_str().trim_end_matches('/');
    let table = build_table(
        "site",
        &[(
            "/admin",
            json!({
                "upstreams": [url],
                "basicAuth": {
                    "realm": "Admin Area",
                    "users": {"alice": "secret"}
                }
            }),
        )],
    );

    let mut cases: Vec<(&str, HeaderMap)> = Vec::new();
    cases.push(("missing", headers(&[("Host", "test.local")])));
    cases.push((
        "wrong password",
        auth_headers("alice", "wrong"),
    ));
    cases.push((
        "unknown user",
        auth_headers("nobody", "secret"),
    ));
    let mut scheme = headers(&[("Host", "test.local")]);
    scheme.insert(header::AUTHORIZATION, "Bearer token".parse().unwrap());
    cases.push(("non-basic scheme", scheme));
    let mut bad_b64 = headers(&[("Host", "test.local")]);
    bad_b64.insert(header::AUTHORIZATION, "Basic !!!".parse().unwrap());
    cases.push(("invalid base64", bad_b64));
    let invalid_utf8 = STANDARD.encode([0xff, b':', b'x']);
    let mut bad_utf8 = headers(&[("Host", "test.local")]);
    bad_utf8.insert(
        header::AUTHORIZATION,
        format!("Basic {invalid_utf8}").parse().unwrap(),
    );
    cases.push(("invalid utf8", bad_utf8));
    for raw in ["nocolon", ":secret", "alice:"] {
        let mut map = headers(&[("Host", "test.local")]);
        map.insert(
            header::AUTHORIZATION,
            format!("Basic {}", STANDARD.encode(raw)).parse().unwrap(),
        );
        cases.push((raw, map));
    }
    let mut extra = headers(&[("Host", "test.local")]);
    extra.insert(
        header::AUTHORIZATION,
        format!("Basic {} extra", STANDARD.encode("alice:secret"))
            .parse()
            .unwrap(),
    );
    cases.push(("extra token", extra));

    for (name, request_headers) in cases {
        let response = call_proxy(
            &table,
            "GET",
            "/admin/x",
            request_headers,
            Body::empty(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{name}");
        assert_eq!(
            response.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Basic realm=\"Admin Area\"",
            "{name}"
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store",
            "{name}"
        );
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/plain"),
            "{name}"
        );
        assert_eq!(body_bytes(response).await.as_ref(), b"Unauthorized", "{name}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn auth_precedes_body_limit_and_upgrade_checks() {
    let hits = Arc::new(AtomicUsize::new(0));
    let seen_auth = Arc::new(Mutex::new(None));
    let hits_handler = hits.clone();
    let seen_handler = seen_auth.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let hits = hits_handler.clone();
        let seen = seen_handler.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            *seen.lock().unwrap() = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string);
            "upstream"
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let url = upstream_url.as_str().trim_end_matches('/');
    let table = build_table(
        "site",
        &[
            (
                "/api",
                json!({
                    "upstreams": [url],
                    "maxBodyBytes": 10,
                    "basicAuth": {"realm": "Admin Area", "users": {"alice": "secret"}}
                }),
            ),
            (
                "/ws",
                json!({
                    "upstreams": [url],
                    "websocket": false,
                    "basicAuth": {"realm": "Admin Area", "users": {"alice": "secret"}}
                }),
            ),
            ("/open", json!({"upstreams": [url]})),
        ],
    );

    let mut oversized = headers(&[("Host", "test.local"), ("Content-Length", "100")]);
    oversized.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
    let response = call_proxy(
        &table,
        "POST",
        "/api/x",
        oversized.clone(),
        Body::from(vec![b'a'; 100]),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    oversized.insert(
        header::AUTHORIZATION,
        basic_value("alice", "secret").parse().unwrap(),
    );
    let response = call_proxy(
        &table,
        "POST",
        "/api/x",
        oversized,
        Body::from(vec![b'a'; 100]),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let upgrade_headers = headers(&[
        ("Host", "test.local"),
        ("Connection", "Upgrade"),
        ("Upgrade", "websocket"),
    ]);
    let response = call_proxy(
        &table,
        "GET",
        "/ws/x",
        upgrade_headers.clone(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let mut authenticated_upgrade = upgrade_headers;
    authenticated_upgrade.insert(
        header::AUTHORIZATION,
        basic_value("alice", "secret").parse().unwrap(),
    );
    let response = call_proxy(
        &table,
        "GET",
        "/ws/x",
        authenticated_upgrade,
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UPGRADE_REQUIRED);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    let response = call_proxy(
        &table,
        "GET",
        "/open/x",
        auth_headers("alice", "secret"),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        seen_auth.lock().unwrap().clone(),
        Some(basic_value("alice", "secret"))
    );
}

#[tokio::test]
async fn authenticated_upgrade_tunnels_and_unauth_upgrade_is_401() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let requests_handler = requests.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let requests = requests_handler.clone();
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    let Ok(n) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buffer.extend_from_slice(&chunk[..n]);
                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                requests
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buffer).into_owned());
                if stream
                    .write_all(
                        b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                    )
                    .await
                    .is_err()
                {
                    return;
                }
                let mut data = [0u8; 4];
                if stream.read_exact(&mut data).await.is_ok() {
                    let _ = stream.write_all(&data).await;
                }
            });
        }
    });
    let table = build_table(
        "site",
        &[(
            "/ws",
            json!({
                "upstreams": [format!("http://{addr}")],
                "basicAuth": {"realm": "Admin Area", "users": {"alice": "secret"}}
            }),
        )],
    );
    let (proxy, _proxy_task) = spawn_proxy_server(table).await;
    let proxy_addr = format!("{}:{}", proxy.host_str().unwrap(), proxy.port().unwrap());

    let mut stream = TcpStream::connect(&proxy_addr).await.unwrap();
    stream
        .write_all(
            format!(
                "GET /ws/echo HTTP/1.1\r\nHost: test.local\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nAuthorization: {}\r\n\r\n",
                basic_value("alice", "secret")
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response_headers = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk))
            .await
            .expect("upgrade response timeout")
            .unwrap();
        assert!(n > 0);
        response_headers.extend_from_slice(&chunk[..n]);
        if response_headers.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    let header_text = String::from_utf8_lossy(&response_headers).to_ascii_lowercase();
    assert!(header_text.starts_with("http/1.1 101"), "{header_text}");
    stream.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut echo))
        .await
        .expect("echo timeout")
        .unwrap();
    assert_eq!(&echo, b"ping");
    let captured = requests.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    let captured_handshake = captured[0].to_ascii_lowercase();
    assert!(
        !captured_handshake.contains("authorization:"),
        "proxy credentials leaked upstream: {captured_handshake}"
    );

    let mut unauth = TcpStream::connect(&proxy_addr).await.unwrap();
    unauth
        .write_all(
            b"GET /ws/echo HTTP/1.1\r\nHost: test.local\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = unauth.read(&mut chunk).await.unwrap();
            if n == 0 {
                break;
            }
            response.extend_from_slice(&chunk[..n]);
            if response.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
    })
    .await
    .expect("401 response timeout");
    let response_text = String::from_utf8_lossy(&response).to_ascii_lowercase();
    assert!(response_text.starts_with("http/1.1 401"), "{response_text}");
    assert!(response_text.contains("www-authenticate: basic realm=\"admin area\""));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn auth_failure_logs_do_not_leak_credentials() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let table = build_table(
        "site",
        &[(
            "/admin",
            json!({
                "upstreams": [format!("http://{addr}")],
                "basicAuth": {"realm": "Admin Area", "users": {"alice": "secret"}}
            }),
        )],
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
        "GET",
        "/admin/x",
        auth_headers("alice", "SECRET_BASIC_PW"),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let response = call_proxy(
        &table,
        "GET",
        "/admin/fail",
        auth_headers("alice", "secret"),
        Body::empty(),
        None,
    )
    .await;
    drop(guard);
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let logs = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
    assert!(logs.contains("/admin/fail"), "{logs}");
    let encoded_secret = STANDARD.encode("alice:secret");
    let encoded_wrong = STANDARD.encode("alice:SECRET_BASIC_PW");
    for secret in [
        "SECRET_BASIC_PW",
        encoded_wrong.as_str(),
        "alice:secret",
        encoded_secret.as_str(),
        "authorization",
    ] {
        assert!(!logs.contains(secret), "log leaked {secret}: {logs}");
    }
}
