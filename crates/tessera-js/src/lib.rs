//! Boa-based JavaScript site runtime.

mod builtins;
mod check;
mod context;
mod module;
mod response;
mod timer;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tessera_runtime::SiteRuntime;

pub use check::check_js_syntax;

/// Database connection exposed to a JavaScript site as `app.db`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsDatabaseConfig {
    pub driver: String,
    pub dsn: String,
}

/// Configuration for a JavaScript site runtime.
#[derive(Debug, Clone)]
pub struct JsConfig {
    pub site_id: String,
    pub site_dir: PathBuf,
    pub base_url: String,
    pub asset_version: String,
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub runtime_timeout: Duration,
    pub max_request_body: usize,
    pub max_response_body: usize,
    pub database: Option<JsDatabaseConfig>,
}

/// Errors returned while creating a JavaScript site runtime.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JsError {
    #[error("js io error: {0}")]
    Io(String),
    #[error("js syntax error: {0}")]
    Syntax(String),
    #[error("js load error: {0}")]
    Load(String),
    #[error("js runtime error: {0}")]
    Runtime(String),
}

/// Spawn a JavaScript site runtime on its own worker thread.
pub fn spawn_js_runtime(config: JsConfig) -> Result<Arc<dyn SiteRuntime>, JsError> {
    worker::spawn(config)
}
