//! Multi-site host: site registry, HTTP routing, shared middleware and health checks.

mod middleware;
mod registry;
mod reload;
mod router;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use router::normalize_host;

/// Host-level configuration assembled from `config.toml` and CLI overrides.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub listen: SocketAddr,
    pub base_url: Option<String>,
    pub sites_root: PathBuf,
    pub data_dir: PathBuf,
    pub trust_proxy: bool,
    pub version: String,
    pub watch_debounce: Duration,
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
    watcher: Mutex<Option<reload::ReloadWatcher>>,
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
        watcher: Mutex::new(Some(watcher)),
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
        let watcher = self
            .watcher
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(watcher) = watcher {
            watcher.stop();
        }
    }

    /// Bind the configured listener and serve until `shutdown` resolves.
    pub async fn serve(
        self,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), HostError> {
        let listener = tokio::net::TcpListener::bind(self.config.listen)
            .await
            .map_err(|err| {
                HostError::Bind(format!("failed to bind {}: {err}", self.config.listen))
            })?;
        if let Ok(addr) = listener.local_addr() {
            tracing::info!(listen = %addr, "tessera host listening");
        }
        let result = axum::serve(listener, self.router())
            .with_graceful_shutdown(shutdown)
            .await;
        self.shutdown();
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
            "id=\"app\"\nbase_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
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
            "id=\"app\"\nbase_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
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
}
