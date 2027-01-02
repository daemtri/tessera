//! Server-side ES module support and CommonJS interop.
//!
//! Site `index.js` and `lib/**/*.js` stay CommonJS by default. Files whose
//! top-level syntax is ES module syntax (static `import`/`export`, `import.meta`,
//! etc.) are detected automatically and evaluated through Boa's module system.
//! ESM can import CommonJS files as their `module.exports` default export;
//! CommonJS `require` refuses ES modules with a clear error.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use boa_engine::module::{ModuleLoader, ModuleRequest, Referrer};
use boa_engine::{Context, JsError, JsNativeError, JsResult, Module, Script, Source};

use crate::frontend::FrontendLoader;

/// Result of classifying one server-side source file.
pub(crate) enum SourceKind {
    CommonJs,
    Esm(Module),
}

/// Wrap CommonJS source the same way the runtime evaluates it.
pub(crate) fn wrap_cjs_source(source: &str) -> String {
    format!("(function (module, exports, require, __filename, __dirname) {{\n{source}\n}});\n")
}

/// Detect whether a file is an ES module or CommonJS. CommonJS wins when the
/// source is valid in both forms (a plain script with no import/export).
pub(crate) fn classify_source(
    source: &str,
    path: &Path,
    context: &mut Context,
) -> JsResult<SourceKind> {
    let wrapped = wrap_cjs_source(source);
    if Script::parse(Source::from_bytes(wrapped.as_bytes()), None, context).is_ok() {
        return Ok(SourceKind::CommonJs);
    }
    let module = Module::parse(
        Source::from_bytes(source.as_bytes()).with_path(path),
        None,
        context,
    )?;
    Ok(SourceKind::Esm(module))
}

/// Cheap check used by CommonJS `require` to reject ESM targets.
pub(crate) fn is_esm_source(source: &str, context: &mut Context) -> bool {
    let wrapped = wrap_cjs_source(source);
    if Script::parse(Source::from_bytes(wrapped.as_bytes()), None, context).is_ok() {
        return false;
    }
    Module::parse(Source::from_bytes(source.as_bytes()), None, context).is_ok()
}

fn js_literal(value: &str) -> String {
    let mut out = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    if out.contains('\u{2028}') || out.contains('\u{2029}') {
        out = out
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
    }
    out
}

fn builtin_exports(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "crypto" => Some(&[
            "encode",
            "decode",
            "randomBytes",
            "randomUUID",
            "timingSafeEqual",
            "aes",
            "rsa",
            "ecdsa",
        ]),
        "hash" => Some(&["digest", "hmac"]),
        "http" => Some(&["request", "get", "head", "post", "put", "patch", "delete"]),
        "jwt" => Some(&["sign", "verify", "decode"]),
        "url" => Some(&[
            "parse",
            "format",
            "encodeQuery",
            "decodeQuery",
            "percentEncode",
        ]),
        "sites" => Some(&["call"]),
        _ => None,
    }
}

fn builtin_wrapper_source(name: &str, exports: &[&str]) -> String {
    let mut source = format!(
        "const __m = globalThis.__tessera_esm_builtin({});\nexport default __m;\n",
        js_literal(name)
    );
    let mut bindings = Vec::with_capacity(exports.len());
    for (index, export) in exports.iter().enumerate() {
        let local = format!("__e{index}");
        source.push_str(&format!("const {local} = __m.{export};\n"));
        bindings.push(format!("{local} as {export}"));
    }
    source.push_str(&format!("export {{ {} }};\n", bindings.join(", ")));
    source
}

fn cjs_import_wrapper_source(target: &Path) -> String {
    let parent = target.parent().and_then(Path::to_str).unwrap_or("");
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let spec = format!("./{file_name}");
    format!(
        "var __cjs = globalThis.__tessera_make_require({})({});\nexport default __cjs;\n",
        js_literal(parent),
        js_literal(&spec)
    )
}

fn module_error(message: String) -> JsError {
    JsNativeError::typ().with_message(message).into()
}

/// Boa module loader for server-side site ESM modules and built-in modules.
pub(crate) struct ServerEsmLoader {
    root: PathBuf,
    cache: RefCell<HashMap<PathBuf, Module>>,
}

impl ServerEsmLoader {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub(crate) fn insert_module(&self, path: &Path, module: Module) {
        self.cache.borrow_mut().insert(path.to_path_buf(), module);
    }

    fn resolve_relative(
        &self,
        referrer: &Referrer,
        spec: &str,
    ) -> Result<(PathBuf, String), String> {
        if !(spec.starts_with("./") || spec.starts_with("../")) {
            return Err(format!(
                "ES module import only supports relative paths and built-in modules: {spec}"
            ));
        }
        if spec.contains('\\') || spec.contains('\0') || spec.contains('?') || spec.contains('#') {
            return Err(format!("invalid ES module import path: {spec}"));
        }
        let last = spec.rsplit('/').next().unwrap_or(spec);
        if let Some(dot) = last.rfind('.')
            && dot > 0
            && &last[dot + 1..] != "js"
        {
            return Err(format!(
                "ES module import only supports .js modules: {spec}"
            ));
        }
        let referrer_path = referrer
            .path()
            .ok_or_else(|| "ES module import has no referrer path".to_string())?;
        let base_dir = referrer_path
            .parent()
            .ok_or_else(|| "ES module import has no base directory".to_string())?;
        if !base_dir.starts_with(&self.root) {
            return Err("ES module base directory escapes site root".to_string());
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
            let canonical = std::fs::canonicalize(&candidate)
                .map_err(|err| format!("failed to resolve ES module: {err}"))?;
            if !canonical.starts_with(&self.root) {
                escaped = true;
                continue;
            }
            if !canonical.is_file() {
                continue;
            }
            let source = std::fs::read_to_string(&canonical)
                .map_err(|err| format!("failed to read ES module: {err}"))?;
            return Ok((canonical, source));
        }
        if escaped {
            Err(format!("ES module path escapes site root: {spec}"))
        } else {
            Err(format!("ES module not found: {spec}"))
        }
    }

    fn load_builtin(
        &self,
        name: &str,
        exports: &[&str],
        context: &mut Context,
    ) -> JsResult<Module> {
        let key = self.root.join(format!("__tessera_builtin_{name}.js"));
        if let Some(module) = self.cache.borrow().get(&key) {
            return Ok(module.clone());
        }
        let source = builtin_wrapper_source(name, exports);
        let module = Module::parse(
            Source::from_bytes(source.as_bytes()).with_path(&key),
            None,
            context,
        )
        .map_err(|err| {
            JsError::from(
                JsNativeError::syntax()
                    .with_message(format!("built-in module `{name}` wrapper: {err}")),
            )
        })?;
        self.cache.borrow_mut().insert(key, module.clone());
        Ok(module)
    }

    pub(crate) fn load_sync(
        &self,
        referrer: &Referrer,
        request: &ModuleRequest,
        context: &mut Context,
    ) -> JsResult<Module> {
        let spec = request.specifier().to_std_string_escaped();
        if let Some(exports) = builtin_exports(&spec) {
            return self.load_builtin(&spec, exports, context);
        }
        if !(spec.starts_with("./") || spec.starts_with("../")) {
            return Err(module_error(format!(
                "ES module import only supports relative paths and built-in modules: {spec}"
            )));
        }
        let (path, source) = self
            .resolve_relative(referrer, &spec)
            .map_err(module_error)?;
        if let Some(module) = self.cache.borrow().get(&path) {
            return Ok(module.clone());
        }
        let module = match classify_source(&source, &path, context) {
            Ok(SourceKind::Esm(module)) => module,
            Ok(SourceKind::CommonJs) => {
                let wrapper = cjs_import_wrapper_source(&path);
                Module::parse(
                    Source::from_bytes(wrapper.as_bytes()).with_path(&path),
                    None,
                    context,
                )
                .map_err(|err| {
                    JsError::from(
                        JsNativeError::syntax()
                            .with_message(format!("CommonJS module `{spec}` wrapper: {err}")),
                    )
                })?
            }
            Err(err) => {
                return Err(JsError::from(
                    JsNativeError::syntax().with_message(format!("module `{spec}`: {err}")),
                ));
            }
        };
        self.cache.borrow_mut().insert(path, module.clone());
        Ok(module)
    }
}

/// Single Boa module loader that serves both the optional frontend graph and
/// server-side ESM/CJS modules.
pub(crate) struct SiteModuleLoader {
    frontend: Option<Rc<FrontendLoader>>,
    server: Rc<ServerEsmLoader>,
}

impl SiteModuleLoader {
    pub(crate) fn new(root: PathBuf, frontend: Option<Rc<FrontendLoader>>) -> Self {
        Self {
            frontend,
            server: Rc::new(ServerEsmLoader::new(root)),
        }
    }

    pub(crate) fn server(&self) -> &Rc<ServerEsmLoader> {
        &self.server
    }
}

impl ModuleLoader for SiteModuleLoader {
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl Future<Output = JsResult<Module>> {
        let result = (|| {
            let referrer_is_frontend = referrer
                .path()
                .map(|path| !path.is_absolute())
                .unwrap_or(false);
            let use_frontend = self.frontend.is_some() && referrer_is_frontend;
            let mut context = context.borrow_mut();
            if use_frontend {
                let frontend = self.frontend.as_ref().expect("checked above");
                frontend.load_sync(&referrer, &request, &mut context)
            } else {
                self.server.load_sync(&referrer, &request, &mut context)
            }
        })();
        async move { result }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_cjs_esm_and_syntax_errors() {
        let mut context = Context::default();
        let cjs = classify_source("module.exports = 1;", Path::new("a.js"), &mut context).unwrap();
        assert!(matches!(cjs, SourceKind::CommonJs));
        let esm = classify_source("export default 1;", Path::new("b.js"), &mut context).unwrap();
        assert!(matches!(esm, SourceKind::Esm(_)));
        let plain = classify_source("const x = 1;", Path::new("c.js"), &mut context).unwrap();
        assert!(matches!(plain, SourceKind::CommonJs));
        assert!(is_esm_source("export default 1;", &mut context));
        assert!(!is_esm_source("module.exports = 1;", &mut context));
        assert!(classify_source("const = ;", Path::new("d.js"), &mut context).is_err());
    }

    #[test]
    fn builtin_wrappers_parse_and_export_names() {
        let mut context = Context::default();
        for name in ["crypto", "hash", "http", "jwt", "url", "sites"] {
            let exports = builtin_exports(name).unwrap();
            let source = builtin_wrapper_source(name, exports);
            Module::parse(
                Source::from_bytes(source.as_bytes()).with_path(Path::new("builtin.js")),
                None,
                &mut context,
            )
            .unwrap_or_else(|err| panic!("{name} wrapper parse failed: {err}\n{source}"));
            assert!(source.contains("export default __m;"));
            assert!(source.contains("export {"));
        }
    }
}
