//! Wasmtime-based WebAssembly Component site runtime using WASI 0.3 async.

mod database;
mod host;
mod scheduler;
mod shared_kv;
mod wasi;

pub use shared_kv::{
    SharedKvError, SharedKvHost, SharedScalar, SharedValue, SiteKv, TtlStatus, WriteOptions,
};

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tessera_runtime::SiteRuntime;

/// Configuration for a WebAssembly site runtime.
#[derive(Debug, Clone)]
pub struct WasmConfig {
    pub site_id: String,
    pub site_dir: PathBuf,
    pub data_dir: PathBuf,
    pub wasm: tessera_config::WasmConfig,
    pub settings: serde_json::Map<String, serde_json::Value>,
    pub databases: BTreeMap<String, tessera_db::DatabaseConfig>,
    /// Optional host-level shared KV owner. When absent, the runtime creates a
    /// private host for itself so its workers still share one site namespace.
    pub shared_kv_host: Option<Arc<SharedKvHost>>,
    pub runtime_timeout: Duration,
    pub max_request_body: usize,
    pub max_response_body: usize,
}

/// Errors returned while checking, loading or running a WebAssembly component.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WasmError {
    #[error("wasm io error: {0}")]
    Io(String),
    #[error("wasm compile error: {0}")]
    Compile(String),
    #[error("wasm missing export: {0}")]
    MissingExport(String),
    #[error("wasm load error: {0}")]
    Load(String),
    #[error("wasm runtime error: {0}")]
    Runtime(String),
}

/// Spawn a WebAssembly site runtime on its own worker thread.
pub fn spawn_wasm_runtime(config: WasmConfig) -> Result<Arc<dyn SiteRuntime>, WasmError> {
    host::spawn(config)
}

/// Compile and validate a WebAssembly component without executing it.
///
/// The component must export `wasi:http/handler@0.3.0` (`wasi:http/service@0.3.0`)
/// with an async `handle` function. Core WebAssembly modules are rejected.
pub fn check_wasm_component(path: &std::path::Path) -> Result<(), WasmError> {
    host::check_component(path, false)
}

/// Compile and validate a component, additionally requiring the optional
/// `tessera:scheduler/handler@0.1.0` export when a schedule interval is set.
pub fn check_wasm_component_with_schedule(
    path: &std::path::Path,
    schedule_interval: Option<Duration>,
) -> Result<(), WasmError> {
    host::check_component(path, schedule_interval.is_some())
}
