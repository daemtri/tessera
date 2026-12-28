//! Shared runtime contract and static file service.

mod static_files;

pub use static_files::{StaticError, StaticFiles, StaticMount};

/// An HTTP request handed to a site runtime.
#[derive(Debug, Clone)]
pub struct RuntimeRequest {
    pub method: http::Method,
    pub uri: http::Uri,
    pub host: String,
    pub headers: http::HeaderMap,
    pub body: bytes::Bytes,
}

/// An HTTP response produced by a site runtime.
#[derive(Debug, Clone)]
pub struct RuntimeResponse {
    pub status: http::StatusCode,
    pub headers: http::HeaderMap,
    pub body: bytes::Bytes,
}

impl RuntimeResponse {
    /// Create a response with the given status and body, without extra headers.
    pub fn new(status: http::StatusCode, body: bytes::Bytes) -> Self {
        Self {
            status,
            headers: http::HeaderMap::new(),
            body,
        }
    }
}

/// Errors a site runtime can return while handling a request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuntimeError {
    #[error("runtime timed out")]
    Timeout,
    #[error("invalid runtime response: {0}")]
    InvalidResponse(String),
    #[error("runtime failed: {0}")]
    Failed(String),
    #[error("runtime unavailable: {0}")]
    Unavailable(String),
}

/// A site runtime capable of handling HTTP requests.
#[async_trait::async_trait]
pub trait SiteRuntime: Send + Sync {
    async fn handle(&self, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError>;
    fn shutdown(&self);

    fn proxy_table(&self) -> Option<std::sync::Arc<tessera_proxy::ProxyTable>> {
        None
    }

    fn start_background(&self, _handle: &tokio::runtime::Handle) {}

    fn stop_background(&self) {}
}
