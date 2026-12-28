//! Multi-site host: site registry, HTTP routing, shared middleware and health checks.

mod middleware;
mod registry;
mod router;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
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
}

/// Scan the sites directory, build runtimes and return a ready host.
pub fn build_host(config: HostConfig) -> Result<Host, HostError> {
    let registry = registry::SiteRegistry::scan(&config)?;
    Ok(Host {
        config: Arc::new(config),
        registry: Arc::new(registry),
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
