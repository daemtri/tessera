//! Boa-based JavaScript site runtime.

mod builtins;
mod check;
mod context;
mod db;
mod esm;
mod frontend;
mod module;
mod response;
mod runtime;
pub mod sites;
mod timer;
mod worker;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tessera_runtime::SiteRuntime;

pub use check::check_js_syntax;

/// Database connection exposed to a JavaScript site as `app.db`.
pub use tessera_db::DatabaseConfig as JsDatabaseConfig;

/// Configuration for a JavaScript site runtime.
#[derive(Clone)]
pub struct JsConfig {
    pub site_id: String,
    pub site_dir: PathBuf,
    pub base_url: String,
    pub asset_version: String,
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub runtime_timeout: Duration,
    pub max_request_body: usize,
    pub max_response_body: usize,
    pub databases: BTreeMap<String, JsDatabaseConfig>,
    pub sites: Option<Arc<dyn crate::sites::SitesCapability>>,
}

impl std::fmt::Debug for JsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsConfig")
            .field("site_id", &self.site_id)
            .field("site_dir", &self.site_dir)
            .field("base_url", &self.base_url)
            .field("asset_version", &self.asset_version)
            .field("settings", &self.settings)
            .field("runtime_timeout", &self.runtime_timeout)
            .field("max_request_body", &self.max_request_body)
            .field("max_response_body", &self.max_response_body)
            .field("databases", &self.databases)
            .field("sites", &self.sites.as_ref().map(|_| "<capability>"))
            .finish()
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_database_config_debug_is_redacted() {
        let cfg = JsDatabaseConfig {
            name: "main".into(),
            driver: "postgres".into(),
            dsn: "postgres://user:SECRET_PASSWORD@db/app".into(),
            read_dsns: vec!["mysql://user:READSECRET_PASSWORD@db/app".into()],
            default: true,
            max_open_conns: 10,
            max_idle_conns: 5,
            conn_max_lifetime: Duration::from_secs(1800),
            conn_max_idle_time: Duration::from_secs(300),
        };
        let debug = format!("{cfg:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(!debug.contains("SECRET_PASSWORD"), "{debug}");
        assert!(!debug.contains("READSECRET_PASSWORD"), "{debug}");
    }
}
