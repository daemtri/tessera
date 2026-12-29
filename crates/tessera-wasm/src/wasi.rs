//! WASI host context for Wasm site instances (WASI 0.3 async plus legacy p2 capabilities).
//!
//! Provides the standard WASI capabilities configured for a site: explicit
//! `[wasm.env]` variables, confined `[wasm.fs]` preopens, captured stdio,
//! unrestricted standard sockets/HTTP, the read-only `wasi:config/store`
//! view of flattened `[settings]` and an in-memory `wasi:keyvalue` store.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use tessera_config::{WasmMountSource, flatten_settings};
use wasmtime::component::ResourceTable;
use wasmtime::{StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_config::{WasiConfig, WasiConfigVariables};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};
use wasmtime_wasi_keyvalue::{WasiKeyValue, WasiKeyValueCtx, WasiKeyValueCtxBuilder};
use tessera_db::DatabaseManager;
use tokio_util::sync::CancellationToken;

use crate::shared_kv::SiteKv;
use crate::{WasmConfig, WasmError};

/// Maximum number of bytes captured from guest stdout+stderr per request.
pub(crate) const MAX_STDIO_CAPTURE: usize = 64 * 1024;

#[derive(Debug, Clone, Copy)]
enum StdioKind {
    Stdout,
    Stderr,
}

#[derive(Default)]
struct StdioCapture {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

impl StdioCapture {
    fn reset(&mut self) {
        self.stdout.clear();
        self.stderr.clear();
        self.stdout_truncated = false;
        self.stderr_truncated = false;
    }

    fn write(&mut self, kind: StdioKind, bytes: &[u8]) {
        let used = self.stdout.len() + self.stderr.len();
        let remaining = MAX_STDIO_CAPTURE.saturating_sub(used);
        let take = bytes.len().min(remaining);
        let truncated = take < bytes.len();
        match kind {
            StdioKind::Stdout => {
                self.stdout.extend_from_slice(&bytes[..take]);
                if truncated {
                    self.stdout_truncated = true;
                }
            }
            StdioKind::Stderr => {
                self.stderr.extend_from_slice(&bytes[..take]);
                if truncated {
                    self.stderr_truncated = true;
                }
            }
        }
    }

    fn take(&mut self) -> (Vec<u8>, Vec<u8>, bool, bool) {
        (
            std::mem::take(&mut self.stdout),
            std::mem::take(&mut self.stderr),
            self.stdout_truncated,
            self.stderr_truncated,
        )
    }
}

struct CaptureStdout {
    capture: Arc<Mutex<StdioCapture>>,
    kind: StdioKind,
}

impl IsTerminal for CaptureStdout {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for CaptureStdout {
    fn async_stream(&self) -> Box<dyn tokio::io::AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }

    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(CaptureOutputStream {
            capture: self.capture.clone(),
            kind: self.kind,
        })
    }
}

struct CaptureOutputStream {
    capture: Arc<Mutex<StdioCapture>>,
    kind: StdioKind,
}

#[wasmtime_wasi::async_trait]
impl Pollable for CaptureOutputStream {
    async fn ready(&mut self) {}
}

#[wasmtime_wasi::async_trait]
impl OutputStream for CaptureOutputStream {
    fn write(&mut self, bytes: Bytes) -> Result<(), StreamError> {
        if let Ok(mut capture) = self.capture.lock() {
            capture.write(self.kind, &bytes);
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), StreamError> {
        Ok(())
    }

    fn check_write(&mut self) -> Result<usize, StreamError> {
        Ok(16 * 1024)
    }
}

/// A validated filesystem mount ready to be preopened into a guest.
pub(crate) struct ResolvedMount {
    pub(crate) guest: String,
    pub(crate) host: PathBuf,
    pub(crate) perms: FsPerms,
}

/// Per-store state shared by WASI and `wasi:http` host implementations.
pub(crate) struct HostState {
    pub(crate) wasi: WasiCtx,
    pub(crate) http: WasiHttpCtx,
    pub(crate) keyvalue: WasiKeyValueCtx,
    pub(crate) table: ResourceTable,
    pub(crate) limits: StoreLimits,
    pub(crate) config_vars: WasiConfigVariables,
    pub(crate) databases: Arc<DatabaseManager>,
    pub(crate) shared_kv: Arc<SiteKv>,
    pub(crate) request_cancel: CancellationToken,
    stdio: Arc<Mutex<StdioCapture>>,
}

impl HostState {
    /// Install a fresh cancellation token for the next request and return a clone.
    pub(crate) fn begin_request(&mut self) -> CancellationToken {
        let token = CancellationToken::new();
        self.request_cancel = token.clone();
        token
    }

    /// Clear the per-request stdout/stderr capture budget.
    pub(crate) fn reset_stdio(&mut self) {
        if let Ok(mut capture) = self.stdio.lock() {
            capture.reset();
        }
    }

    /// Emit captured guest stdout/stderr to tracing and reset the buffers.
    pub(crate) fn flush_stdio(&mut self, site_id: &str) {
        let (stdout, stderr, stdout_truncated, stderr_truncated) = match self.stdio.lock() {
            Ok(mut capture) => {
                let values = capture.take();
                capture.reset();
                values
            }
            Err(_) => return,
        };
        log_stream(site_id, "stdout", &stdout, stdout_truncated);
        log_stream(site_id, "stderr", &stderr, stderr_truncated);
    }
}

fn log_stream(site_id: &str, stream: &str, bytes: &[u8], truncated: bool) {
    if bytes.is_empty() && !truncated {
        return;
    }
    tracing::info!(
        site = %site_id,
        stream = stream,
        truncated = truncated,
        output = %String::from_utf8_lossy(bytes),
        "wasm guest stdio"
    );
}

/// Validate guest paths early (config already does this; defense in depth).
fn validate_guest_path(guest: &str) -> Result<(), WasmError> {
    if guest.is_empty()
        || !guest.starts_with('/')
        || guest.contains("..")
        || guest.contains('\\')
        || guest.contains('\0')
        || guest.chars().any(|c| c.is_control())
    {
        return Err(WasmError::Load(format!(
            "invalid wasm mount guest path {guest:?}"
        )));
    }
    let segments: Vec<&str> = guest.split('/').skip(1).collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty() || *s == ".") {
        return Err(WasmError::Load(format!(
            "invalid wasm mount guest path {guest:?}"
        )));
    }
    Ok(())
}

/// Require a non-empty relative path made solely of normal components.
fn validate_relative_mount_path(path: &Path) -> Result<(), WasmError> {
    let mut has_segment = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_segment = true,
            _ => {
                return Err(WasmError::Load(format!(
                    "wasm mount path {path:?} must be a relative path without . or .."
                )));
            }
        }
    }
    if !has_segment {
        return Err(WasmError::Load(format!(
            "wasm mount path {path:?} must not be empty"
        )));
    }
    Ok(())
}

fn canonicalize_dir(path: &Path, label: &str) -> Result<PathBuf, WasmError> {
    let canonical = std::fs::canonicalize(path).map_err(|err| {
        WasmError::Load(format!(
            "failed to resolve wasm {label} {}: {err}",
            path.display()
        ))
    })?;
    if !canonical.is_dir() {
        return Err(WasmError::Load(format!(
            "wasm {label} {} is not a directory",
            path.display()
        )));
    }
    Ok(canonical)
}

/// Create `relative` under the canonical `root` one component at a time,
/// refusing to traverse or create through any symbolic link. This keeps a
/// guest-created symlink inside a writable data directory from redirecting
/// mount directory creation outside the per-site data root.
fn create_confined_dir(root: &Path, relative: &Path) -> Result<PathBuf, WasmError> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(WasmError::Load(format!(
                "wasm data mount path {relative:?} must be a relative path without . or .."
            )));
        };
        current.push(segment);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(WasmError::Load(format!(
                        "wasm data mount path {relative:?} traverses a symbolic link"
                    )));
                }
                if !meta.is_dir() {
                    return Err(WasmError::Load(format!(
                        "wasm data mount path {relative:?} is not a directory"
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match std::fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(create_err) if create_err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(create_err) => {
                        return Err(WasmError::Load(format!(
                            "failed to create wasm data mount {}: {create_err}",
                            current.display()
                        )));
                    }
                }
                let meta = std::fs::symlink_metadata(&current).map_err(|err| {
                    WasmError::Load(format!(
                        "failed to inspect wasm data mount {}: {err}",
                        current.display()
                    ))
                })?;
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(WasmError::Load(format!(
                        "wasm data mount path {relative:?} is not a confined directory"
                    )));
                }
            }
            Err(err) => {
                return Err(WasmError::Load(format!(
                    "failed to inspect wasm data mount {}: {err}",
                    current.display()
                )));
            }
        }
    }
    let canonical = canonicalize_dir(&current, "data mount")?;
    if !canonical.starts_with(root) {
        return Err(WasmError::Load(format!(
            "wasm data mount path {relative:?} escapes data directory"
        )));
    }
    Ok(canonical)
}

/// Resolve and validate `[wasm.fs]` mounts against `site_dir` and `data_dir`.
pub(crate) fn resolve_mounts(config: &WasmConfig) -> Result<Vec<ResolvedMount>, WasmError> {
    if config.wasm.mounts.is_empty() {
        return Ok(Vec::new());
    }
    let site_root = canonicalize_dir(&config.site_dir, "site directory")?;
    let mut data_root: Option<PathBuf> = None;
    let mut seen_guests: HashSet<String> = HashSet::new();
    let mut resolved = Vec::with_capacity(config.wasm.mounts.len());

    for (index, mount) in config.wasm.mounts.iter().enumerate() {
        validate_guest_path(&mount.guest)?;
        if !seen_guests.insert(mount.guest.clone()) {
            return Err(WasmError::Load(format!(
                "duplicate wasm mount guest path {:?} at wasm.fs.mounts[{index}]",
                mount.guest
            )));
        }
        validate_relative_mount_path(&mount.path)?;
        match mount.source {
            WasmMountSource::Site => {
                if mount.writable {
                    return Err(WasmError::Load(format!(
                        "wasm site mount {:?} must be read-only",
                        mount.guest
                    )));
                }
                let candidate = site_root.join(&mount.path);
                let canonical = canonicalize_dir(&candidate, "site mount")?;
                if !canonical.starts_with(&site_root) {
                    return Err(WasmError::Load(format!(
                        "wasm site mount {:?} escapes site directory",
                        mount.guest
                    )));
                }
                resolved.push(ResolvedMount {
                    guest: mount.guest.clone(),
                    host: canonical,
                    perms: FsPerms::ReadOnly,
                });
            }
            WasmMountSource::Data => {
                let root = match &data_root {
                    Some(root) => root.clone(),
                    None => {
                        std::fs::create_dir_all(&config.data_dir).map_err(|err| {
                            WasmError::Load(format!(
                                "failed to create wasm data directory {}: {err}",
                                config.data_dir.display()
                            ))
                        })?;
                        let canonical = canonicalize_dir(&config.data_dir, "data directory")?;
                        data_root = Some(canonical.clone());
                        canonical
                    }
                };
                let canonical = create_confined_dir(&root, &mount.path)?;
                let perms = if mount.writable {
                    FsPerms::ReadWrite
                } else {
                    FsPerms::ReadOnly
                };
                resolved.push(ResolvedMount {
                    guest: mount.guest.clone(),
                    host: canonical,
                    perms,
                });
            }
        }
    }
    Ok(resolved)
}

/// Build the store state for a new component instance.
pub(crate) fn build_host_state(
    config: &WasmConfig,
    mounts: &[ResolvedMount],
    databases: Arc<DatabaseManager>,
    shared_kv: Arc<SiteKv>,
) -> Result<HostState, WasmError> {
    let max_memory = usize::try_from(config.wasm.max_memory_bytes).unwrap_or(usize::MAX);
    let limits = StoreLimitsBuilder::new()
        .memory_size(max_memory)
        .trap_on_grow_failure(true)
        .build();
    let stdio = Arc::new(Mutex::new(StdioCapture::default()));
    let config_vars: WasiConfigVariables = flatten_settings(&config.settings).into_iter().collect();
    Ok(HostState {
        wasi: build_wasi_ctx(config, mounts, stdio.clone())?,
        http: WasiHttpCtx::new(),
        keyvalue: WasiKeyValueCtxBuilder::new().build(),
        databases,
        shared_kv,
        request_cancel: CancellationToken::new(),
        table: ResourceTable::new(),
        limits,
        config_vars,
        stdio,
    })
}

/// Build the WASI context shared by all requests handled by one instance.
fn build_wasi_ctx(
    config: &WasmConfig,
    mounts: &[ResolvedMount],
    stdio: Arc<Mutex<StdioCapture>>,
) -> Result<WasiCtx, WasmError> {
    let mut builder = WasiCtxBuilder::new();
    // Standard WASI networking is open by default: no address/port/target
    // restrictions. Wasmtime 52 requires enabling each network capability in
    // addition to installing the permissive address check.
    builder.inherit_network();
    builder.allow_ip_name_lookup(true);
    builder.allow_tcp(true);
    builder.allow_udp(true);

    // Environment comes exclusively from `[wasm.env]`; host env is never
    // inherited. Args and stdin remain empty by default.
    for (key, value) in &config.wasm.env {
        builder.env(key, value);
    }

    // Capture stdout/stderr into tracing; expose them as non-terminals.
    builder.stdout(CaptureStdout {
        capture: stdio.clone(),
        kind: StdioKind::Stdout,
    });
    builder.stderr(CaptureStdout {
        capture: stdio,
        kind: StdioKind::Stderr,
    });

    for mount in mounts {
        builder
            .preopened_dir(&mount.host, &mount.guest, mount.perms)
            .map_err(|err| {
                WasmError::Load(format!(
                    "failed to preopen wasm mount {} at {}: {err:#}",
                    mount.host.display(),
                    mount.guest
                ))
            })?;
    }
    Ok(builder.build())
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for HostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: Default::default(),
        }
    }
}

/// Build a read-only `wasi:config/store` view from flattened `[settings]`.
pub(crate) fn config_view(state: &mut HostState) -> WasiConfig<'_> {
    WasiConfig::from(&state.config_vars)
}

/// Build an in-memory `wasi:keyvalue` view for this store instance.
pub(crate) fn keyvalue_view(state: &mut HostState) -> WasiKeyValue<'_> {
    let HostState {
        keyvalue, table, ..
    } = state;
    WasiKeyValue::new(keyvalue, table)
}

/// Build a 	essera:database view for this store instance.
pub(crate) fn database_view(state: &mut HostState) -> crate::database::DatabaseView<'_> {
    let HostState {
        databases,
        request_cancel,
        table,
        ..
    } = state;
    crate::database::DatabaseView::new(databases, request_cancel, table)
}

/// Build a tessera:shared-kv view bound to this site's namespace.
pub(crate) fn shared_kv_view(state: &mut HostState) -> crate::shared_kv::SharedKvView<'_> {
    crate::shared_kv::SharedKvView::new(&state.shared_kv)
}
