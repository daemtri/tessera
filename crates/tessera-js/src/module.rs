//! CommonJS module loading and host-side require resolution.

use boa_engine::{Context, JsResult, JsString, JsValue, NativeFunction, js_string};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};

use crate::JsError;
use crate::response::truncate_chars;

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
}

impl HostState {
    pub(crate) fn new(site_id: String, site_dir: PathBuf, phase: Phase) -> Self {
        Self {
            site_id,
            site_dir,
            phase: Cell::new(phase),
            route: RefCell::new(String::new()),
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
    Ok(())
}
