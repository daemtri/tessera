//! Upstream health probing and lifecycle management.

use std::sync::{Arc, Mutex, Weak};

use axum::body::Body;
use http::{HeaderValue, Method, Request, Uri, Version, header};
use http_body_util::BodyExt;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::balance::Upstream;
use crate::path::{encode_path, join_path};
use crate::route::ProxyRoute;

struct HealthRun {
    cancel: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
}

pub(crate) struct HealthManager {
    state: Mutex<Option<HealthRun>>,
}

impl HealthManager {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(None),
        }
    }

    pub(crate) fn start(&self, route: &Arc<ProxyRoute>, handle: &tokio::runtime::Handle) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if state.is_some() || !route.config.health_check.enabled {
            return;
        }
        let cancel = CancellationToken::new();
        let interval = route.config.health_check.interval;
        let mut tasks = Vec::new();
        for upstream in route.balancer.upstreams() {
            let upstream = upstream.clone();
            let weak: Weak<ProxyRoute> = Arc::downgrade(route);
            let token = cancel.clone();
            let task = handle.spawn(async move {
                loop {
                    if token.is_cancelled() {
                        break;
                    }
                    let Some(route) = weak.upgrade() else {
                        break;
                    };
                    let _ = probe_once(&route, &upstream).await;
                    drop(route);
                    tokio::select! {
                        _ = token.cancelled() => break,
                        _ = tokio::time::sleep(interval) => {}
                    }
                }
            });
            tasks.push(task);
        }
        *state = Some(HealthRun { cancel, tasks });
    }

    pub(crate) fn stop(&self) {
        let run = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.take()
        };
        if let Some(run) = run {
            run.cancel.cancel();
            for task in run.tasks {
                task.abort();
            }
        }
    }
}

impl Drop for HealthManager {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) async fn probe_once(route: &ProxyRoute, upstream: &Arc<Upstream>) -> bool {
    let hc = &route.config.health_check;
    let probe = async {
        let path = join_path(&upstream.cfg.base_path, &hc.path);
        let origin = upstream.cfg.url.origin().ascii_serialization();
        let uri = format!("{origin}{}", encode_path(&path))
            .parse::<Uri>()
            .map_err(|_| "invalid probe uri")?;
        let mut request = Request::new(Body::empty());
        *request.method_mut() = Method::GET;
        *request.uri_mut() = uri;
        *request.version_mut() = Version::HTTP_11;
        if let Ok(host) = HeaderValue::from_str(&upstream.cfg.authority_host()) {
            request.headers_mut().insert(header::HOST, host);
        }
        let response = route
            .client
            .send(request)
            .await
            .map_err(|_| "transport error")?;
        let status = response.status();
        let expected = match &hc.expected_status {
            Some(codes) => codes.contains(&status.as_u16()),
            None => status.is_success(),
        };
        if !expected {
            return Err("status mismatch");
        }
        let mut body = response.into_body();
        let mut remaining = 4096usize;
        while remaining > 0 {
            match body.frame().await {
                Some(Ok(frame)) => {
                    if let Some(data) = frame.data_ref() {
                        if data.len() >= remaining {
                            break;
                        }
                        remaining -= data.len();
                    }
                }
                Some(Err(_)) => return Err("read error"),
                None => break,
            }
        }
        Ok::<(), &'static str>(())
    };

    let outcome = tokio::time::timeout(hc.timeout, probe).await;
    let (ok, summary) = match outcome {
        Ok(Ok(())) => (true, None),
        Ok(Err(summary)) => (false, Some(summary)),
        Err(_) => (false, Some("timeout")),
    };
    if ok {
        if upstream.record_probe_success(hc) {
            tracing::info!(
                site = %route.site_id,
                pattern = %route.config.pattern,
                upstream = %upstream.cfg.url,
                "upstream health restored"
            );
        }
    } else if upstream.record_probe_failure(hc) {
        tracing::warn!(
            site = %route.site_id,
            pattern = %route.config.pattern,
            upstream = %upstream.cfg.url,
            error = summary.unwrap_or("probe failed"),
            "upstream unhealthy"
        );
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::ProxyTableBuilder;
    use axum::Router;
    use axum::body::Body;
    use axum::extract::Request;
    use axum::http::{Method, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::any;
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU16, Ordering};
    use tokio::net::TcpListener;

    struct ProbeUpstream {
        url: String,
        status: Arc<AtomicU16>,
        last_probe: Arc<std::sync::Mutex<Option<String>>>,
    }

    async fn spawn_probe_upstream(
        status: u16,
    ) -> (ProbeUpstream, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let status_value = Arc::new(AtomicU16::new(status));
        let last_probe = Arc::new(std::sync::Mutex::new(None));
        let status_handler = status_value.clone();
        let last_handler = last_probe.clone();
        let router = Router::new().fallback(any(move |req: Request| {
            let status = status_handler.clone();
            let last = last_handler.clone();
            async move {
                *last.lock().unwrap() = Some(format!(
                    "{}:{}",
                    req.uri().path(),
                    req.method()
                ));
                let code = StatusCode::from_u16(status.load(Ordering::SeqCst)).unwrap();
                Response::builder()
                    .status(code)
                    .body(Body::from("probe-body"))
                    .unwrap()
                    .into_response()
            }
        }));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        (
            ProbeUpstream {
                url: format!("http://{addr}/base"),
                status: status_value,
                last_probe,
            },
            task,
        )
    }

    fn route_for(url: &str, health_check: serde_json::Value) -> Arc<ProxyRoute> {
        let mut builder = ProxyTableBuilder::new("site");
        builder
            .register(
                "/api",
                json!({
                    "upstreams": [url],
                    "healthCheck": health_check
                }),
            )
            .unwrap();
        let table = builder.finish();
        table.match_request(&Method::GET, "/api/x").unwrap()
    }

    #[tokio::test]
    async fn health_thresholds_transition_after_configured_counts() {
        let (upstream, _task) = spawn_probe_upstream(500).await;
        let route = route_for(
            &upstream.url,
            json!({
                "enabled": true,
                "path": "/health",
                "intervalMs": 999999,
                "timeoutMs": 500,
                "unhealthyAfter": 2,
                "healthyAfter": 2,
                "expectedStatus": [204]
            }),
        );
        let probe_target = route.balancer.upstreams()[0].clone();
        assert!(probe_target.is_healthy());
        assert!(!probe_once(&route, &probe_target).await);
        assert!(probe_target.is_healthy());
        assert!(!probe_once(&route, &probe_target).await);
        assert!(!probe_target.is_healthy());
        assert_eq!(
            upstream.last_probe.lock().unwrap().clone(),
            Some("/base/health:GET".to_string())
        );

        upstream.status.store(204, Ordering::SeqCst);
        assert!(probe_once(&route, &probe_target).await);
        assert!(!probe_target.is_healthy());
        assert!(probe_once(&route, &probe_target).await);
        assert!(probe_target.is_healthy());
    }

    #[tokio::test]
    async fn health_probe_uses_expected_status_default_2xx() {
        let (upstream, _task) = spawn_probe_upstream(204).await;
        let default_route = route_for(
            &upstream.url,
            json!({
                "enabled": true,
                "path": "/health",
                "timeoutMs": 500,
                "intervalMs": 999999,
                "unhealthyAfter": 1,
                "healthyAfter": 1
            }),
        );
        let default_target = default_route.balancer.upstreams()[0].clone();
        assert!(probe_once(&default_route, &default_target).await);
        upstream.status.store(302, Ordering::SeqCst);
        assert!(!probe_once(&default_route, &default_target).await);
        upstream.status.store(500, Ordering::SeqCst);
        assert!(!probe_once(&default_route, &default_target).await);

        let explicit_route = route_for(
            &upstream.url,
            json!({
                "enabled": true,
                "path": "/health",
                "timeoutMs": 500,
                "intervalMs": 999999,
                "unhealthyAfter": 1,
                "healthyAfter": 1,
                "expectedStatus": [204]
            }),
        );
        let explicit_target = explicit_route.balancer.upstreams()[0].clone();
        upstream.status.store(200, Ordering::SeqCst);
        assert!(!probe_once(&explicit_route, &explicit_target).await);
        upstream.status.store(204, Ordering::SeqCst);
        assert!(probe_once(&explicit_route, &explicit_target).await);
    }
}
