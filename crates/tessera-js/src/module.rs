//! CommonJS module loading and host-side require resolution.

use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, js_string};
use serde_json::Value as JsonValue;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Instant;
use tessera_db::DatabaseManager;
use tessera_proxy::ProxyTableBuilder;
use tokio_util::sync::CancellationToken;
use crate::response::truncate_chars;
use crate::sites::SitesCapability;
use crate::worker::WorkerEvent;
use crate::JsError;

pub(crate) const MAX_INFLIGHT_HTTP: usize = 64;
pub(crate) const MAX_INFLIGHT_DB: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Loading,
    Ready,
}

pub(crate) struct HostState {
    pub(crate) site_id: String,
    pub(crate) site_dir: PathBuf,
    pub(crate) phase: Cell<Phase>,
    pub(crate) route: RefCell<String>,
    pub(crate) db: Option<Arc<DatabaseManager>>,
    pub(crate) sites: Option<Arc<dyn SitesCapability>>,
    pub(crate) proxy_builder: Rc<RefCell<Option<ProxyTableBuilder>>>,
    pub(crate) current_op: Cell<Option<u64>>,
    /// Cancellation token of `current_op`, synchronized by the single
    /// `set_host_current_op` writer in `context.rs`.
    pub(crate) current_cancel: RefCell<Option<CancellationToken>>,
    /// Per-operation cancellation tokens and deadlines, removed on abandon.
    pub(crate) op_tokens: RefCell<BTreeMap<u64, CancellationToken>>,
    pub(crate) op_deadlines: RefCell<BTreeMap<u64, Instant>>,
    /// Count of in-flight HTTP requests for this site (max 64).
    pub(crate) http_inflight: Cell<usize>,
    /// Pending HTTP request ids owned by each active operation.
    pub(crate) http_requests: RefCell<BTreeMap<u64, BTreeSet<u64>>>,
    pub(crate) next_http_request_id: Cell<u64>,
    /// Count of in-flight database requests for this site (max 64).
    pub(crate) db_inflight: Cell<usize>,
    /// Pending database request ids owned by each active operation.
    pub(crate) db_requests: RefCell<BTreeMap<u64, BTreeSet<u64>>>,
    /// Active transaction ids owned by each operation (for nested checks).
    pub(crate) op_transactions: RefCell<BTreeMap<u64, BTreeSet<u64>>>,
    /// Owning operation for each active transaction id.
    pub(crate) tx_owners: RefCell<BTreeMap<u64, u64>>,
    /// Event channel sender used by async operation tasks (HTTP/DB completions).
    pub(crate) event_tx: mpsc::Sender<WorkerEvent>,
}

impl HostState {
    pub(crate) fn new(
        site_id: String,
        site_dir: PathBuf,
        phase: Phase,
        db: Option<Arc<DatabaseManager>>,
        sites: Option<Arc<dyn SitesCapability>>,
        proxy_builder: Rc<RefCell<Option<ProxyTableBuilder>>>,
        event_tx: mpsc::Sender<WorkerEvent>,
    ) -> Self {
        Self {
            site_id,
            site_dir,
            phase: Cell::new(phase),
            route: RefCell::new(String::new()),
            db,
            sites,
            proxy_builder,
            current_op: Cell::new(None),
            current_cancel: RefCell::new(None),
            op_tokens: RefCell::new(BTreeMap::new()),
            op_deadlines: RefCell::new(BTreeMap::new()),
            http_inflight: Cell::new(0),
            http_requests: RefCell::new(BTreeMap::new()),
            next_http_request_id: Cell::new(0),
            db_inflight: Cell::new(0),
            db_requests: RefCell::new(BTreeMap::new()),
            op_transactions: RefCell::new(BTreeMap::new()),
            tx_owners: RefCell::new(BTreeMap::new()),
            event_tx,
        }
    }

    pub(crate) fn register_op(&self, op_id: u64, deadline: Instant) {
        self.op_tokens
            .borrow_mut()
            .insert(op_id, CancellationToken::new());
        self.op_deadlines.borrow_mut().insert(op_id, deadline);
    }

    pub(crate) fn take_op_token(&self, op_id: u64) -> Option<CancellationToken> {
        self.op_deadlines.borrow_mut().remove(&op_id);
        self.op_tokens.borrow_mut().remove(&op_id)
    }

    pub(crate) fn next_http_request_id(&self) -> u64 {
        let current = self.next_http_request_id.get();
        let next = current.wrapping_add(1);
        let next = if next == 0 { 1 } else { next };
        self.next_http_request_id.set(next);
        next
    }

    pub(crate) fn try_reserve_http(&self, op_id: u64, request_id: u64) -> bool {
        if self.http_inflight.get() >= MAX_INFLIGHT_HTTP {
            return false;
        }
        self.http_inflight.set(self.http_inflight.get() + 1);
        self.http_requests
            .borrow_mut()
            .entry(op_id)
            .or_default()
            .insert(request_id);
        true
    }

    pub(crate) fn release_http_request(&self, op_id: u64, request_id: u64) -> bool {
        let removed = {
            let mut requests = self.http_requests.borrow_mut();
            requests
                .get_mut(&op_id)
                .map(|ids| ids.remove(&request_id))
                .unwrap_or(false)
        };
        if removed {
            self.http_inflight
                .set(self.http_inflight.get().saturating_sub(1));
        }
        removed
    }

    pub(crate) fn release_op_http(&self, op_id: u64) -> usize {
        let count = self
            .http_requests
            .borrow_mut()
            .remove(&op_id)
            .map(|ids| ids.len())
            .unwrap_or(0);
        if count > 0 {
            self.http_inflight
                .set(self.http_inflight.get().saturating_sub(count));
        }
        count
    }

    pub(crate) fn try_reserve_db(&self, op_id: u64, request_id: u64) -> bool {
        if self.db_inflight.get() >= MAX_INFLIGHT_DB {
            return false;
        }
        {
            let requests = self.db_requests.borrow();
            if requests
                .values()
                .any(|ids| ids.contains(&request_id))
            {
                return false;
            }
        }
        self.db_inflight.set(self.db_inflight.get() + 1);
        self.db_requests
            .borrow_mut()
            .entry(op_id)
            .or_default()
            .insert(request_id);
        true
    }

    pub(crate) fn release_db_request(&self, op_id: u64, request_id: u64) -> bool {
        let removed = {
            let mut requests = self.db_requests.borrow_mut();
            let removed = requests
                .get_mut(&op_id)
                .map(|ids| ids.remove(&request_id))
                .unwrap_or(false);
            if removed && requests.get(&op_id).is_some_and(BTreeSet::is_empty) {
                requests.remove(&op_id);
            }
            removed
        };
        if removed {
            self.db_inflight
                .set(self.db_inflight.get().saturating_sub(1));
        }
        removed
    }

    pub(crate) fn release_op_db(&self, op_id: u64) -> Vec<u64> {
        let ids: Vec<u64> = self
            .db_requests
            .borrow_mut()
            .remove(&op_id)
            .map(|ids| ids.into_iter().collect())
            .unwrap_or_default();
        if !ids.is_empty() {
            self.db_inflight
                .set(self.db_inflight.get().saturating_sub(ids.len()));
        }
        ids
    }

    pub(crate) fn track_transaction(&self, op_id: u64, tx_id: u64) {
        self.op_transactions
            .borrow_mut()
            .entry(op_id)
            .or_default()
            .insert(tx_id);
        self.tx_owners.borrow_mut().insert(tx_id, op_id);
    }

    pub(crate) fn untrack_transaction(&self, tx_id: u64) -> Option<u64> {
        let owner = self.tx_owners.borrow_mut().remove(&tx_id)?;
        let mut transactions = self.op_transactions.borrow_mut();
        if let Some(ids) = transactions.get_mut(&owner) {
            ids.remove(&tx_id);
            if ids.is_empty() {
                transactions.remove(&owner);
            }
        }
        Some(owner)
    }

    pub(crate) fn transaction_owned_by(&self, tx_id: u64, op_id: u64) -> bool {
        self.tx_owners.borrow().get(&tx_id).copied() == Some(op_id)
    }

    pub(crate) fn has_active_transaction(&self, op_id: u64) -> bool {
        self.op_transactions
            .borrow()
            .get(&op_id)
            .is_some_and(|ids| !ids.is_empty())
    }

    pub(crate) fn cancel_operation_transactions(&self, op_id: u64) {
        let tx_ids = self
            .op_transactions
            .borrow_mut()
            .remove(&op_id)
            .unwrap_or_default();
        {
            let mut owners = self.tx_owners.borrow_mut();
            for tx_id in &tx_ids {
                owners.remove(tx_id);
            }
        }
        if let Some(db) = &self.db {
            db.cancel_operation_transactions(op_id);
        }
    }

    /// Preemptive shutdown: cancel every operation token and release all
    /// reserved HTTP/DB slots without running any JS callbacks.
    pub(crate) fn cancel_all_ops(&self) {
        let tokens: Vec<CancellationToken> = std::mem::take(&mut *self.op_tokens.borrow_mut())
            .into_values()
            .collect();
        self.op_deadlines.borrow_mut().clear();
        self.http_requests.borrow_mut().clear();
        self.http_inflight.set(0);
        self.db_requests.borrow_mut().clear();
        self.db_inflight.set(0);
        self.op_transactions.borrow_mut().clear();
        self.tx_owners.borrow_mut().clear();
        self.current_cancel.borrow_mut().take();
        if let Some(db) = &self.db {
            db.cancel_all_transactions();
        }
        for token in tokens {
            token.cancel();
        }
    }
}

/// Canonicalize the site directory, locate `index.js`, and read its source.
pub(crate) fn load_entry(site_dir: &Path) -> Result<(PathBuf, PathBuf, String), JsError> {
    let root = fs::canonicalize(site_dir)
        .map_err(|err| JsError::Io(format!("failed to resolve site directory: {err}")))?;
    if !root.is_dir() {
        return Err(JsError::Io("site directory is not a directory".to_string()));
    }
    let index_path = root.join("index.js");
    if !index_path.is_file() {
        return Err(JsError::Io("site entry index.js not found".to_string()));
    }
    let entry = fs::canonicalize(&index_path)
        .map_err(|err| JsError::Io(format!("failed to resolve index.js: {err}")))?;
    if !entry.starts_with(&root) {
        return Err(JsError::Load(
            "site entry escapes the site root".to_string(),
        ));
    }
    let source = fs::read_to_string(&entry)
        .map_err(|err| JsError::Io(format!("failed to read index.js: {err}")))?;
    Ok((root, entry, source))
}

pub(crate) fn path_to_string(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| "module path is not valid UTF-8".to_string())
}

fn resolve_module(root: &Path, base_dir: &Path, spec: &str) -> Result<(PathBuf, String), String> {
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return Err("require only supports relative ./ and ../ paths".to_string());
    }
    if spec.contains('\\') || spec.contains('\0') || spec.contains('?') || spec.contains('#') {
        return Err("invalid require path".to_string());
    }
    let last = spec.rsplit('/').next().unwrap_or(spec);
    if let Some(dot) = last.rfind('.')
        && dot > 0
        && &last[dot + 1..] != "js"
    {
        return Err("require only supports .js modules".to_string());
    }
    if !base_dir.starts_with(root) {
        return Err("module base directory escapes site root".to_string());
    }

    let candidates = if spec.ends_with(".js") {
        vec![base_dir.join(spec)]
    } else {
        vec![
            base_dir.join(format!("{spec}.js")),
            base_dir.join(spec).join("index.js"),
        ]
    };

    let mut escaped = false;
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        let canonical = fs::canonicalize(&candidate)
            .map_err(|err| format!("failed to resolve module: {err}"))?;
        if !canonical.starts_with(root) {
            escaped = true;
            continue;
        }
        if !canonical.is_file() {
            continue;
        }
        let source = fs::read_to_string(&canonical)
            .map_err(|err| format!("failed to read module: {err}"))?;
        return Ok((canonical, source));
    }
    if escaped {
        Err("module path escapes site root".to_string())
    } else {
        Err(format!("module not found: {spec}"))
    }
}

fn arg_string(args: &[JsValue], index: usize) -> Option<String> {
    args.get(index)
        .and_then(JsValue::as_string)
        .map(|value| value.to_std_string_lossy())
}

pub(crate) fn native_resolve_module(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(base_dir_arg) = arg_string(args, 0) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("module base directory must be a string")
            .into());
    };
    let Some(spec) = arg_string(args, 1) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("module path must be a string")
            .into());
    };

    let Some(state) = context.get_data::<HostState>() else {
        return Err(boa_engine::JsNativeError::error()
            .with_message("module loader is not initialized")
            .into());
    };
    if state.phase.get() != Phase::Loading {
        return Err(boa_engine::JsNativeError::error()
            .with_message("require is only available during load")
            .into());
    }
    let root = state.site_dir.clone();

    let base_dir = PathBuf::from(base_dir_arg);
    if !base_dir.starts_with(&root) {
        return Err(boa_engine::JsNativeError::error()
            .with_message("module base directory escapes site root")
            .into());
    }
    let (path, source) = resolve_module(&root, &base_dir, &spec)
        .map_err(|message| boa_engine::JsNativeError::error().with_message(message))?;
    if crate::esm::is_esm_source(&source, context) {
        return Err(boa_engine::JsNativeError::error()
            .with_message(format!(
                "require cannot load ES module: {spec} (use import instead)"
            ))
            .into());
    }
    let dir = path
        .parent()
        .ok_or_else(|| {
            boa_engine::JsNativeError::error().with_message("module has no parent directory")
        })?
        .to_path_buf();
    let path_string = path_to_string(&path)
        .map_err(|message| boa_engine::JsNativeError::error().with_message(message))?;
    let dir_string = path_to_string(&dir)
        .map_err(|message| boa_engine::JsNativeError::error().with_message(message))?;
    let payload = serde_json::json!({
        "path": path_string,
        "dir": dir_string,
        "source": source,
    });
    Ok(JsValue::from(JsString::from(payload.to_string())))
}

pub(crate) fn native_load_builtin(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(name) = arg_string(args, 0) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("builtin module name must be a string")
            .into());
    };
    crate::builtins::load(&name, context)
}

pub(crate) fn native_log(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let level = arg_string(args, 0).unwrap_or_default();
    let message = arg_string(args, 1).unwrap_or_default();
    let message = truncate_chars(&message, 512);

    let (site, phase, route) = match context.get_data::<HostState>() {
        Some(state) => {
            let phase = match state.phase.get() {
                Phase::Loading => "load",
                Phase::Ready => "request",
            };
            let route = state.route.borrow().clone();
            (state.site_id.clone(), phase, route)
        }
        None => ("unknown".to_string(), "unknown", String::new()),
    };

    match level.as_str() {
        "warn" => {
            tracing::warn!(site = %site, phase = phase, route = %route, "js console: {message}")
        }
        "error" => {
            tracing::error!(site = %site, phase = phase, route = %route, "js console: {message}")
        }
        _ => {
            tracing::info!(site = %site, phase = phase, route = %route, "js console: {message}")
        }
    }
    Ok(JsValue::undefined())
}

pub(crate) fn native_proxy(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let Some(pattern) = arg_string(args, 0) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("app.proxy 需要 pattern 与配置对象")
            .into());
    };
    let Some(raw) = arg_string(args, 1) else {
        return Err(boa_engine::JsNativeError::typ()
            .with_message("app.proxy 需要 pattern 与配置对象")
            .into());
    };
    let Some(state) = context.get_data::<HostState>() else {
        return Err(boa_engine::JsNativeError::error()
            .with_message("proxy registration is not initialized")
            .into());
    };
    if state.phase.get() != Phase::Loading {
        return Err(boa_engine::JsNativeError::error()
            .with_message("代理规则必须在加载阶段注册")
            .into());
    }
    let value: JsonValue = serde_json::from_str(&raw).map_err(|_| {
        boa_engine::JsNativeError::error().with_message("app.proxy 配置无法解析")
    })?;
    let result = {
        let mut slot = state.proxy_builder.borrow_mut();
        let builder = slot.as_mut().ok_or_else(|| {
            boa_engine::JsNativeError::error().with_message("代理表已关闭")
        })?;
        builder.register(&pattern, value).map_err(|err| {
            boa_engine::JsNativeError::error().with_message(err.to_string())
        })
    };
    result?;
    Ok(JsValue::undefined())
}

pub(crate) fn install_natives(context: &mut Context) -> JsResult<()> {
    context.register_global_builtin_callable(
        js_string!("__tessera_native_log"),
        2,
        NativeFunction::from_fn_ptr(native_log),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_native_resolve_module"),
        2,
        NativeFunction::from_fn_ptr(native_resolve_module),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_load_builtin"),
        1,
        NativeFunction::from_fn_ptr(native_load_builtin),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_db_start"),
        2,
        NativeFunction::from_fn_ptr(crate::db::bridge::native_db_start),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_native_proxy"),
        2,
        NativeFunction::from_fn_ptr(native_proxy),
    )?;
    Ok(())
}
