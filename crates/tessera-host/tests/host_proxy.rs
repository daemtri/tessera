use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::any;
use bytes::Bytes;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures_util::stream;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::io::Write;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};
use tower::ServiceExt;

fn host_config(root: &Path, sites: PathBuf) -> tessera_host::HostConfig {
    tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        base_url: None,
        sites_root: sites,
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
        capabilities: Default::default(),
        acme_challenges: None,
        https_listen: None,
        tls_alpn_challenges: None,
    }
}

fn write_site_with_toml(dir: &Path, toml: &str, source: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("site.toml"), toml).unwrap();
    std::fs::write(dir.join("index.js"), source).unwrap();
}

fn write_site(dir: &Path, id: &str, source: &str) {
    let toml = format!(
        "base_url=\"https://{id}.example.com\"\n[[domains]]\nhost=\"{id}.example.com\"\n"
    );
    write_site_with_toml(dir, &toml, source);
}

fn request(
    host: &str,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(body).unwrap()
}

async fn send(
    app: &Router,
    host: &str,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, HeaderMap, Bytes) {
    let response = app
        .clone()
        .oneshot(request(host, method, uri, headers, body))
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 64 << 20)
        .await
        .unwrap();
    (status, headers, body)
}

async fn get_text(app: &Router, host: &str, uri: &str) -> (StatusCode, String) {
    let (status, _headers, body) = send(app, host, "GET", uri, &[], Body::empty()).await;
    (status, String::from_utf8_lossy(&body).into_owned())
}

async fn spawn_upstream(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://{addr}")
}

async fn wait_for_body(app: &Router, host: &str, uri: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = get_text(app, host, uri).await;
        if status == StatusCode::OK && body == expected {
            return;
        }
        if Instant::now() >= deadline {
            panic!("wait_for_body timed out; last={status} {body:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_status(app: &Router, host: &str, uri: &str, expected: StatusCode) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (status, _body) = get_text(app, host, uri).await;
        if status == expected {
            return;
        }
        if Instant::now() >= deadline {
            panic!("wait_for_status timed out; last={status}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut predicate: F) {
    let start = Instant::now();
    while !predicate() {
        if start.elapsed() >= timeout {
            panic!("condition not met within {timeout:?}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn proxy_precedes_js_static_not_found_and_host_healthz() {
    let upstream_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let paths_handler = upstream_paths.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let paths = paths_handler.clone();
        async move {
            let path = req.uri().path().to_string();
            paths.lock().unwrap().push(path.clone());
            format!("upstream:{path}")
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("app");
    let source = format!(
        r#"
var hits = 0;
var nf = 0;
app.static("/", "public");
app.get("/api/x", function () {{ hits++; return {{ hits: hits }}; }});
app.notFound(function () {{ nf++; return {{ nf: nf }}; }});
app.get("/counters", function () {{ return {{ hits: hits, nf: nf }}; }});
app.proxy("/api", {{ upstreams: ["{upstream_url}"] }});
"#
    );
    write_site(&dir, "app", &source);
    std::fs::create_dir_all(dir.join("public/api")).unwrap();
    std::fs::write(dir.join("public/api/static.txt"), "static-file").unwrap();

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    for path in ["/api/x", "/api/static.txt", "/api/missing"] {
        let (status, body) = get_text(&app, "app.example.com", path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, format!("upstream:{path}"));
    }
    let (status, body) = get_text(&app, "app.example.com", "/counters").await;
    assert_eq!(status, StatusCode::OK);
    let counters: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(counters, json!({"hits": 0, "nf": 0}));

    let (status, _headers, body) =
        send(&app, "app.example.com", "GET", "/api/healthz", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let health: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["service"], "tessera");
    assert!(
        !upstream_paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/api/healthz"),
        "healthz should not reach upstream: {:?}",
        upstream_paths.lock().unwrap()
    );
    host.shutdown();
}

#[tokio::test]
async fn proxy_bypasses_js_timeout_and_blocking() {
    let upstream = Router::new().fallback(any(|req: Request| async move {
        if req.uri().path() == "/api/slow" {
            tokio::time::sleep(Duration::from_millis(120)).await;
            "slow-ok"
        } else {
            "fast-ok"
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("slow");
    let source = format!(
        r#"app.proxy("/api", {{ upstreams: ["{upstream_url}"] }});"#
    );
    let toml = "base_url=\"https://slow.example.com\"\nruntime_timeout=\"50ms\"\n[[domains]]\nhost=\"slow.example.com\"\n";
    write_site_with_toml(&dir, toml, &source);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    let start = Instant::now();
    let (status, body) = get_text(&app, "slow.example.com", "/api/slow").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "slow-ok");
    assert!(start.elapsed() >= Duration::from_millis(100));
    host.shutdown();

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("blocked");
    let source = format!(
        r#"
app.get("/block", function () {{ while (true) {{}} }});
app.proxy("/api", {{ upstreams: ["{upstream_url}"] }});
"#
    );
    let toml = "base_url=\"https://blocked.example.com\"\nruntime_timeout=\"250ms\"\n[[domains]]\nhost=\"blocked.example.com\"\n";
    write_site_with_toml(&dir, toml, &source);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    let blocked_app = app.clone();
    let blocked_task = tokio::spawn(async move {
        let (status, _body) = get_text(&blocked_app, "blocked.example.com", "/block").await;
        status
    });
    tokio::time::sleep(Duration::from_millis(30)).await;
    let start = Instant::now();
    let (status, body) = get_text(&app, "blocked.example.com", "/api/fast").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "fast-ok");
    assert!(start.elapsed() < Duration::from_millis(100));
    let blocked_status = tokio::time::timeout(Duration::from_secs(2), blocked_task)
        .await
        .expect("blocked request timeout")
        .unwrap();
    assert_eq!(blocked_status, StatusCode::GATEWAY_TIMEOUT);
    host.shutdown();
}

#[tokio::test]
async fn proxy_bypasses_js_body_and_response_limits() {
    let upstream = Router::new().fallback(any(|req: Request| async move {
        if req.uri().path() == "/api/echo" {
            let bytes = axum::body::to_bytes(req.into_body(), 64 << 20)
                .await
                .unwrap();
            Response::new(Body::from(format!("len={}", bytes.len())))
        } else {
            Response::new(Body::from(vec![b'x'; 17 * 1024 * 1024]))
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("limits");
    let source = format!(
        r#"app.proxy("/api", {{ upstreams: ["{upstream_url}"], maxBodyBytes: 2 * 1024 * 1024 }});"#
    );
    write_site(&dir, "limits", &source);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let body = vec![b'a'; 1_572_864];
    let (status, _headers, response) = send(
        &app,
        "limits.example.com",
        "POST",
        "/api/echo",
        &[("Content-Length", "1572864")],
        Body::from(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response.as_ref(), b"len=1572864");

    let (status, _headers, response) =
        send(&app, "limits.example.com", "GET", "/api/big", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response.len(), 17 * 1024 * 1024);
    host.shutdown();
}

#[tokio::test]
async fn proxy_chunked_overflow_returns_413_over_real_http() {
    let received = Arc::new(AtomicUsize::new(0));
    let received_handler = received.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let received = received_handler.clone();
        async move {
            let mut body = req.into_body();
            let mut total = 0usize;
            loop {
                match body.frame().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            total += data.len();
                            received.store(total, Ordering::SeqCst);
                        }
                    }
                    Some(Err(_)) | None => break,
                }
            }
            received.store(total, Ordering::SeqCst);
            format!("len={total}")
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("limits");
    let source = format!(
        r#"app.proxy("/api", {{ upstreams: ["{upstream_url}"], maxBodyBytes: 10 }});"#
    );
    write_site(&dir, "limits", &source);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut config = host_config(root.path(), sites);
    config.listen = addr;
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let serve_task = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    let start = Instant::now();
    loop {
        if TcpStream::connect(addr).await.is_ok() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(2), "server did not bind");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            b"POST /api/chunked HTTP/1.1\r\nHost: limits.example.com\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nb\r\n0123456789A\r\n0\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
        .await
        .expect("413 response timeout")
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 413"), "{text}");
    assert!(text.contains("\"error\":\"请求内容过大\""), "{text}");
    assert!(
        received.load(Ordering::SeqCst) <= 10,
        "upstream received {} bytes",
        received.load(Ordering::SeqCst)
    );
    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(3), serve_task)
        .await
        .expect("serve shutdown timeout")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn proxy_reload_replaces_rules_stops_old_health_and_drains_stream() {
    let a_probes = Arc::new(AtomicUsize::new(0));
    let b_probes = Arc::new(AtomicUsize::new(0));
    let release_a = Arc::new(Notify::new());
    let release_handler = release_a.clone();
    let a_probes_handler = a_probes.clone();
    let upstream_a = Router::new().fallback(any(move |req: Request| {
        let release = release_handler.clone();
        let probes = a_probes_handler.clone();
        async move {
            match req.uri().path() {
                "/health" => {
                    probes.fetch_add(1, Ordering::SeqCst);
                    Response::new(Body::from("ok"))
                }
                "/api/stream" => {
                    let body = stream::unfold(0u8, move |state| {
                        let release = release.clone();
                        async move {
                            match state {
                                0 => Some((
                                    Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk-1")),
                                    1,
                                )),
                                1 => {
                                    release.notified().await;
                                    Some((
                                        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk-2")),
                                        2,
                                    ))
                                }
                                _ => None,
                            }
                        }
                    });
                    Response::new(Body::from_stream(body))
                }
                _ => Response::new(Body::from("A")),
            }
        }
    }));
    let upstream_b = {
        let probes = b_probes.clone();
        Router::new().fallback(any(move |req: Request| {
            let probes = probes.clone();
            async move {
                if req.uri().path() == "/health" {
                    probes.fetch_add(1, Ordering::SeqCst);
                    "ok"
                } else {
                    "B"
                }
            }
        }))
    };
    let a_url = spawn_upstream(upstream_a).await;
    let b_url = spawn_upstream(upstream_b).await;

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("reload");
    let source_for = |url: &str| {
        format!(
            r#"app.proxy("/api", {{ upstreams: ["{url}"], healthCheck: {{ enabled: true, path: "/health", intervalMs: 100, timeoutMs: 300, unhealthyAfter: 1, healthyAfter: 1 }} }});"#
        )
    };
    write_site(&dir, "reload", &source_for(&a_url));
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    wait_for_body(&app, "reload.example.com", "/api/x", "A").await;
    wait_until(Duration::from_secs(2), || {
        a_probes.load(Ordering::SeqCst) > 0
    })
    .await;

    let response = app
        .clone()
        .oneshot(request(
            "reload.example.com",
            "GET",
            "/api/stream",
            &[],
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut old_body = response.into_body();
    let mut old_rest = Vec::new();
    let first = tokio::time::timeout(Duration::from_secs(2), old_body.frame())
        .await
        .expect("first frame timeout")
        .expect("first frame")
        .expect("first frame ok");
    let first_data = first.into_data().expect("data frame");
    assert_eq!(first_data.as_ref(), b"chunk-1");

    std::fs::write(dir.join("index.js"), source_for(&b_url)).unwrap();
    wait_for_body(&app, "reload.example.com", "/api/x", "B").await;
    wait_until(Duration::from_secs(2), || {
        b_probes.load(Ordering::SeqCst) > 0
    })
    .await;
    let a_after_reload = a_probes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        a_probes.load(Ordering::SeqCst),
        a_after_reload,
        "old health checks should stop after reload"
    );

    release_a.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = old_body.frame().await {
            if let Ok(frame) = frame
                && let Ok(data) = frame.into_data()
            {
                old_rest.extend_from_slice(&data);
            }
        }
    })
    .await
    .expect("old streaming request should finish gracefully");
    assert_eq!(old_rest.as_slice(), b"chunk-2");

    std::fs::write(
        dir.join("index.js"),
        r#"app.proxy("/api", { upstreams: [function(){}] });"#,
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, body) = get_text(&app, "reload.example.com", "/api/x").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "B", "failed reload must keep old proxy");
    host.shutdown();
}

#[tokio::test]
async fn proxy_site_removal_stops_health_checks() {
    let probes = Arc::new(AtomicUsize::new(0));
    let probes_handler = probes.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let probes = probes_handler.clone();
        async move {
            if req.uri().path() == "/health" {
                probes.fetch_add(1, Ordering::SeqCst);
                "ok"
            } else {
                "up"
            }
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("removal");
    let source = format!(
        r#"app.proxy("/api", {{ upstreams: ["{upstream_url}"], healthCheck: {{ enabled: true, path: "/health", intervalMs: 100, timeoutMs: 300, unhealthyAfter: 1, healthyAfter: 1 }} }});"#
    );
    write_site(&dir, "removal", &source);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    wait_for_body(&app, "removal.example.com", "/api/x", "up").await;
    wait_until(Duration::from_secs(2), || {
        probes.load(Ordering::SeqCst) > 0
    })
    .await;

    std::fs::remove_file(dir.join("site.toml")).unwrap();
    wait_for_status(&app, "removal.example.com", "/api/x", StatusCode::NOT_FOUND).await;
    let stopped = probes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(probes.load(Ordering::SeqCst), stopped);
    host.shutdown();
}

#[tokio::test]
async fn proxy_gzip_coordination_and_sse_flushing() {
    let sse_release = Arc::new(Notify::new());
    let chunk_release = Arc::new(Notify::new());
    let seen_ae = Arc::new(Mutex::new(std::collections::BTreeMap::<String, String>::new()));
    let sse_handler = sse_release.clone();
    let chunk_handler = chunk_release.clone();
    let ae_handler = seen_ae.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let sse_release = sse_handler.clone();
        let chunk_release = chunk_handler.clone();
        let seen_ae = ae_handler.clone();
        async move {
            let path = req.uri().path().to_string();
            if path == "/sse/x" {
                let body = stream::unfold(0u8, move |state| {
                    let release = sse_release.clone();
                    async move {
                        match state {
                            0 => Some((
                                Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                    b"data: one\n\n",
                                )),
                                1,
                            )),
                            1 => {
                                release.notified().await;
                                Some((
                                    Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                        b"data: two\n\n",
                                    )),
                                    2,
                                ))
                            }
                            _ => None,
                        }
                    }
                });
                return Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(body))
                    .unwrap();
            }
            if path == "/gzstream/x" {
                let body = stream::unfold(0u8, move |state| {
                    let release = chunk_release.clone();
                    async move {
                        match state {
                            0 => Some((
                                Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk-1")),
                                1,
                            )),
                            1 => {
                                release.notified().await;
                                Some((
                                    Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk-2")),
                                    2,
                                ))
                            }
                            _ => None,
                        }
                    }
                });
                return Response::builder()
                    .header("content-type", "text/plain")
                    .body(Body::from_stream(body))
                    .unwrap();
            }
            let ae = req
                .headers()
                .get(header::ACCEPT_ENCODING)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_string();
            seen_ae.lock().unwrap().insert(path.clone(), ae.clone());
            if ae.contains("gzip") {
                let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(b"hello-gz").unwrap();
                let compressed = encoder.finish().unwrap();
                Response::builder()
                    .header("content-type", "text/plain; charset=utf-8")
                    .header("content-encoding", "gzip")
                    .body(Body::from(compressed))
                    .unwrap()
            } else {
                Response::builder()
                    .header("content-type", "text/plain; charset=utf-8")
                    .body(Body::from(
                        "hello-plain-hello-plain-hello-plain-hello-plain",
                    ))
                    .unwrap()
            }
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("gzip");
    let source = format!(
        r#"
app.proxy("/gz-off", {{ upstreams: ["{upstream_url}"], compression: {{ gzip: false }} }});
app.proxy("/gz-on", {{ upstreams: ["{upstream_url}"], compression: {{ gzip: true }} }});
app.proxy("/sse", {{ upstreams: ["{upstream_url}"] }});
app.proxy("/gzstream", {{ upstreams: ["{upstream_url}"], streaming: {{ flushIntervalMs: 20 }} }});
"#
    );
    write_site(&dir, "gzip", &source);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let (status, headers, body) = send(
        &app,
        "gzip.example.com",
        "GET",
        "/gz-off/x",
        &[("Accept-Encoding", "gzip")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_ENCODING).unwrap(), "gzip");
    assert_eq!(seen_ae.lock().unwrap().get("/gz-off/x").map(String::as_str), Some(""));
    let mut decoder = GzDecoder::new(body.as_ref());
    let mut decoded = String::new();
    decoder.read_to_string(&mut decoded).unwrap();
    assert_eq!(decoded, "hello-plain-hello-plain-hello-plain-hello-plain");

    let (status, headers, body) = send(
        &app,
        "gzip.example.com",
        "GET",
        "/gz-on/x",
        &[("Accept-Encoding", "gzip")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_ENCODING).unwrap(), "gzip");
    assert_eq!(
        seen_ae.lock().unwrap().get("/gz-on/x").map(String::as_str),
        Some("gzip")
    );
    let mut decoder = GzDecoder::new(body.as_ref());
    let mut decoded = String::new();
    decoder.read_to_string(&mut decoded).unwrap();
    assert_eq!(decoded, "hello-gz");

    let response = app
        .clone()
        .oneshot(request(
            "gzip.example.com",
            "GET",
            "/sse/x",
            &[],
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut sse_body = response.into_body();
    let first = tokio::time::timeout(Duration::from_secs(1), sse_body.frame())
        .await
        .expect("SSE first frame timeout")
        .expect("SSE first frame")
        .expect("SSE first frame ok")
        .into_data()
        .expect("SSE data frame");
    assert_eq!(first.as_ref(), b"data: one\n\n");
    sse_release.notify_one();
    let mut sse_rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = sse_body.frame().await {
            if let Ok(frame) = frame
                && let Ok(data) = frame.into_data()
            {
                sse_rest.extend_from_slice(&data);
            }
        }
    })
    .await
    .expect("SSE rest timeout");
    assert_eq!(sse_rest.as_slice(), b"data: two\n\n");

    let response = app
        .clone()
        .oneshot(request(
            "gzip.example.com",
            "GET",
            "/gzstream/x",
            &[("Accept-Encoding", "gzip")],
            Body::empty(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get(header::CONTENT_ENCODING).unwrap(), "gzip");
    let mut stream_body = response.into_body();
    let start = Instant::now();
    let first = tokio::time::timeout(Duration::from_secs(1), stream_body.frame())
        .await
        .expect("gzip first frame timeout")
        .expect("gzip first frame")
        .expect("gzip first frame ok")
        .into_data()
        .expect("gzip data frame");
    assert!(!first.is_empty());
    assert!(start.elapsed() < Duration::from_millis(900));
    chunk_release.notify_one();
    let mut compressed = Vec::new();
    compressed.extend_from_slice(&first);
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(frame) = stream_body.frame().await {
            if let Ok(frame) = frame
                && let Ok(data) = frame.into_data()
            {
                compressed.extend_from_slice(&data);
            }
        }
    })
    .await
    .expect("gzip rest timeout");
    let mut decoder = GzDecoder::new(compressed.as_slice());
    let mut decoded = String::new();
    decoder.read_to_string(&mut decoded).unwrap();
    assert_eq!(decoded, "chunk-1chunk-2");
    host.shutdown();
}

#[tokio::test]
async fn proxy_websocket_survives_reload_and_failed_reload_keeps_health() {
    let a_probes = Arc::new(AtomicUsize::new(0));
    let a_probes_handler = a_probes.clone();
    let raw_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a_addr = raw_listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = raw_listener.accept().await else {
                break;
            };
            let probes = a_probes_handler.clone();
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
                let request_line = String::from_utf8_lossy(&buffer)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                if path == "/health" {
                    probes.fetch_add(1, Ordering::SeqCst);
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        )
                        .await;
                    return;
                }
                if path == "/ws" {
                    if stream
                        .write_all(
                            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                        )
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let mut data = [0u8; 64];
                    loop {
                        match stream.read(&mut data).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                if stream.write_all(&data[..n]).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                }
            });
        }
    });
    let b_probes = Arc::new(AtomicUsize::new(0));
    let b_probes_handler = b_probes.clone();
    let upstream_b = Router::new().fallback(any(move |req: Request| {
        let probes = b_probes_handler.clone();
        async move {
            if req.uri().path() == "/health" {
                probes.fetch_add(1, Ordering::SeqCst);
                "ok"
            } else {
                "B"
            }
        }
    }));
    let b_url = spawn_upstream(upstream_b).await;
    let a_url = format!("http://{a_addr}");

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("reloadws");
    let source_for = |url: &str| {
        format!(
            r#"app.proxy("/api", {{ upstreams: ["{url}"], rewrite: {{ stripPrefix: "/api" }}, healthCheck: {{ enabled: true, path: "/health", intervalMs: 100, timeoutMs: 300, unhealthyAfter: 1, healthyAfter: 1 }} }});"#
        )
    };
    write_site(&dir, "reloadws", &source_for(&a_url));

    let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listen.local_addr().unwrap();
    drop(listen);
    let mut config = host_config(root.path(), sites);
    config.listen = addr;
    let host = tessera_host::build_host(config).unwrap();
    let app = host.router();
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let serve_task = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    let start = Instant::now();
    loop {
        if TcpStream::connect(addr).await.is_ok() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(2), "server did not bind");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_until(Duration::from_secs(2), || {
        a_probes.load(Ordering::SeqCst) > 0
    })
    .await;

    let mut ws_client = TcpStream::connect(addr).await.unwrap();
    ws_client
        .write_all(
            b"GET /api/ws HTTP/1.1\r\nHost: reloadws.example.com\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        )
        .await
        .unwrap();
    let mut upgrade_headers = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(2), ws_client.read(&mut chunk))
            .await
            .expect("upgrade response timeout")
            .unwrap();
        assert!(n > 0, "upgrade response ended early");
        upgrade_headers.extend_from_slice(&chunk[..n]);
        if upgrade_headers.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
    }
    assert!(
        String::from_utf8_lossy(&upgrade_headers)
            .to_ascii_lowercase()
            .starts_with("http/1.1 101")
    );

    std::fs::write(dir.join("index.js"), source_for(&b_url)).unwrap();
    wait_for_body(&app, "reloadws.example.com", "/api/x", "B").await;
    wait_until(Duration::from_secs(2), || {
        b_probes.load(Ordering::SeqCst) > 0
    })
    .await;
    let a_after_reload = a_probes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(a_probes.load(Ordering::SeqCst), a_after_reload);

    ws_client.write_all(b"ping").await.unwrap();
    let mut echo = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(2), ws_client.read_exact(&mut echo))
        .await
        .expect("old websocket tunnel closed after reload")
        .unwrap();
    assert_eq!(&echo, b"ping");

    std::fs::write(
        dir.join("index.js"),
        r#"app.proxy("/api", { upstreams: [function(){}] });"#,
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, body) = get_text(&app, "reloadws.example.com", "/api/x").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "B");
    let b_before = b_probes.load(Ordering::SeqCst);
    wait_until(Duration::from_secs(2), || {
        b_probes.load(Ordering::SeqCst) > b_before
    })
    .await;

    drop(ws_client);
    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(3), serve_task)
        .await
        .expect("serve shutdown timeout")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn proxy_basic_auth_reload_changes_credentials_and_keeps_old_on_failure() {
    let upstream = Router::new().fallback(any(|| async { "upstream" }));
    let upstream_url = spawn_upstream(upstream).await;
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("auth");
    let source_for = |password: &str| {
        format!(
            r#"app.proxy("/admin", {{ upstreams: ["{upstream_url}"], basicAuth: {{ realm: "Admin Area", users: {{ "alice": "{password}" }} }} }});"#
        )
    };
    write_site(&dir, "auth", &source_for("old"));
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let basic = |password: &str| format!("Basic {}", STANDARD.encode(format!("alice:{password}")));
    let auth_old = basic("old");
    let (status, _headers, body) = send(
        &app,
        "auth.example.com",
        "GET",
        "/admin/x",
        &[("Authorization", auth_old.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), b"upstream");

    let auth_wrong = basic("wrong");
    let (status, _headers, _body) = send(
        &app,
        "auth.example.com",
        "GET",
        "/admin/x",
        &[("Authorization", auth_wrong.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    std::fs::write(dir.join("index.js"), source_for("new")).unwrap();
    let auth_new = basic("new");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (status, _headers, body) = send(
            &app,
            "auth.example.com",
            "GET",
            "/admin/x",
            &[("Authorization", auth_new.as_str())],
            Body::empty(),
        )
        .await;
        if status == StatusCode::OK && body.as_ref() == b"upstream" {
            break;
        }
        assert!(Instant::now() < deadline, "new credentials did not load");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (status, _headers, _body) = send(
        &app,
        "auth.example.com",
        "GET",
        "/admin/x",
        &[("Authorization", auth_old.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    std::fs::write(
        dir.join("index.js"),
        format!(
            r#"app.proxy("/admin", {{ upstreams: ["{upstream_url}"], basicAuth: {{ users: {{ "bad:name": "x" }} }} }});"#
        ),
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, _headers, body) = send(
        &app,
        "auth.example.com",
        "GET",
        "/admin/x",
        &[("Authorization", auth_new.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), b"upstream");
    let (status, _headers, _body) = send(
        &app,
        "auth.example.com",
        "GET",
        "/admin/x",
        &[("Authorization", auth_old.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    host.shutdown();
}

#[tokio::test]
async fn proxy_forwarded_for_uses_connect_info() {
    let upstream = Router::new().fallback(any(|req: Request| async move {
        req.headers()
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string()
    }));
    let upstream_url = spawn_upstream(upstream).await;
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("xff");
    let source = format!(
        r#"app.proxy("/api", {{ upstreams: ["{upstream_url}"] }});"#
    );
    write_site(&dir, "xff", &source);

    // Router oneshot has no ConnectInfo: existing header is preserved.
    let host = tessera_host::build_host(host_config(root.path(), sites.clone())).unwrap();
    let app = host.router();
    let (status, _headers, body) = send(
        &app,
        "xff.example.com",
        "GET",
        "/api/x",
        &[("X-Forwarded-For", "203.0.113.9")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body.as_ref(), b"203.0.113.9");
    host.shutdown();

    // Real server injects peer IP from ConnectInfo.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let mut config = host_config(root.path(), sites);
    config.listen = addr;
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let serve_task = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    let start = Instant::now();
    loop {
        if TcpStream::connect(addr).await.is_ok() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(2), "server did not bind");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            b"GET /api/x HTTP/1.1\r\nHost: xff.example.com\r\nX-Forwarded-For: 203.0.113.9\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
        .await
        .expect("raw response timeout")
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    assert!(text.contains("203.0.113.9, 127.0.0.1"), "{text}");
    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(3), serve_task)
        .await
        .expect("serve shutdown timeout")
        .unwrap()
        .unwrap();
}
