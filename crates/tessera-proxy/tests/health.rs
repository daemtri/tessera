mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::any;
use serde_json::json;
use support::{body_bytes, build_table, call_proxy};
use tessera_proxy::ProxyTable;

struct ControlledUpstream {
    url: String,
    status: Arc<AtomicU16>,
    probes: Arc<AtomicUsize>,
}

async fn spawn_controlled_upstream(name: &'static str) -> ControlledUpstream {
    let status = Arc::new(AtomicU16::new(200));
    let probes = Arc::new(AtomicUsize::new(0));
    let status_handler = status.clone();
    let probes_handler = probes.clone();
    let router = Router::new().fallback(any(move |req: Request| {
        let status = status_handler.clone();
        let probes = probes_handler.clone();
        async move {
            if req.uri().path() == "/health" {
                probes.fetch_add(1, Ordering::SeqCst);
                let code = StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap();
                let mut response = Response::new(Body::from("probe"));
                *response.status_mut() = code;
                return response;
            }
            Response::new(Body::from(name))
        }
    }));
    let (url, _task) = support::spawn_http_upstream(router).await;
    ControlledUpstream {
        url: url.as_str().trim_end_matches('/').to_string(),
        status,
        probes,
    }
}

async fn request(
    table: &Arc<ProxyTable>,
) -> (StatusCode, Vec<u8>) {
    let response = call_proxy(
        table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    let status = response.status();
    let body = body_bytes(response).await.to_vec();
    (status, body)
}

async fn wait_for_proxy(table: &Arc<ProxyTable>, status: StatusCode, body: &str) {
    let start = Instant::now();
    loop {
        let (got_status, got_body) = request(table).await;
        if got_status == status && String::from_utf8_lossy(&got_body) == body {
            return;
        }
        if start.elapsed() > Duration::from_secs(3) {
            panic!(
                "proxy {:?} {:?} did not become {:?} {:?}",
                got_status,
                String::from_utf8_lossy(&got_body),
                status,
                body
            );
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn failover_to_backup_and_recover_primary() {
    let primary = spawn_controlled_upstream("primary").await;
    let backup = spawn_controlled_upstream("backup").await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [
                    primary.url.as_str(),
                    {"url": backup.url.as_str(), "backup": true}
                ],
                "loadBalancer": "roundRobin",
                "healthCheck": {
                    "enabled": true,
                    "path": "/health",
                    "intervalMs": 100,
                    "timeoutMs": 300,
                    "unhealthyAfter": 1,
                    "healthyAfter": 1,
                    "expectedStatus": [200]
                },
                "errorResponse": {"status": 503, "body": "no-upstream"}
            }),
        )],
    );
    table.start_health(&tokio::runtime::Handle::current());
    support::wait_until(Duration::from_secs(2), || {
        primary.probes.load(Ordering::SeqCst) > 0 && backup.probes.load(Ordering::SeqCst) > 0
    })
    .await;
    wait_for_proxy(&table, StatusCode::OK, "primary").await;

    primary.status.store(500, Ordering::SeqCst);
    wait_for_proxy(&table, StatusCode::OK, "backup").await;

    backup.status.store(500, Ordering::SeqCst);
    wait_for_proxy(&table, StatusCode::SERVICE_UNAVAILABLE, "no-upstream").await;

    primary.status.store(200, Ordering::SeqCst);
    wait_for_proxy(&table, StatusCode::OK, "primary").await;
    table.stop_health();
}

#[tokio::test]
async fn start_is_idempotent_and_stop_halts_probes() {
    let upstream = spawn_controlled_upstream("up").await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [upstream.url.as_str()],
                "healthCheck": {
                    "enabled": true,
                    "path": "/health",
                    "intervalMs": 100,
                    "timeoutMs": 300,
                    "unhealthyAfter": 1,
                    "healthyAfter": 1
                }
            }),
        )],
    );
    let handle = tokio::runtime::Handle::current();
    table.start_health(&handle);
    table.start_health(&handle);
    support::wait_until(Duration::from_secs(2), || {
        upstream.probes.load(Ordering::SeqCst) > 0
    })
    .await;
    table.stop_health();
    let stopped_count = upstream.probes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(upstream.probes.load(Ordering::SeqCst), stopped_count);

    table.start_health(&handle);
    support::wait_until(Duration::from_secs(2), || {
        upstream.probes.load(Ordering::SeqCst) > stopped_count
    })
    .await;
    table.stop_health();
}

#[tokio::test]
async fn health_disabled_or_absent_never_probes() {
    let upstream = spawn_controlled_upstream("up").await;
    let table = build_table(
        "site",
        &[("/api", json!({"upstreams": [upstream.url.as_str()]}))],
    );
    table.start_health(&tokio::runtime::Handle::current());
    let (status, body) = request(&table).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"up");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(upstream.probes.load(Ordering::SeqCst), 0);
    table.stop_health();
}
