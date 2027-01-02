//! Frontend (SPA / isomorphic SSR) pipeline for JavaScript sites.
//!
//! A site may provide a `frontend/` directory containing native ESM modules
//! whose entry (`frontend/index.js`) default-exports a root component. The
//! sources are validated at load time, served unchanged (with an import map
//! for the built-in `"tessera"` runtime) under a versioned asset prefix, and
//! evaluated in Boa for server-side rendering via `ctx.page`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;

use boa_engine::builtins::promise::PromiseState;
use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer};
use boa_engine::{Context, JsError, JsNativeError, JsResult, Module, Source, js_string};
use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use tessera_runtime::{RuntimeRequest, RuntimeResponse};

pub(crate) const RUNTIME_SOURCE: &str = include_str!("frontend/runtime.js");
pub(crate) const BOOT_SOURCE: &str = r#"import App from "./src/index.js";
import { start } from "tessera";
start(App);
"#;
pub(crate) const FRONTEND_ASSET_PREFIX: &str = "/_tessera/frontend/";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrontendError {
    #[error("frontend syntax error: {0}")]
    Syntax(String),
    #[error("frontend load error: {0}")]
    Load(String),
    #[error("frontend io error: {0}")]
    Io(String),
}

impl From<FrontendError> for crate::JsError {
    fn from(err: FrontendError) -> Self {
        match err {
            FrontendError::Syntax(message) => {
                crate::JsError::Syntax(format!("frontend: {message}"))
            }
            FrontendError::Load(message) => crate::JsError::Load(format!("frontend: {message}")),
            FrontendError::Io(message) => crate::JsError::Io(format!("frontend: {message}")),
        }
    }
}

/// Validated and content-hashed frontend module set.
pub struct FrontendBundle {
    version: String,
    modules: BTreeMap<String, String>,
    style: Option<String>,
}

impl std::fmt::Debug for FrontendBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrontendBundle")
            .field("version", &self.version)
            .field("modules", &self.modules.keys().collect::<Vec<_>>())
            .field("has_style", &self.style.is_some())
            .finish()
    }
}

impl FrontendBundle {
    /// Load and validate `frontend/` under `site_dir`. Returns `None` when the
    /// site has no `frontend` directory.
    pub(crate) fn load(site_dir: &Path) -> Result<Option<Self>, FrontendError> {
        let frontend_dir = site_dir.join("frontend");
        let meta = match std::fs::symlink_metadata(&frontend_dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(FrontendError::Io(format!(
                    "failed to inspect frontend directory: {err}"
                )));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(FrontendError::Load(
                "frontend directory must not be a symlink".to_string(),
            ));
        }
        if !meta.is_dir() {
            return Err(FrontendError::Load(
                "frontend must be a directory".to_string(),
            ));
        }

        let mut modules = BTreeMap::new();
        collect_modules(&frontend_dir, &frontend_dir, &mut modules)?;
        if !modules.contains_key("index.js") {
            return Err(FrontendError::Load(
                "frontend/index.js not found".to_string(),
            ));
        }

        let style = load_optional_style(&frontend_dir)?;

        let mut parser_context =
            boa_engine::context::ContextBuilder::new()
                .build()
                .map_err(|err| {
                    FrontendError::Load(format!("failed to create parser context: {err}"))
                })?;
        for (key, source) in &modules {
            Module::parse(
                Source::from_bytes(source.as_bytes()).with_path(Path::new(key)),
                None,
                &mut parser_context,
            )
            .map_err(|err| FrontendError::Syntax(format!("{key}: {err}")))?;
        }

        let mut hasher = Sha256::new();
        hasher.update(b"tessera-frontend-v1\0");
        update_hash_part(&mut hasher, b"runtime", RUNTIME_SOURCE.as_bytes());
        update_hash_part(&mut hasher, b"boot", BOOT_SOURCE.as_bytes());
        for (key, source) in &modules {
            update_hash_part(&mut hasher, key.as_bytes(), source.as_bytes());
        }
        if let Some(style) = &style {
            update_hash_part(&mut hasher, b"<style>", style.as_bytes());
        }
        let digest = hasher.finalize();
        let mut version = String::with_capacity(16);
        for byte in digest.iter().take(8) {
            let _ = write!(&mut version, "{byte:02x}");
        }

        Ok(Some(Self {
            version,
            modules,
            style,
        }))
    }

    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    pub(crate) fn loader(&self) -> Rc<FrontendLoader> {
        Rc::new(FrontendLoader::new(self.modules.clone()))
    }

    /// Serve `/_tessera/frontend/...` requests. Returns `None` only when the
    /// request path is outside the reserved frontend asset prefix.
    pub(crate) fn serve_asset(&self, req: &RuntimeRequest) -> Option<RuntimeResponse> {
        let path = req.uri.path();
        if !path.starts_with(FRONTEND_ASSET_PREFIX) {
            return None;
        }
        let is_head = req.method == Method::HEAD;
        if req.method != Method::GET && !is_head {
            let mut headers = HeaderMap::new();
            headers.insert(
                HeaderName::from_static("allow"),
                HeaderValue::from_static("GET, HEAD"),
            );
            headers.insert(
                HeaderName::from_static("content-type"),
                HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            headers.insert(
                HeaderName::from_static("cache-control"),
                HeaderValue::from_static("no-store"),
            );
            return Some(RuntimeResponse {
                status: StatusCode::METHOD_NOT_ALLOWED,
                headers,
                body: Bytes::from_static(b"Method Not Allowed"),
            });
        }

        let rest = &path[FRONTEND_ASSET_PREFIX.len()..];
        let Some((version, tail)) = rest.split_once('/') else {
            return Some(asset_not_found());
        };
        if version != self.version {
            return Some(asset_not_found());
        }

        let mut content_type = "text/javascript; charset=utf-8";
        let body: Option<&[u8]> = if tail == "runtime.js" {
            Some(RUNTIME_SOURCE.as_bytes())
        } else if tail == "boot.js" {
            Some(BOOT_SOURCE.as_bytes())
        } else if tail == "style.css" {
            content_type = "text/css; charset=utf-8";
            self.style.as_ref().map(|style| style.as_bytes())
        } else if let Some(encoded) = tail.strip_prefix("src/") {
            match percent_decode_str(encoded).decode_utf8() {
                Ok(decoded) => {
                    let decoded = decoded.into_owned();
                    if is_safe_module_path(&decoded) {
                        self.modules.get(&decoded).map(|source| source.as_bytes())
                    } else {
                        None
                    }
                }
                Err(_) => None,
            }
        } else {
            None
        };

        let Some(body) = body else {
            return Some(asset_not_found());
        };

        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(content_type) {
            headers.insert(HeaderName::from_static("content-type"), value);
        }
        headers.insert(
            HeaderName::from_static("cache-control"),
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
        if let Ok(value) = HeaderValue::from_str(&body.len().to_string()) {
            headers.insert(HeaderName::from_static("content-length"), value);
        }
        Some(RuntimeResponse {
            status: StatusCode::OK,
            headers,
            body: if is_head {
                Bytes::new()
            } else {
                Bytes::copy_from_slice(body)
            },
        })
    }
}

fn load_optional_style(frontend_dir: &Path) -> Result<Option<String>, FrontendError> {
    let path = frontend_dir.join("index.css");
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(FrontendError::Io(format!(
                "failed to inspect frontend/index.css: {err}"
            )));
        }
    };
    if meta.file_type().is_symlink() {
        return Err(FrontendError::Load(
            "frontend files must not be symlinks: index.css".to_string(),
        ));
    }
    if !meta.is_file() {
        return Err(FrontendError::Load(
            "frontend/index.css must be a regular file".to_string(),
        ));
    }
    let source = std::fs::read_to_string(&path)
        .map_err(|err| FrontendError::Io(format!("failed to read frontend/index.css: {err}")))?;
    Ok(Some(source))
}

fn update_hash_part(hasher: &mut Sha256, label: &[u8], content: &[u8]) {
    hasher.update((label.len() as u64).to_le_bytes());
    hasher.update(label);
    hasher.update((content.len() as u64).to_le_bytes());
    hasher.update(content);
}

fn is_safe_module_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn collect_modules(
    root: &Path,
    dir: &Path,
    modules: &mut BTreeMap<String, String>,
) -> Result<(), FrontendError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|err| FrontendError::Io(format!("failed to read frontend directory: {err}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| FrontendError::Io(format!("failed to read frontend entry: {err}")))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            return Err(FrontendError::Load(
                "frontend path is not valid UTF-8".to_string(),
            ));
        };
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|_| FrontendError::Load("frontend path escapes directory".to_string()))?;
        let label = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let file_type = entry.file_type().map_err(|err| {
            FrontendError::Io(format!("failed to inspect frontend entry {label}: {err}"))
        })?;
        if file_type.is_symlink() {
            return Err(FrontendError::Load(format!(
                "frontend files must not be symlinks: {label}"
            )));
        }
        if file_type.is_dir() {
            collect_modules(root, &path, modules)?;
        } else if file_type.is_file() {
            if path.extension().and_then(|ext| ext.to_str()) == Some("js") {
                let source = std::fs::read_to_string(&path).map_err(|err| {
                    FrontendError::Io(format!("failed to read frontend file {label}: {err}"))
                })?;
                modules.insert(label, source);
            }
        } else {
            return Err(FrontendError::Load(format!(
                "unsupported frontend entry type: {label}"
            )));
        }
    }
    Ok(())
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn escape_json_for_script(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

/// Compose the full HTML shell for a `ctx.page` response.
pub(crate) fn render_page_shell(
    base_url: &str,
    frontend: &FrontendBundle,
    page: &crate::response::PagePayload,
) -> String {
    let version = frontend.version();
    let base = base_url.trim_end_matches('/');
    let asset_prefix = if base.is_empty() {
        format!("/_tessera/frontend/{version}")
    } else {
        format!("{base}/_tessera/frontend/{version}")
    };
    let runtime_url = format!("{asset_prefix}/runtime.js");
    let boot_url = format!("{asset_prefix}/boot.js");
    let base_path = url::Url::parse(base_url)
        .map(|parsed| parsed.path().trim_end_matches('/').to_string())
        .unwrap_or_default();
    let data = serde_json::json!({
        "mode": page.mode,
        "props": page.props,
        "state": page.state,
        "basePath": base_path,
    });
    let data_json = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_string());
    let data_json = escape_json_for_script(&data_json);
    let runtime_url_json =
        serde_json::to_string(&runtime_url).unwrap_or_else(|_| "\"\"".to_string());
    let runtime_url_json = escape_json_for_script(&runtime_url_json);
    let title = escape_html(page.title.as_deref().unwrap_or(""));
    let lang = escape_html(page.lang.as_deref().unwrap_or("zh-CN"));
    let app_html = if page.mode == "ssr" {
        page.html.as_str()
    } else {
        ""
    };
    let boot_url_attr = escape_html(&boot_url);
    let favicon_link = match page.favicon.as_deref() {
        Some(href) if !href.is_empty() => {
            format!("<link rel=\"icon\" href=\"{}\">\n", escape_html(href))
        }
        _ => String::new(),
    };
    let style_link = if frontend.style.is_some() {
        let style_url = escape_html(&format!("{asset_prefix}/style.css"));
        format!("<link rel=\"stylesheet\" href=\"{style_url}\">\n")
    } else {
        String::new()
    };
    format!(
        "<!doctype html>\n<html lang=\"{lang}\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{title}</title>\n{favicon_link}{style_link}<script type=\"importmap\">{{\"imports\":{{\"tessera\":{runtime_url_json}}}}}</script>\n</head>\n<body>\n<div id=\"app\">{app_html}</div>\n<script id=\"__tessera_data__\" type=\"application/json\">{data_json}</script>\n<script type=\"module\" src=\"{boot_url_attr}\"></script>\n</body>\n</html>\n"
    )
}

fn asset_not_found() -> RuntimeResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("content-type"),
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("no-store"),
    );
    RuntimeResponse {
        status: StatusCode::NOT_FOUND,
        headers,
        body: Bytes::from_static(b"Not Found"),
    }
}

/// Module loader for the built-in frontend module graph.
pub(crate) struct FrontendLoader {
    modules: BTreeMap<String, String>,
    cache: RefCell<HashMap<String, Module>>,
}

impl FrontendLoader {
    fn new(mut modules: BTreeMap<String, String>) -> Self {
        modules.insert("tessera".to_string(), RUNTIME_SOURCE.to_string());
        Self {
            modules,
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub(crate) fn parse_module(&self, key: &str, context: &mut Context) -> JsResult<Module> {
        if let Some(module) = self.cache.borrow().get(key) {
            return Ok(module.clone());
        }
        let Some(source) = self.modules.get(key) else {
            return Err(JsNativeError::typ()
                .with_message(format!("frontend module not found: {key}"))
                .into());
        };
        let module = Module::parse(
            Source::from_bytes(source.as_bytes()).with_path(Path::new(key)),
            None,
            context,
        )
        .map_err(|err| {
            JsError::from(
                JsNativeError::syntax().with_message(format!("frontend module `{key}`: {err}")),
            )
        })?;
        self.cache
            .borrow_mut()
            .insert(key.to_string(), module.clone());
        Ok(module)
    }

    pub(crate) fn insert_module(&self, key: &str, module: Module) {
        self.cache.borrow_mut().insert(key.to_string(), module);
    }

    pub(crate) fn load_sync(
        &self,
        referrer: &Referrer,
        request: &ModuleRequest,
        context: &mut Context,
    ) -> JsResult<Module> {
        let spec = request.specifier().to_std_string_escaped();
        let key = resolve_frontend_specifier(referrer, &spec)
            .map_err(|message| JsNativeError::typ().with_message(message))?;
        self.parse_module(&key, context)
    }
}

fn resolve_frontend_specifier(referrer: &Referrer, spec: &str) -> Result<String, String> {
    if spec == "tessera" {
        return Ok("tessera".to_string());
    }
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return Err(format!(
            "frontend import must be a relative path or \"tessera\": {spec}"
        ));
    }
    if spec.contains('\\') || spec.contains('\0') || spec.contains('?') || spec.contains('#') {
        return Err(format!("invalid frontend import path: {spec}"));
    }
    if !spec.ends_with(".js") {
        return Err(format!("frontend import must end with .js: {spec}"));
    }
    let referrer_path = referrer
        .path()
        .and_then(|path| path.to_str())
        .ok_or_else(|| "frontend module has no path".to_string())?;
    let referrer_path = referrer_path.replace('\\', "/");
    let mut parts: Vec<&str> = referrer_path.split('/').collect();
    parts.pop();
    for segment in spec.split('/') {
        match segment {
            "." | "" => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "frontend import escapes frontend directory: {spec}"
                    ));
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(format!("invalid frontend import path: {spec}"));
    }
    Ok(parts.join("/"))
}

impl ModuleLoader for FrontendLoader {
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl Future<Output = JsResult<Module>> {
        let result = (|| {
            let mut context = context.borrow_mut();
            self.load_sync(&referrer, &request, &mut context)
        })();
        async move { result }
    }
}

fn truncate(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars).collect();
    out.push_str("...");
    out
}

/// Validate the frontend module graph (syntax + import resolution) without
/// evaluating any module. Used by `tessera check`.
pub fn check_frontend(site_dir: &Path) -> Result<(), crate::JsError> {
    let bundle = match FrontendBundle::load(site_dir) {
        Ok(Some(bundle)) => bundle,
        Ok(None) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    check_bundle_graph(&bundle)
}

fn check_bundle_graph(bundle: &FrontendBundle) -> Result<(), crate::JsError> {
    let loader = bundle.loader();
    let mut context = boa_engine::context::ContextBuilder::new()
        .module_loader(loader.clone())
        .build()
        .map_err(|err| crate::JsError::Load(format!("failed to create module checker: {err}")))?;
    let entry_source = bundle
        .modules
        .get("index.js")
        .ok_or_else(|| crate::JsError::Load("frontend/index.js not found".to_string()))?;
    let entry = Module::parse(
        Source::from_bytes(entry_source.as_bytes()).with_path(Path::new("index.js")),
        None,
        &mut context,
    )
    .map_err(|err| crate::JsError::Syntax(format!("index.js: {err}")))?;
    loader.insert_module("index.js", entry.clone());
    let promise = entry.load(&mut context);
    context
        .run_jobs()
        .map_err(|err| crate::JsError::Load(format!("frontend module check failed: {err}")))?;
    match promise.state() {
        PromiseState::Fulfilled(_) => {}
        PromiseState::Rejected(value) => {
            let err = JsError::from_opaque(value);
            return Err(crate::JsError::Load(format!(
                "frontend import error: {}",
                truncate(&err.to_string(), 400)
            )));
        }
        PromiseState::Pending => {
            return Err(crate::JsError::Load(
                "frontend module check is pending".to_string(),
            ));
        }
    }
    entry
        .link(&mut context)
        .map_err(|err| crate::JsError::Load(format!("frontend link error: {err}")))?;
    Ok(())
}

/// Glue installed on the Boa global object after evaluating the frontend
/// runtime and entry modules. Called by the JS runtime during site load.
pub(crate) const SSR_GLUE: &str = r#"(function () {
  globalThis.__tessera_frontend_render = function (propsJson, path, queryJson, basePath) {
    var runtime = globalThis.__tessera_frontend_runtime;
    var out = runtime.renderToString(
      globalThis.__tessera_frontend_entry,
      JSON.parse(propsJson),
      { path: path, query: JSON.parse(queryJson), basePath: basePath }
    );
    return JSON.stringify(out);
  };
})();"#;

pub(crate) fn parse_runtime_module(
    loader: &FrontendLoader,
    context: &mut Context,
) -> JsResult<Module> {
    loader.parse_module("tessera", context)
}

pub(crate) fn parse_entry_module(
    loader: &FrontendLoader,
    context: &mut Context,
) -> JsResult<Module> {
    loader.parse_module("index.js", context)
}

pub(crate) fn entry_default_export(
    module: &Module,
    context: &mut Context,
) -> JsResult<boa_engine::JsValue> {
    let namespace = module.namespace(context);
    namespace.get(js_string!("default"), context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::PagePayload;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn loads_and_hashes_frontend_modules() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("frontend/index.js"),
            "import { html } from \"tessera\";\nimport { util } from \"./lib/util.js\";\nexport default function App() { return html.div(() => { html.text(util()); }); }\n",
        );
        write(
            &dir.path().join("frontend/lib/util.js"),
            "export function util() { return \"ok\"; }\n",
        );
        write(
            &dir.path().join("frontend/index.css"),
            ".app { color: red; }\n",
        );
        write(&dir.path().join("frontend/ignore.txt"), "ignored");
        let bundle = FrontendBundle::load(dir.path()).unwrap().unwrap();
        assert_eq!(bundle.version().len(), 16);
        assert!(bundle.modules.contains_key("index.js"));
        assert!(bundle.modules.contains_key("lib/util.js"));
        assert!(!bundle.modules.contains_key("ignore.txt"));
        assert!(bundle.style.is_some());

        write(
            &dir.path().join("frontend/lib/util.js"),
            "export function util() { return \"changed\"; }\n",
        );
        let changed = FrontendBundle::load(dir.path()).unwrap().unwrap();
        assert_ne!(bundle.version(), changed.version());
    }

    #[test]
    fn reports_missing_entry_and_syntax_errors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("frontend")).unwrap();
        let err = FrontendBundle::load(dir.path()).unwrap_err();
        assert!(err.to_string().contains("index.js"), "{err}");

        write(
            &dir.path().join("frontend/index.js"),
            "export default function () {",
        );
        let err = FrontendBundle::load(dir.path()).unwrap_err();
        assert!(matches!(err, FrontendError::Syntax(_)), "{err:?}");
    }

    #[test]
    fn check_frontend_rejects_bad_imports() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("frontend/index.js"),
            "import { x } from \"./missing.js\";\nexport default function App() { return x; }\n",
        );
        let err = check_frontend(dir.path()).unwrap_err();
        assert!(err.to_string().contains("missing.js"), "{err}");

        write(
            &dir.path().join("frontend/index.js"),
            "import { x } from \"./lib/x\";\nexport default function App() { return x; }\n",
        );
        let err = check_frontend(dir.path()).unwrap_err();
        assert!(err.to_string().contains(".js"), "{err}");

        write(
            &dir.path().join("frontend/index.js"),
            "import x from \"some-package\";\nexport default function App() { return x; }\n",
        );
        let err = check_frontend(dir.path()).unwrap_err();
        assert!(err.to_string().contains("relative"), "{err}");
    }

    #[test]
    fn serves_versioned_assets_and_rejects_wrong_paths() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("frontend/index.js"),
            "export default function App() { return null; }\n",
        );
        write(&dir.path().join("frontend/index.css"), "body{}");
        let bundle = FrontendBundle::load(dir.path()).unwrap().unwrap();
        let version = bundle.version().to_string();

        let req = |method: Method, path: &str| RuntimeRequest {
            method,
            uri: path.parse().unwrap(),
            host: "demo.example.com".into(),
            headers: http::HeaderMap::new(),
            body: Bytes::new(),
        };

        let runtime = bundle
            .serve_asset(&req(
                Method::GET,
                &format!("/_tessera/frontend/{version}/runtime.js"),
            ))
            .unwrap();
        assert_eq!(runtime.status, StatusCode::OK);
        assert!(String::from_utf8_lossy(&runtime.body).contains("export function signal"));
        assert_eq!(
            runtime.headers.get("cache-control").unwrap(),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            runtime.headers.get("content-type").unwrap(),
            "text/javascript; charset=utf-8"
        );

        let style = bundle
            .serve_asset(&req(
                Method::GET,
                &format!("/_tessera/frontend/{version}/style.css"),
            ))
            .unwrap();
        assert_eq!(style.body, Bytes::from_static(b"body{}"));
        assert_eq!(
            style.headers.get("content-type").unwrap(),
            "text/css; charset=utf-8"
        );

        let source = bundle
            .serve_asset(&req(
                Method::GET,
                &format!("/_tessera/frontend/{version}/src/index.js"),
            ))
            .unwrap();
        assert_eq!(
            source.body,
            Bytes::from_static(b"export default function App() { return null; }\n")
        );

        let head = bundle
            .serve_asset(&req(
                Method::HEAD,
                &format!("/_tessera/frontend/{version}/boot.js"),
            ))
            .unwrap();
        assert_eq!(head.status, StatusCode::OK);
        assert!(head.body.is_empty());

        let wrong_version = bundle
            .serve_asset(&req(Method::GET, "/_tessera/frontend/nope/runtime.js"))
            .unwrap();
        assert_eq!(wrong_version.status, StatusCode::NOT_FOUND);

        let escape = bundle
            .serve_asset(&req(
                Method::GET,
                &format!("/_tessera/frontend/{version}/src/..%2Findex.js"),
            ))
            .unwrap();
        assert_eq!(escape.status, StatusCode::NOT_FOUND);

        let post = bundle
            .serve_asset(&req(
                Method::POST,
                &format!("/_tessera/frontend/{version}/runtime.js"),
            ))
            .unwrap();
        assert_eq!(post.status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(post.headers.get("allow").unwrap(), "GET, HEAD");

        assert!(bundle.serve_asset(&req(Method::GET, "/other")).is_none());
    }

    fn run_runtime_fixture(test_source: &str) {
        use boa_engine::context::ContextBuilder;
        use boa_engine::{Script, Source};

        let shim = include_str!("../tests/fixtures/dom_shim.js");
        let mut modules = BTreeMap::new();
        modules.insert("test-entry.js".to_string(), test_source.to_string());
        let loader = Rc::new(FrontendLoader::new(modules));
        let mut context = ContextBuilder::new()
            .module_loader(loader.clone())
            .build()
            .unwrap();
        let shim_script = Script::parse(Source::from_bytes(shim), None, &mut context).unwrap();
        shim_script.evaluate(&mut context).unwrap();
        context.run_jobs().unwrap();

        let entry = loader.parse_module("test-entry.js", &mut context).unwrap();
        loader.insert_module("test-entry.js", entry.clone());
        let promise = entry.load_link_evaluate(&mut context);
        context.run_jobs().unwrap();
        match promise.state() {
            PromiseState::Fulfilled(_) => {}
            PromiseState::Rejected(value) => {
                let err = JsError::from_opaque(value);
                panic!("frontend runtime fixture rejected: {err}");
            }
            PromiseState::Pending => panic!("frontend runtime fixture is pending"),
        }
        context.run_jobs().unwrap();

        let read_global = |context: &mut boa_engine::Context, expr: &str| -> String {
            let value = context
                .eval(Source::from_bytes(expr))
                .unwrap_or_else(|err| panic!("failed to read {expr}: {err}"));
            value.to_string(context).unwrap().to_std_string_lossy()
        };
        let done = read_global(
            &mut context,
            "String(globalThis.__tessera_test_done === true)",
        );
        assert_eq!(done, "true", "runtime fixture did not complete");
        let result = read_global(
            &mut context,
            "String(globalThis.__tessera_test_result || '')",
        );
        if result != "ok" {
            let error = read_global(
                &mut context,
                "String(globalThis.__tessera_test_error || 'unknown error')",
            );
            panic!("frontend runtime test failed: {error}");
        }
    }

    #[test]
    fn runtime_client_reactivity_hydration_and_router() {
        run_runtime_fixture(include_str!("../tests/fixtures/frontend_runtime_test.js"));
    }

    #[test]
    fn renders_page_shell_with_escaped_data_and_css() {
        let dir = tempfile::tempdir().unwrap();
        write(
            &dir.path().join("frontend/index.js"),
            "export default function App() { return null; }\n",
        );
        write(&dir.path().join("frontend/index.css"), "body{}");
        let bundle = FrontendBundle::load(dir.path()).unwrap().unwrap();
        let page = PagePayload {
            mode: "ssr".to_string(),
            html: "<!--t--><p>hi</p><!--/t-->".to_string(),
            state: serde_json::json!([[1]]),
            props: serde_json::json!({"x": "</script><script>alert(1)</script>"}),
            title: Some("<Title>".to_string()),
            lang: Some("en".to_string()),
            favicon: Some("data:image/svg+xml,%3Csvg%3E%3C/svg%3E".to_string()),
        };
        let shell = render_page_shell("https://demo.example.com/site", &bundle, &page);
        assert!(shell.contains("<title>&lt;Title&gt;</title>"));
        assert!(shell.contains("<html lang=\"en\">"));
        assert!(shell.contains(
            "<link rel=\"icon\" href=\"data:image/svg+xml,%3Csvg%3E%3C/svg%3E\">"
        ));
        assert!(shell.contains("<div id=\"app\"><!--t--><p>hi</p><!--/t--></div>"));
        assert!(shell.contains(&format!(
            "https://demo.example.com/site/_tessera/frontend/{}/runtime.js",
            bundle.version()
        )));
        assert!(shell.contains(&format!(
            "<link rel=\"stylesheet\" href=\"https://demo.example.com/site/_tessera/frontend/{}/style.css\">",
            bundle.version()
        )));
        assert!(!shell.contains("</script><script>alert(1)</script>"));
        assert!(shell.contains("\\u003c/script\\u003e"));
        assert!(shell.contains("\"basePath\":\"/site\""));
    }
}
