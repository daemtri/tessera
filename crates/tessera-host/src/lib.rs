//! Multi-site host: site registry, HTTP routing, shared middleware and health checks.

mod middleware;
mod registry;
mod reload;
mod router;
pub(crate) mod sites;
mod tls;

use std::future::{Future, IntoFuture};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use router::normalize_host;
pub use tessera_config::CapabilitiesConfig;

/// Maximum time to wait after a shutdown signal for in-flight connections and
/// requests to drain. Bounded so a stalled client (for example a partial POST
/// body that never completes) cannot prevent process exit; 5s covers normal
/// handlers (the default `runtime_timeout` is 2s) while keeping exit prompt.
pub const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Read-only lookup for active ACME HTTP-01 challenge tokens.
pub trait AcmeChallengeLookup: Send + Sync + std::fmt::Debug {
    fn lookup(&self, token: &str) -> Option<String>;
}

/// Read-only lookup for active ACME TLS-ALPN-01 challenge digests.
pub trait TlsAlpnChallengeLookup: Send + Sync + std::fmt::Debug {
    fn lookup(&self, domain: &str) -> Option<[u8; 32]>;
}

/// Host-level configuration assembled from `config.toml` and CLI overrides.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub https_listen: Option<SocketAddr>,
    pub base_url: Option<String>,
    pub sites_root: PathBuf,
    pub data_dir: PathBuf,
    pub trust_proxy: bool,
    pub version: String,
    pub watch_debounce: Duration,
    pub capabilities: CapabilitiesConfig,
    pub acme_challenges: Option<Arc<dyn AcmeChallengeLookup>>,
    pub tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>,
}

/// Errors returned while building or running the host.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("config error: {0}")]
    Config(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("bind error: {0}")]
    Bind(String),
}

/// Running multi-site host handle.
pub struct Host {
    config: Arc<HostConfig>,
    registry: Arc<registry::SiteRegistry>,
    watcher: Arc<Mutex<Option<reload::ReloadWatcher>>>,
}

fn stop_watcher(watcher: &Mutex<Option<reload::ReloadWatcher>>) {
    let watcher = watcher.lock().unwrap_or_else(|err| err.into_inner()).take();
    if let Some(watcher) = watcher {
        watcher.stop();
    }
}

/// Scan the sites directory, build runtimes and return a ready host.
pub fn build_host(config: HostConfig) -> Result<Host, HostError> {
    let config = Arc::new(config);
    let registry = Arc::new(registry::SiteRegistry::scan(&config)?);
    let watcher = match reload::spawn_reload_watcher(config.clone(), registry.clone()) {
        Ok(watcher) => watcher,
        Err(err) => {
            registry.shutdown();
            return Err(err);
        }
    };
    Ok(Host {
        config,
        registry,
        watcher: Arc::new(Mutex::new(Some(watcher))),
    })
}

impl Host {
    /// Build an Axum router serving all registered sites.
    pub fn router(&self) -> axum::Router {
        router::build_router(self.config.clone(), self.registry.clone())
    }

    /// Stop all site runtimes and watchers. Safe to call more than once.
    pub fn shutdown(&self) {
        self.registry.shutdown();
        stop_watcher(&self.watcher);
    }

    /// Bind the configured listener and serve until `shutdown` resolves.
    ///
    /// On a shutdown signal the listener stops accepting, the watcher stops
    /// immediately, and site runtimes receive a graceful shutdown (already
    /// executing handlers can finish replying). Waiting for open connections
    /// is bounded by [`SHUTDOWN_DRAIN_TIMEOUT`] so a stalled client cannot hang
    /// process exit.
    pub async fn serve(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), HostError> {
        self.registry
            .attach_runtime_handle(tokio::runtime::Handle::current());
        let listener = tokio::net::TcpListener::bind(self.config.listen)
            .await
            .map_err(|err| {
                HostError::Bind(format!("failed to bind {}: {err}", self.config.listen))
            })?;
        if let Ok(addr) = listener.local_addr() {
            tracing::info!(listen = %addr, "tessera host listening");
        }

        let https_listener = match self.config.https_listen {
            Some(addr) => {
                let listener = tokio::net::TcpListener::bind(addr).await.map_err(|err| {
                    HostError::Bind(format!("failed to bind https {addr}: {err}"))
                })?;
                if let Ok(actual) = listener.local_addr() {
                    tracing::info!(listen = %actual, "tessera https listening");
                }
                let tls_config = tls::build_tls_server_config(
                    self.registry.clone(),
                    self.config.tls_alpn_challenges.clone(),
                )
                .map_err(HostError::Config)?;
                Some((listener, tokio_rustls::TlsAcceptor::from(tls_config)))
            }
            None => None,
        };
        let (https_shutdown_tx, https_shutdown_rx) = tokio::sync::watch::channel(false);
        let https_task = https_listener.map(|(listener, acceptor)| {
            let router = self.router();
            let rx = https_shutdown_rx;
            tokio::spawn(async move {
                tls::serve_https(listener, acceptor, router, rx).await;
            })
        });

        let notify = Arc::new(tokio::sync::Notify::new());
        let notify_graceful = notify.clone();
        let graceful = async move {
            shutdown.await;
            notify_graceful.notify_one();
        };
        let serve_fut = axum::serve(
            listener,
            self.router()
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(graceful)
        .into_future();
        tokio::pin!(serve_fut);

        let registry = self.registry.clone();
        let watcher = self.watcher.clone();
        let cleanup_registry = registry.clone();
        let cleanup_watcher = watcher.clone();
        let cleanup_https = https_shutdown_tx.clone();
        let cleanup = async move {
            notify.notified().await;
            let _ = cleanup_https.send(true);
            cleanup_registry.shutdown();
            stop_watcher(&cleanup_watcher);
        };

        let mut signalled = false;
        let result = tokio::select! {
            result = &mut serve_fut => result,
            _ = cleanup => {
                signalled = true;
                Ok(())
            }
        };

        let result = if signalled {
            match tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut serve_fut).await {
                Ok(result) => result,
                Err(_) => {
                    tracing::warn!(
                        timeout = ?SHUTDOWN_DRAIN_TIMEOUT,
                        "graceful shutdown timed out; forcing exit"
                    );
                    Ok(())
                }
            }
        } else {
            result
        };

        // Idempotent cleanup; also covers the server ending without a signal
        // and guarantees everything is stopped before serve returns.
        let _ = https_shutdown_tx.send(true);
        if let Some(mut handle) = https_task {
            match tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, &mut handle).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::warn!(error = %err, "https task failed"),
                Err(_) => {
                    handle.abort();
                    tracing::warn!("https shutdown timed out; aborting");
                }
            }
        }
        registry.shutdown();
        stop_watcher(&watcher);
        result.map_err(|err| HostError::Io(format!("server error: {err}")))
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shutdown_stops_watcher_and_is_idempotent() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("site.toml"),
            "base_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("index.js"),
            br#"app.get("/", function(){ return "x"; });"#,
        )
        .unwrap();
        let host = build_host(HostConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            base_url: None,
            sites_root: sites,
            data_dir: root.path().join("data"),
            trust_proxy: false,
            version: "2.0.0".into(),
            watch_debounce: Duration::from_millis(50),
            capabilities: Default::default(),
            acme_challenges: None,
            https_listen: None,
            tls_alpn_challenges: None,
        })
        .unwrap();
        assert!(host.watcher.lock().unwrap().is_some());
        let start = std::time::Instant::now();
        host.shutdown();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "watcher stop must be bounded"
        );
        assert!(host.watcher.lock().unwrap().is_none());
        host.shutdown();
    }

    #[tokio::test]
    async fn serve_graceful_shutdown_exits_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("site.toml"),
            "base_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("index.js"),
            br#"app.get("/", function(){ return "x"; });"#,
        )
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let host = build_host(HostConfig {
            listen: addr,
            base_url: None,
            sites_root: sites,
            data_dir: root.path().join("data"),
            trust_proxy: false,
            version: "2.0.0".into(),
            watch_debounce: Duration::from_millis(50),
            capabilities: Default::default(),
            acme_challenges: None,
            https_listen: None,
            tls_alpn_challenges: None,
        })
        .unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let serve_task = tokio::spawn(async move {
            host.serve(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            if tokio::net::TcpStream::connect(addr).await.is_ok() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "server did not bind"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = shutdown_tx.send(());
        let result = serve_task.await.unwrap();
        assert!(
            result.is_ok(),
            "graceful shutdown should succeed: {result:?}"
        );
    }

    #[tokio::test]
    async fn stalled_request_body_shutdown_is_bounded_and_cleans_up() {
        use tokio::io::AsyncWriteExt;

        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("app");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("site.toml"),
            "base_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("index.js"),
            br#"app.get("/", function(){ return "x"; });"#,
        )
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let host = build_host(HostConfig {
            listen: addr,
            base_url: None,
            sites_root: sites,
            data_dir: root.path().join("data"),
            trust_proxy: false,
            version: "2.0.0".into(),
            watch_debounce: Duration::from_millis(50),
            capabilities: Default::default(),
            acme_challenges: None,
            https_listen: None,
            tls_alpn_challenges: None,
        })
        .unwrap();
        let registry = host.registry.clone();
        let watcher = host.watcher.clone();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let serve_task = tokio::spawn(async move {
            host.serve(async move {
                let _ = shutdown_rx.await;
            })
            .await
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut stream = loop {
            match tokio::net::TcpStream::connect(addr).await {
                Ok(stream) => break stream,
                Err(_) => {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "server did not bind"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        // Send headers plus a partial body, then leave the connection open so
        // the request body read can never complete on its own.
        stream
            .write_all(
                b"POST / HTTP/1.1\r\nHost: app.example.com\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{",
            )
            .await
            .unwrap();
        stream.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        let started = std::time::Instant::now();
        let _ = shutdown_tx.send(());
        let result =
            tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT + Duration::from_secs(1), serve_task)
                .await
                .expect("Host::serve must return within the shutdown bound")
                .unwrap();
        assert!(
            result.is_ok(),
            "graceful shutdown should succeed: {result:?}"
        );
        assert!(
            started.elapsed() <= SHUTDOWN_DRAIN_TIMEOUT,
            "shutdown took too long: {:?}",
            started.elapsed()
        );
        assert!(registry.is_shutdown(), "registry must be shut down");
        assert!(
            watcher.lock().unwrap().is_none(),
            "watcher must be stopped during shutdown"
        );
        let slot = registry.resolve("app.example.com").unwrap();
        let runtime = slot.runtime.as_ref().unwrap();
        let request = tessera_runtime::RuntimeRequest {
            method: http::Method::GET,
            uri: "/".parse().unwrap(),
            host: "app.example.com".into(),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::new(),
        };
        let err = runtime.handle(request).await.unwrap_err();
        assert!(
            matches!(err, tessera_runtime::RuntimeError::Unavailable(_)),
            "runtime must be stopped: {err:?}"
        );
        drop(stream);
    }
}
