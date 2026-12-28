mod support;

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
use serde_json::json;
use support::{
    body_bytes, build_table, call_proxy, headers, spawn_http_upstream, spawn_proxy_server,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, oneshot};

fn closed_upstream_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}

async fn status_upstream(
    status: StatusCode,
    body: &'static str,
    hits: Arc<AtomicUsize>,
) -> (url::Url, tokio::task::JoinHandle<()>) {
    let router = Router::new().fallback(any(move || {
        let hits = hits.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let mut response = Response::new(Body::from(body));
            *response.status_mut() = status;
            response
        }
    }));
    spawn_http_upstream(router).await
}

async fn capturing_status_upstream(
    status: StatusCode,
    body: &'static str,
    hits: Arc<AtomicUsize>,
    bodies: Arc<Mutex<Vec<String>>>,
) -> (url::Url, tokio::task::JoinHandle<()>) {
    let router = Router::new().fallback(any(move |req: Request| {
        let hits = hits.clone();
        let bodies = bodies.clone();
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                .await
                .unwrap_or_default();
            bodies
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&bytes).into_owned());
            let mut response = Response::new(Body::from(body));
            *response.status_mut() = status;
            response
        }
    }));
    spawn_http_upstream(router).await
}

async fn raw_get(url: &url::Url, path: &str) -> (TcpStream, Vec<u8>) {
    let addr = format!("{}:{}", url.host_str().unwrap(), url.port().unwrap());
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: test.local\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    (stream, Vec::new())
}

async fn read_until(
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
    needle: &str,
    timeout: Duration,
) {
    let read = async {
        let mut chunk = [0u8; 1024];
        loop {
            let n = stream.read(&mut chunk).await.unwrap();
            if n == 0 {
                panic!(
                    "connection ended before {needle:?}; got {:?}",
                    String::from_utf8_lossy(buffer)
                );
            }
            buffer.extend_from_slice(&chunk[..n]);
            if String::from_utf8_lossy(buffer).contains(needle) {
                break;
            }
        }
    };
    tokio::time::timeout(timeout, read)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {needle:?}"));
}

#[tokio::test]
async fn status_failover_and_exhausted_last_response() {
    let a_hits = Arc::new(AtomicUsize::new(0));
    let b_hits = Arc::new(AtomicUsize::new(0));
    let (a, _ta) = status_upstream(StatusCode::SERVICE_UNAVAILABLE, "a", a_hits.clone()).await;
    let (b, _tb) = status_upstream(StatusCode::OK, "b", b_hits.clone()).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [a.as_str(), b.as_str()],
                "loadBalancer": "roundRobin",
                "retry": {"attempts": 2, "methods": ["GET"], "statuses": [503]}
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
    assert_eq!(body_bytes(response).await.as_ref(), b"b");
    assert_eq!(a_hits.load(Ordering::SeqCst), 1);
    assert_eq!(b_hits.load(Ordering::SeqCst), 1);

    let a2_hits = Arc::new(AtomicUsize::new(0));
    let b2_hits = Arc::new(AtomicUsize::new(0));
    let (a2, _ta2) = status_upstream(StatusCode::BAD_GATEWAY, "a", a2_hits.clone()).await;
    let (b2, _tb2) = status_upstream(StatusCode::BAD_GATEWAY, "b", b2_hits.clone()).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [a2.as_str(), b2.as_str()],
                "loadBalancer": "roundRobin",
                "retry": {"attempts": 2, "methods": ["GET"], "statuses": [502]}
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
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(body_bytes(response).await.as_ref(), b"b");
    assert_eq!(a2_hits.load(Ordering::SeqCst), 1);
    assert_eq!(b2_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn post_default_no_retry_and_configured_replay() {
    let a_hits = Arc::new(AtomicUsize::new(0));
    let b_hits = Arc::new(AtomicUsize::new(0));
    let a_bodies = Arc::new(Mutex::new(Vec::new()));
    let b_bodies = Arc::new(Mutex::new(Vec::new()));
    let (a, _ta) = capturing_status_upstream(
        StatusCode::SERVICE_UNAVAILABLE,
        "A",
        a_hits.clone(),
        a_bodies.clone(),
    )
    .await;
    let (b, _tb) = capturing_status_upstream(
        StatusCode::OK,
        "B",
        b_hits.clone(),
        b_bodies.clone(),
    )
    .await;

    let default_table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [a.as_str(), b.as_str()],
                "loadBalancer": "roundRobin",
                "retry": {"attempts": 2, "statuses": [503]}
            }),
        )],
    );
    let mut request_headers = headers(&[("Content-Length", "7")]);
    request_headers.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
    let response = call_proxy(
        &default_table,
        "POST",
        "/api/x",
        request_headers,
        Body::from("payload"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(a_hits.load(Ordering::SeqCst), 1);
    assert_eq!(b_hits.load(Ordering::SeqCst), 0);
    assert_eq!(a_bodies.lock().unwrap().as_slice(), ["payload"]);

    a_hits.store(0, Ordering::SeqCst);
    b_hits.store(0, Ordering::SeqCst);
    a_bodies.lock().unwrap().clear();
    b_bodies.lock().unwrap().clear();
    let retry_table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [a.as_str(), b.as_str()],
                "loadBalancer": "roundRobin",
                "retry": {"attempts": 2, "methods": ["POST"], "statuses": [503]}
            }),
        )],
    );
    let mut request_headers = headers(&[("Content-Length", "7")]);
    request_headers.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
    let response = call_proxy(
        &retry_table,
        "POST",
        "/api/x",
        request_headers,
        Body::from("payload"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await.as_ref(), b"B");
    assert_eq!(a_hits.load(Ordering::SeqCst), 1);
    assert_eq!(b_hits.load(Ordering::SeqCst), 1);
    assert_eq!(a_bodies.lock().unwrap().as_slice(), ["payload"]);
    assert_eq!(b_bodies.lock().unwrap().as_slice(), ["payload"]);
}

#[tokio::test]
async fn transport_error_retry_and_backoff() {
    let closed = closed_upstream_url();
    let b_hits = Arc::new(AtomicUsize::new(0));
    let (b, _tb) = status_upstream(StatusCode::OK, "b", b_hits.clone()).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [closed, b.as_str()],
                "loadBalancer": "roundRobin",
                "retry": {"attempts": 2, "methods": ["GET"], "backoffMs": 80}
            }),
        )],
    );
    let start = Instant::now();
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
    assert_eq!(body_bytes(response).await.as_ref(), b"b");
    assert!(start.elapsed() >= Duration::from_millis(70));
    assert_eq!(b_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn retry_respects_client_cancellation() {
    let a_hits = Arc::new(AtomicUsize::new(0));
    let b_hits = Arc::new(AtomicUsize::new(0));
    let (a, _ta) =
        status_upstream(StatusCode::SERVICE_UNAVAILABLE, "a", a_hits.clone()).await;
    let (b, _tb) = status_upstream(StatusCode::OK, "b", b_hits.clone()).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [a.as_str(), b.as_str()],
                "loadBalancer": "roundRobin",
                "retry": {"attempts": 3, "methods": ["GET"], "statuses": [503], "backoffMs": 2000}
            }),
        )],
    );
    let task = tokio::spawn(async move {
        call_proxy(
            &table,
            "GET",
            "/api/x",
            HeaderMap::new(),
            Body::empty(),
            None,
        )
        .await
    });
    support::wait_until(Duration::from_secs(2), || {
        a_hits.load(Ordering::SeqCst) == 1
    })
    .await;
    task.abort();
    let _ = task.await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(b_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn sse_flushes_immediately_by_default() {
    let release = Arc::new(Notify::new());
    let release_handler = release.clone();
    let upstream = Router::new().fallback(any(move || {
        let release = release_handler.clone();
        async move {
            let body = stream::unfold(0u8, move |state| {
                let release = release.clone();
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
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(body))
                .unwrap()
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[("/api", json!({"upstreams": [upstream_url.as_str()]}))],
    );
    let (proxy_url, _proxy_task) = spawn_proxy_server(table).await;
    let (mut stream, mut buffer) = raw_get(&proxy_url, "/api/sse").await;
    read_until(&mut stream, &mut buffer, "data: one\n", Duration::from_secs(1)).await;
    release.notify_one();
    read_until(&mut stream, &mut buffer, "data: two\n", Duration::from_secs(1)).await;
}

#[tokio::test]
async fn positive_flush_interval_streams_without_full_buffering() {
    let release = Arc::new(Notify::new());
    let release_handler = release.clone();
    let upstream = Router::new().fallback(any(move || {
        let release = release_handler.clone();
        async move {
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
            Response::builder()
                .header("content-type", "text/plain")
                .body(Body::from_stream(body))
                .unwrap()
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [upstream_url.as_str()],
                "streaming": {"flushIntervalMs": 20}
            }),
        )],
    );
    let (proxy_url, _proxy_task) = spawn_proxy_server(table).await;
    let (mut stream, mut buffer) = raw_get(&proxy_url, "/api/chunk").await;
    read_until(&mut stream, &mut buffer, "chunk-1", Duration::from_secs(1)).await;
    release.notify_one();
    read_until(&mut stream, &mut buffer, "chunk-2", Duration::from_secs(1)).await;
}

#[tokio::test]
async fn buffered_chunk_flushes_before_idle_timeout_when_interval_is_larger() {
    let upstream = Router::new().fallback(any(|| async {
        let body = stream::unfold(0u8, |state| async move {
            match state {
                0 => Some((
                    Ok::<Bytes, std::io::Error>(Bytes::from_static(b"first-chunk")),
                    1,
                )),
                1 => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Some((
                        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"late")),
                        2,
                    ))
                }
                _ => None,
            }
        });
        Response::builder()
            .header("content-type", "text/plain")
            .body(Body::from_stream(body))
            .unwrap()
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [upstream_url.as_str()],
                "timeouts": {"connectMs": 500, "responseMs": 1000, "idleMs": 30},
                "streaming": {"flushIntervalMs": 100}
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
    let frame = tokio::time::timeout(Duration::from_millis(250), body.frame())
        .await
        .expect("buffered chunk should flush before idle timeout")
        .expect("frame should exist")
        .expect("frame should be ok");
    let data = frame.into_data().expect("data frame");
    assert_eq!(data.as_ref(), b"first-chunk");
}

struct DropSignal(Option<oneshot::Sender<()>>);

impl Drop for DropSignal {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

#[tokio::test]
async fn client_disconnect_cancels_streaming_response() {
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    let cancel_tx = Arc::new(Mutex::new(Some(cancel_tx)));
    let upstream = Router::new().fallback(any(move |req: Request| {
        let cancel_tx = cancel_tx.clone();
        async move {
            if req.uri().path() == "/api/stream" {
                let guard = DropSignal(cancel_tx.lock().unwrap().take());
                let body = stream::unfold((0u8, guard), |(state, guard)| async move {
                    match state {
                        0 => Some((
                            Ok::<Bytes, std::io::Error>(Bytes::from_static(b"chunk-1")),
                            (1, guard),
                        )),
                        1 => {
                            std::future::pending::<()>().await;
                            unreachable!()
                        }
                        _ => None,
                    }
                });
                Response::builder()
                    .header("content-type", "text/plain")
                    .body(Body::from_stream(body))
                    .unwrap()
            } else {
                Response::new(Body::from("ok"))
            }
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[("/api", json!({"upstreams": [upstream_url.as_str()]}))],
    );
    let (proxy_url, _proxy_task) = spawn_proxy_server(table).await;
    let (mut stream, mut buffer) = raw_get(&proxy_url, "/api/stream").await;
    read_until(&mut stream, &mut buffer, "chunk-1", Duration::from_secs(1)).await;
    drop(stream);
    tokio::time::timeout(Duration::from_secs(1), cancel_rx)
        .await
        .expect("streaming upstream not canceled on client disconnect")
        .expect("cancel signal");
    let (mut stream, mut buffer) = raw_get(&proxy_url, "/api/fast").await;
    read_until(&mut stream, &mut buffer, "ok", Duration::from_secs(1)).await;
}

#[tokio::test]
async fn client_disconnect_cancels_upstream_request() {
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let (canceled_tx, canceled_rx) = oneshot::channel::<()>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let canceled_tx = Arc::new(Mutex::new(Some(canceled_tx)));
    let upstream = Router::new().fallback(any(move |req: Request| {
        let started_tx = started_tx.clone();
        let canceled_tx = canceled_tx.clone();
        async move {
            if req.uri().path() == "/api/slow" {
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let tx = canceled_tx.lock().unwrap().take();
                let _guard = DropSignal(tx);
                std::future::pending::<()>().await;
            }
            "ok"
        }
    }));
    let (upstream_url, _task) = spawn_http_upstream(upstream).await;
    let table = build_table(
        "site",
        &[("/api", json!({"upstreams": [upstream_url.as_str()]}))],
    );
    let (proxy_url, _proxy_task) = spawn_proxy_server(table).await;
    let (stream, _buffer) = raw_get(&proxy_url, "/api/slow").await;
    tokio::time::timeout(Duration::from_secs(1), started_rx)
        .await
        .expect("upstream started timeout")
        .expect("started signal");
    drop(stream);
    tokio::time::timeout(Duration::from_secs(1), canceled_rx)
        .await
        .expect("upstream not canceled on client disconnect")
        .expect("canceled signal");

    let (mut stream, mut buffer) = raw_get(&proxy_url, "/api/fast").await;
    read_until(&mut stream, &mut buffer, "ok", Duration::from_secs(1)).await;
}
