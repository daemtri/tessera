mod support;

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::http::StatusCode;
use serde_json::json;
use support::tls::spawn_ca_tls_upgrade_echo_upstream;
use support::{body_bytes, build_table, call_proxy, headers, spawn_proxy_server};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

fn proxy_addr(url: &url::Url) -> String {
    format!("{}:{}", url.host_str().unwrap(), url.port().unwrap())
}

async fn raw_upgrade_request(
    proxy: &url::Url,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> (TcpStream, Vec<u8>) {
    let mut stream = TcpStream::connect(proxy_addr(proxy)).await.unwrap();
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: Test.Example.com:8080\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
    );
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 1024];
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "connection ended before upgrade response headers");
            buffer.extend_from_slice(&chunk[..n]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
    })
    .await
    .expect("upgrade response timeout");
    (stream, buffer)
}

async fn spawn_echo_upstream() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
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
    addr
}

async fn spawn_capturing_upstream(
    capture: oneshot::Sender<Vec<u8>>,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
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
        let _ = capture.send(buffer);
        let _ = stream
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nX-Upstream: yes\r\n\r\n",
            )
            .await;
        let mut sink = [0u8; 64];
        let _ = stream.read(&mut sink).await;
    });
    addr
}

#[tokio::test]
async fn websocket_disabled_returns_426() {
    let table = build_table(
        "site",
        &[(
            "/ws",
            json!({"upstreams": ["http://127.0.0.1:9"], "websocket": false}),
        )],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/ws/x",
        headers(&[
            ("Host", "test.local"),
            ("Connection", "Upgrade"),
            ("Upgrade", "websocket"),
        ]),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UPGRADE_REQUIRED);
    let body = String::from_utf8_lossy(&body_bytes(response).await).into_owned();
    assert!(body.contains("Upgrade Not Supported"), "{body}");
}

#[tokio::test]
async fn upgrade_tunnels_bytes_bidirectionally() {
    let upstream = spawn_echo_upstream().await;
    let table = build_table(
        "site",
        &[(
            "/ws",
            json!({"upstreams": [format!("http://{upstream}")]}),
        )],
    );
    let (proxy, _proxy_task) = spawn_proxy_server(table).await;
    let (mut stream, headers_bytes) = raw_upgrade_request(
        &proxy,
        "/ws/echo",
        &[("X-Forwarded-For", "203.0.113.9")],
    )
    .await;
    let header_text = String::from_utf8_lossy(&headers_bytes).to_ascii_lowercase();
    assert!(header_text.starts_with("http/1.1 101"), "{header_text}");
    assert!(header_text.contains("upgrade: websocket"), "{header_text}");
    assert!(header_text.contains("connection: upgrade"), "{header_text}");

    stream.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut echo))
        .await
        .expect("echo timeout")
        .expect("echo read");
    assert_eq!(&echo, b"ping");
}

#[tokio::test]
async fn upgrade_preserves_headers_and_forwards_host_rewrites() {
    let (capture_tx, capture_rx) = oneshot::channel();
    let upstream = spawn_capturing_upstream(capture_tx).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [format!("http://{upstream}/base")],
                "host": "backend.internal",
                "rewrite": {
                    "stripPrefix": "/api",
                    "addPrefix": "/pre",
                    "query": {"remove": ["debug"], "set": {"keep": "new"}}
                },
                "headers": {
                    "request": {
                        "remove": ["X-Remove"],
                        "set": {"X-Custom": "yes"},
                        "add": {"X-Added": "one"}
                    },
                    "response": {
                        "set": {"X-Resp": "ok"},
                        "remove": ["X-Upstream"]
                    }
                }
            }),
        )],
    );
    let (proxy, _proxy_task) = spawn_proxy_server(table).await;
    let (stream, response_headers) = raw_upgrade_request(
        &proxy,
        "/api/x?debug=1&keep=old",
        &[
            ("Connection", "Upgrade, X-Hop"),
            ("X-Hop", "secret"),
            ("Proxy-Custom", "leak"),
            ("X-Remove", "gone"),
            ("X-Forwarded-For", "203.0.113.9"),
        ],
    )
    .await;
    let response_text = String::from_utf8_lossy(&response_headers).to_ascii_lowercase();
    assert!(response_text.starts_with("http/1.1 101"), "{response_text}");
    assert!(response_text.contains("x-resp: ok"), "{response_text}");
    assert!(!response_text.contains("x-upstream"), "{response_text}");
    drop(stream);

    let captured = tokio::time::timeout(Duration::from_secs(2), capture_rx)
        .await
        .expect("capture timeout")
        .expect("capture");
    let text = String::from_utf8_lossy(&captured);
    let lower = text.to_ascii_lowercase();
    assert!(
        lower.starts_with("get /base/pre/x?keep=new http/1.1\r\n"),
        "request line: {text}"
    );
    assert!(lower.contains("host: backend.internal\r\n"), "{text}");
    assert!(lower.contains("x-custom: yes\r\n"), "{text}");
    assert!(lower.contains("x-added: one\r\n"), "{text}");
    assert!(lower.contains("x-forwarded-for: 203.0.113.9\r\n"), "{text}");
    assert!(lower.contains("x-forwarded-host: test.example.com:8080\r\n"), "{text}");
    assert!(lower.contains("upgrade: websocket\r\n"), "{text}");
    for absent in ["x-remove", "x-hop", "proxy-custom"] {
        assert!(!lower.contains(absent), "{absent} leaked: {text}");
    }
}

#[tokio::test]
async fn upgrade_mtls_tunnel() {
    let (upstream, fixtures) = spawn_ca_tls_upgrade_echo_upstream(true).await;
    let table = build_table(
        "site",
        &[(
            "/ws",
            json!({
                "upstreams": [upstream.as_str()],
                "tls": {
                    "caPem": fixtures.ca_pem,
                    "serverName": "localhost",
                    "clientCertPem": fixtures.client_cert_pem,
                    "clientKeyPem": fixtures.client_key_pem
                }
            }),
        )],
    );
    let (proxy, _proxy_task) = spawn_proxy_server(table).await;
    let (mut stream, response_headers) =
        raw_upgrade_request(&proxy, "/ws/echo", &[]).await;
    let header_text = String::from_utf8_lossy(&response_headers).to_ascii_lowercase();
    assert!(header_text.starts_with("http/1.1 101"), "{header_text}");
    stream.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut echo))
        .await
        .expect("echo timeout")
        .expect("echo read");
    assert_eq!(&echo, b"ping");
}
