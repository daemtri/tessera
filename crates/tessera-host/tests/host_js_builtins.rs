use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::any;
use bytes::Bytes;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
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
async fn js_http_reload_switches_new_requests_and_drains_inflight() {
    let slow_hits = Arc::new(AtomicUsize::new(0));
    let slow_hits_upstream = slow_hits.clone();
    let upstream = Router::new().fallback(any(move |req: Request| {
        let slow_hits = slow_hits_upstream.clone();
        async move {
            if req.uri().path() == "/slow" {
                slow_hits.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
                "slow"
            } else {
                "fast"
            }
        }
    }));
    let upstream_url = spawn_upstream(upstream).await;

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("reload");
    let toml = format!(
        "base_url=\"https://reload.example.com\"\n[settings]\nupstream=\"{upstream_url}\"\n[[domains]]\nhost=\"reload.example.com\"\n"
    );
    let source_for = |prefix: &str| {
        format!(
            r#"var http=require("http");
app.get("/api/up", async function(ctx) {{
  var r=await http.get(app.settings.upstream+ctx.query.p);
  return ctx.text(r.status, "{prefix}:"+r.body);
}});
"#
        )
    };
    write_site_with_toml(&dir, &toml, &source_for("v1"));

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let (status, body) = get_text(&app, "reload.example.com", "/api/up?p=/fast").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "v1:fast");

    // Start a slow request on the v1 runtime and wait until it reaches the
    // upstream before replacing the site.
    let slow_app = app.clone();
    let inflight =
        tokio::spawn(
            async move { get_text(&slow_app, "reload.example.com", "/api/up?p=/slow").await },
        );
    wait_until(Duration::from_secs(2), || {
        slow_hits.load(Ordering::SeqCst) >= 1
    })
    .await;

    // Successful reload swaps new requests to v2 while the v1 request drains.
    std::fs::write(dir.join("index.js"), source_for("v2")).unwrap();
    wait_for_body(&app, "reload.example.com", "/api/up?p=/fast", "v2:fast").await;

    let (status, body) = tokio::time::timeout(Duration::from_secs(2), inflight)
        .await
        .expect("old in-flight request timed out")
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "v1:slow");

    // Failed reload keeps the previous v2 runtime serving requests.
    std::fs::write(dir.join("index.js"), "function broken( {").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, body) = get_text(&app, "reload.example.com", "/api/up?p=/fast").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "v2:fast");

    // Explicit shutdown cancels the in-flight JS HTTP operation and responds
    // with 503 promptly instead of waiting for the slow upstream.
    let slow_before = slow_hits.load(Ordering::SeqCst);
    let request_start = Instant::now();
    let shutdown_app = app.clone();
    let shutdown_request = tokio::spawn(async move {
        get_text(&shutdown_app, "reload.example.com", "/api/up?p=/slow").await
    });
    wait_until(Duration::from_secs(2), || {
        slow_hits.load(Ordering::SeqCst) > slow_before
    })
    .await;
    host.shutdown();
    let (status, _body) = tokio::time::timeout(Duration::from_secs(2), shutdown_request)
        .await
        .expect("shutdown request did not finish")
        .unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        request_start.elapsed() < Duration::from_millis(150),
        "shutdown waited for slow upstream: {:?}",
        request_start.elapsed()
    );
}

#[tokio::test]
async fn reload_stops_retired_runtime_timers_while_inflight_drains() {
    let tick_hits = Arc::new(AtomicUsize::new(0));
    let tick_hits_upstream = tick_hits.clone();
    let slow_hits = Arc::new(AtomicUsize::new(0));
    let slow_hits_upstream = slow_hits.clone();
    let slow_finished = Arc::new(AtomicUsize::new(0));
    let slow_finished_upstream = slow_finished.clone();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let gate_upstream = gate.clone();
    let upstream = Router::new()
        .route(
            "/tick",
            axum::routing::get(move || {
                let hits = tick_hits_upstream.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "tick"
                }
            }),
        )
        .route(
            "/slow",
            axum::routing::get(move || {
                let hits = slow_hits_upstream.clone();
                let finished = slow_finished_upstream.clone();
                let gate = gate_upstream.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let _permit = gate.acquire_owned().await.unwrap();
                    finished.fetch_add(1, Ordering::SeqCst);
                    "slow"
                }
            }),
        );
    let upstream_url = spawn_upstream(upstream).await;

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("reload");
    let toml = format!(
        "base_url=\"https://reload.example.com\"\nruntime_timeout=\"5s\"\n[settings]\nupstream=\"{upstream_url}\"\n[[domains]]\nhost=\"reload.example.com\"\n"
    );
    let v1 = r#"
var http = require("http");
var base = app.settings.upstream;
app.every(20, async function () {
  try { await http.get(base + "/tick"); } catch (err) {}
});
app.get("/api/up", async function (ctx) {
  var r = await http.get(base + "/slow");
  return ctx.text(r.status, "v1:" + r.body);
});
"#;
    let v2 = r#"
app.get("/api/fast", function (ctx) { return ctx.text(200, "v2"); });
"#;
    write_site_with_toml(&dir, &toml, v1);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let slow_app = app.clone();
    let inflight = tokio::spawn(async move {
        get_text(&slow_app, "reload.example.com", "/api/up").await
    });
    wait_until(Duration::from_secs(3), || {
        slow_hits.load(Ordering::SeqCst) >= 1 && tick_hits.load(Ordering::SeqCst) >= 1
    })
    .await;

    std::fs::write(dir.join("index.js"), v2).unwrap();
    wait_for_body(&app, "reload.example.com", "/api/fast", "v2").await;
    // Allow any timer callback that was already in flight during the swap to
    // finish, then verify no new ticks fire while the old request still drains.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let baseline = tick_hits.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        tick_hits.load(Ordering::SeqCst),
        baseline,
        "retired runtime timer must stop ticking after reload"
    );
    assert_eq!(
        slow_finished.load(Ordering::SeqCst),
        0,
        "old slow request must still be draining during timer check"
    );

    gate.add_permits(1);
    let (status, body) = tokio::time::timeout(Duration::from_secs(2), inflight)
        .await
        .expect("old in-flight request timed out")
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "v1:slow");
    wait_until(Duration::from_secs(1), || {
        slow_finished.load(Ordering::SeqCst) >= 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        tick_hits.load(Ordering::SeqCst),
        baseline,
        "retired runtime timer must remain stopped after drain"
    );
    host.shutdown();
}

#[tokio::test]
async fn shutdown_cancels_retired_runtime_inflight_request() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicUsize::new(0));
    let accepted_srv = accepted.clone();
    let closed_srv = closed.clone();
    let upstream_task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let accepted_srv = accepted_srv.clone();
            let closed_srv = closed_srv.clone();
            tokio::spawn(async move {
                accepted_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let mut request = Vec::new();
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) => {
                            closed_srv.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                        Ok(n) => {
                            request.extend_from_slice(&buf[..n]);
                            if request.windows(4).any(|window| window == b"\r\n\r\n") {
                                break;
                            }
                        }
                        Err(_) => {
                            closed_srv.fetch_add(1, Ordering::SeqCst);
                            return;
                        }
                    }
                }
                // Hold the response open and observe the client closing the
                // connection when the retired runtime's op is cancelled.
                loop {
                    match socket.read(&mut buf).await {
                        Ok(0) => {
                            closed_srv.fetch_add(1, Ordering::SeqCst);
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => {
                            closed_srv.fetch_add(1, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            });
        }
    });
    let upstream_url = format!("http://{addr}");

    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("reload");
    let toml = format!(
        "base_url=\"https://reload.example.com\"\nruntime_timeout=\"5s\"\n[settings]\nupstream=\"{upstream_url}\"\n[[domains]]\nhost=\"reload.example.com\"\n"
    );
    let v1 = r#"
var http = require("http");
app.get("/api/slow", async function (ctx) {
  var r = await http.get(app.settings.upstream + "/slow");
  return ctx.text(r.status, "v1:" + r.body);
});
"#;
    let v2 = r#"
app.get("/api/fast", function (ctx) { return ctx.text(200, "v2"); });
"#;
    write_site_with_toml(&dir, &toml, v1);
    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();

    let slow_app = app.clone();
    let inflight = tokio::spawn(async move {
        get_text(&slow_app, "reload.example.com", "/api/slow").await
    });
    wait_until(Duration::from_secs(3), || {
        accepted.load(Ordering::SeqCst) >= 1
    })
    .await;

    std::fs::write(dir.join("index.js"), v2).unwrap();
    wait_for_body(&app, "reload.example.com", "/api/fast", "v2").await;
    assert!(
        !inflight.is_finished(),
        "old runtime request should still be draining after reload"
    );

    let shutdown_start = Instant::now();
    host.shutdown();
    let (status, _body) = tokio::time::timeout(Duration::from_secs(1), inflight)
        .await
        .expect("retired runtime request did not finish promptly on shutdown")
        .unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        shutdown_start.elapsed() < Duration::from_millis(500),
        "shutdown waited for retired runtime request: {:?}",
        shutdown_start.elapsed()
    );
    wait_until(Duration::from_secs(2), || {
        closed.load(Ordering::SeqCst) >= 1
    })
    .await;
    upstream_task.abort();
}
