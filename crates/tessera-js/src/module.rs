//! CommonJS module loading and host-side require resolution.

use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, js_string};
use serde_json::Value as JsonValue;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Instant;
use tessera_proxy::ProxyTableBuilder;
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;
use turso::Value as SqlValue;

use crate::response::truncate_chars;
use crate::worker::WorkerEvent;
use crate::{JsDatabaseConfig, JsError};

pub(crate) const MAX_INFLIGHT_HTTP: usize = 64;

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
    pub(crate) database: Option<JsDatabaseConfig>,
    pub(crate) db_runtime: Option<Rc<Runtime>>,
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
    /// Event channel sender used by async operation tasks (HTTP completions).
    pub(crate) event_tx: mpsc::Sender<WorkerEvent>,
}

impl HostState {
    pub(crate) fn new(
        site_id: String,
        site_dir: PathBuf,
        phase: Phase,
        database: Option<JsDatabaseConfig>,
        proxy_builder: Rc<RefCell<Option<ProxyTableBuilder>>>,
        event_tx: mpsc::Sender<WorkerEvent>,
    ) -> Self {
        let db_runtime = database.as_ref().and_then(|_| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()
                .map(Rc::new)
        });
        Self {
            site_id,
            site_dir,
            phase: Cell::new(phase),
            route: RefCell::new(String::new()),
            database,
            db_runtime,
            proxy_builder,
            current_op: Cell::new(None),
            current_cancel: RefCell::new(None),
            op_tokens: RefCell::new(BTreeMap::new()),
            op_deadlines: RefCell::new(BTreeMap::new()),
            http_inflight: Cell::new(0),
            http_requests: RefCell::new(BTreeMap::new()),
            next_http_request_id: Cell::new(0),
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

    /// Preemptive shutdown: cancel every operation token and release all
    /// reserved HTTP slots without running any JS callbacks.
    pub(crate) fn cancel_all_ops(&self) {
        let tokens: Vec<CancellationToken> = std::mem::take(&mut *self.op_tokens.borrow_mut())
            .into_values()
            .collect();
        self.op_deadlines.borrow_mut().clear();
        self.http_requests.borrow_mut().clear();
        self.http_inflight.set(0);
        self.current_cancel.borrow_mut().take();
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

fn db_error(message: &'static str) -> boa_engine::JsError {
    boa_engine::JsNativeError::error()
        .with_message(message)
        .into()
}

fn db_call_context(context: &Context) -> JsResult<(JsDatabaseConfig, Rc<Runtime>)> {
    let Some(state) = context.get_data::<HostState>() else {
        return Err(db_error("database is not available"));
    };
    if state.phase.get() != Phase::Ready {
        return Err(db_error("database is only available after load"));
    }
    let database = state
        .database
        .clone()
        .ok_or_else(|| db_error("database is not configured"))?;
    let runtime = state
        .db_runtime
        .clone()
        .ok_or_else(|| db_error("failed to initialize database runtime"))?;
    Ok((database, runtime))
}

fn sqlite_path_from_dsn(dsn: &str) -> JsResult<String> {
    let trimmed = dsn.trim();
    let without_scheme = trimmed.strip_prefix("file:").unwrap_or(trimmed);
    let path_part = without_scheme.split('?').next().unwrap_or(without_scheme);
    let path_part = path_part.trim();
    if path_part.is_empty() {
        return Err(db_error("invalid database configuration"));
    }
    Ok(path_part.to_string())
}

fn database_path(config: &JsDatabaseConfig) -> JsResult<String> {
    if !config.driver.trim().eq_ignore_ascii_case("sqlite") {
        return Err(db_error("unsupported database driver"));
    }
    sqlite_path_from_dsn(&config.dsn)
}

fn is_valid_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn js_value_to_json(value: &JsValue, context: &mut Context) -> JsResult<JsonValue> {
    match value.to_json(context) {
        Ok(Some(value)) => Ok(value),
        Ok(None) | Err(_) => Err(db_error("unsupported database value")),
    }
}

fn json_to_sql_value(value: &JsonValue) -> JsResult<SqlValue> {
    match value {
        JsonValue::Null => Ok(SqlValue::Null),
        JsonValue::Bool(flag) => Ok(SqlValue::Integer(i64::from(*flag))),
        JsonValue::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Ok(SqlValue::Integer(integer))
            } else if let Some(float) = number.as_f64()
                && float.is_finite()
            {
                Ok(SqlValue::Real(float))
            } else {
                Err(db_error("unsupported database value"))
            }
        }
        JsonValue::String(text) => Ok(SqlValue::Text(text.clone())),
        JsonValue::Array(_) | JsonValue::Object(_) => Err(db_error("unsupported database value")),
    }
}

fn sql_args_from_js(value: Option<&JsValue>, context: &mut Context) -> JsResult<Vec<SqlValue>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let json = js_value_to_json(value, context)?;
    let JsonValue::Array(items) = json else {
        return Err(db_error("database arguments must be an array"));
    };
    items.iter().map(json_to_sql_value).collect()
}

fn table_arg(value: Option<&JsValue>) -> JsResult<String> {
    let Some(name) = value.and_then(JsValue::as_string) else {
        return Err(db_error("table name must be a string"));
    };
    let name = name.to_std_string_lossy();
    if !is_valid_identifier(&name) {
        return Err(db_error("invalid table name"));
    }
    Ok(name)
}

pub(crate) fn native_db_exec(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (database, runtime) = db_call_context(context)?;
    let Some(sql) = arg_string(args, 0) else {
        return Err(db_error("sql must be a string"));
    };
    if sql.trim().is_empty() {
        return Err(db_error("sql must not be empty"));
    }
    let params = sql_args_from_js(args.get(1), context)?;
    let path = database_path(&database)?;
    runtime.block_on(async move {
        let db = turso::Builder::new_local(&path)
            .build()
            .await
            .map_err(|_| db_error("failed to open database"))?;
        let connection = db
            .connect()
            .map_err(|_| db_error("failed to open database"))?;
        if params.is_empty() {
            connection
                .execute_batch(&sql)
                .await
                .map_err(|_| db_error("database operation failed"))?;
        } else {
            connection
                .execute(&sql, params)
                .await
                .map_err(|_| db_error("database operation failed"))?;
        }
        Ok::<(), boa_engine::JsError>(())
    })?;
    Ok(JsValue::undefined())
}

pub(crate) fn native_db_create(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (database, runtime) = db_call_context(context)?;
    let table = table_arg(args.first())?;
    let Some(rows_value) = args.get(1) else {
        return Err(db_error("rows must be an object or array"));
    };
    let rows_json = js_value_to_json(rows_value, context)?;
    let mut raw_rows: Vec<&serde_json::Map<String, JsonValue>> = Vec::new();
    match &rows_json {
        JsonValue::Object(row) => raw_rows.push(row),
        JsonValue::Array(items) => {
            if items.is_empty() {
                return Err(db_error("rows must not be empty"));
            }
            for item in items {
                match item {
                    JsonValue::Object(row) => raw_rows.push(row),
                    _ => return Err(db_error("row must be an object")),
                }
            }
        }
        _ => return Err(db_error("rows must be an object or array")),
    }

    let mut statements: Vec<(String, Vec<SqlValue>)> = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        if row.is_empty() {
            return Err(db_error("row must not be empty"));
        }
        let mut columns = Vec::with_capacity(row.len());
        let mut values = Vec::with_capacity(row.len());
        for (column, value) in row {
            if !is_valid_identifier(column) {
                return Err(db_error("invalid column name"));
            }
            columns.push(column.as_str());
            values.push(json_to_sql_value(value)?);
        }
        let column_sql = columns
            .iter()
            .map(|column| format!("\"{column}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = vec!["?"; columns.len()].join(", ");
        statements.push((
            format!("INSERT INTO \"{table}\" ({column_sql}) VALUES ({placeholders})"),
            values,
        ));
    }

    let path = database_path(&database)?;
    runtime.block_on(async move {
        let db = turso::Builder::new_local(&path)
            .build()
            .await
            .map_err(|_| db_error("failed to open database"))?;
        let connection = db
            .connect()
            .map_err(|_| db_error("failed to open database"))?;
        for (sql, values) in statements {
            connection
                .execute(&sql, values)
                .await
                .map_err(|_| db_error("database operation failed"))?;
        }
        Ok::<(), boa_engine::JsError>(())
    })?;
    Ok(JsValue::undefined())
}

pub(crate) fn native_db_delete(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let (database, runtime) = db_call_context(context)?;
    let table = table_arg(args.first())?;
    let Some(clauses_value) = args.get(1) else {
        return Err(db_error("where clauses must be an array"));
    };
    let clauses_json = js_value_to_json(clauses_value, context)?;
    let JsonValue::Array(clause_items) = clauses_json else {
        return Err(db_error("where clauses must be an array"));
    };
    let mut clauses = Vec::with_capacity(clause_items.len());
    for item in &clause_items {
        let Some(clause) = item.as_str() else {
            return Err(db_error("where clause must be a string"));
        };
        if clause.trim().is_empty() {
            return Err(db_error("where clause must not be empty"));
        }
        clauses.push(clause);
    }
    let params = sql_args_from_js(args.get(2), context)?;

    let mut sql = format!("DELETE FROM \"{table}\"");
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
    let path = database_path(&database)?;
    runtime.block_on(async move {
        let db = turso::Builder::new_local(&path)
            .build()
            .await
            .map_err(|_| db_error("failed to open database"))?;
        let connection = db
            .connect()
            .map_err(|_| db_error("failed to open database"))?;
        connection
            .execute(&sql, params)
            .await
            .map_err(|_| db_error("database operation failed"))?;
        Ok::<(), boa_engine::JsError>(())
    })?;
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
        js_string!("__tessera_native_db_exec"),
        2,
        NativeFunction::from_fn_ptr(native_db_exec),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_native_db_create"),
        2,
        NativeFunction::from_fn_ptr(native_db_create),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_native_db_delete"),
        3,
        NativeFunction::from_fn_ptr(native_db_delete),
    )?;
    context.register_global_builtin_callable(
        js_string!("__tessera_native_proxy"),
        2,
        NativeFunction::from_fn_ptr(native_proxy),
    )?;
    Ok(())
}
