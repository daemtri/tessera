//! Boa-based JavaScript site runtime.

mod builtins;
mod check;
mod context;
mod db;
mod module;
mod response;
mod runtime;
mod timer;
mod worker;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tessera_runtime::SiteRuntime;

pub use check::check_js_syntax;

/// Database connection exposed to a JavaScript site as `app.db`.
#[derive(Clone, PartialEq, Eq)]
pub struct JsDatabaseConfig {
    pub name: String,
    pub driver: String,
    pub dsn: String,
    pub read_dsns: Vec<String>,
    pub default: bool,
    pub max_open_conns: u32,
    pub max_idle_conns: u32,
    pub conn_max_lifetime: Duration,
    pub conn_max_idle_time: Duration,
}

impl std::fmt::Debug for JsDatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsDatabaseConfig")
            .field("name", &self.name)
            .field("driver", &self.driver)
            .field("dsn", &"<redacted>")
            .field("read_dsns", &"<redacted>")
            .field("default", &self.default)
            .field("max_open_conns", &self.max_open_conns)
            .field("max_idle_conns", &self.max_idle_conns)
            .field("conn_max_lifetime", &self.conn_max_lifetime)
            .field("conn_max_idle_time", &self.conn_max_idle_time)
            .finish()
    }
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
    pub databases: BTreeMap<String, JsDatabaseConfig>,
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
