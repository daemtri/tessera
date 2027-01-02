//! Offline JavaScript syntax checking for `tessera check`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use boa_engine::JsError as BoaJsError;
use boa_engine::builtins::promise::PromiseState;
use boa_engine::context::ContextBuilder;

use crate::JsError;
use crate::esm::{SiteModuleLoader, SourceKind, classify_source};

/// Parse and compile `index.js` and `lib/**/*.js` without executing any code.
///
/// Paths are canonicalized like the runtime module loader: symlink targets
/// inside the site root are checked, while symlinked entries or modules that
/// escape the site root are rejected. Directories and non-`.js` files under
/// `lib/` are skipped, and symlink cycles are not traversed twice.
pub fn check_js_syntax(site_dir: &Path) -> Result<(), JsError> {
    let root = fs::canonicalize(site_dir)
        .map_err(|err| JsError::Io(format!("failed to resolve site directory: {err}")))?;
    if !root.is_dir() {
        return Err(JsError::Io("site directory is not a directory".to_string()));
    }

    let entry_path = root.join("index.js");
    if !entry_path.is_file() {
        return Err(JsError::Io("site entry index.js not found".to_string()));
    }
    let entry = fs::canonicalize(&entry_path)
        .map_err(|err| JsError::Io(format!("failed to resolve index.js: {err}")))?;
    if !entry.starts_with(&root) {
        return Err(JsError::Load(
            "site entry escapes the site root".to_string(),
        ));
    }
    let mut files: Vec<(String, PathBuf)> = vec![("index.js".to_string(), entry)];

    let lib_dir = root.join("lib");
    let mut visited = HashSet::new();
    visited.insert(root.clone());
    match fs::symlink_metadata(&lib_dir) {
        Ok(meta) if meta.file_type().is_dir() || meta.file_type().is_symlink() => {
            collect_js_files(&root, &lib_dir, &mut visited, &mut files)?;
        }
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(JsError::Io(format!(
                "failed to inspect lib directory: {err}"
            )));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let site_loader = Rc::new(SiteModuleLoader::new(root.clone(), None));
    let mut context = ContextBuilder::new()
        .module_loader(site_loader.clone())
        .build()
        .map_err(|err| JsError::Load(format!("failed to create js parser context: {err}")))?;

    let mut entry_esm = None;
    for (label, file) in &files {
        let source = fs::read_to_string(file)
            .map_err(|err| JsError::Io(format!("failed to read {label}: {err}")))?;
        let kind = classify_source(&source, file, &mut context)
            .map_err(|err| JsError::Syntax(format!("{label}: {err}")))?;
        if label == "index.js"
            && let SourceKind::Esm(module) = kind
        {
            entry_esm = Some(module);
        }
    }
    if let Some(entry_module) = entry_esm {
        validate_esm_entry(&mut context, &entry_module)?;
    }
    crate::frontend::check_frontend(&root)?;
    Ok(())
}

fn validate_esm_entry(
    context: &mut boa_engine::Context,
    module: &boa_engine::Module,
) -> Result<(), JsError> {
    let promise = module.load(context);
    context
        .run_jobs()
        .map_err(|err| JsError::Load(format!("failed to check ES module graph: {err}")))?;
    match promise.state() {
        PromiseState::Fulfilled(_) => {}
        PromiseState::Rejected(value) => {
            let err = BoaJsError::from_opaque(value);
            return Err(JsError::Load(format!(
                "ES module import error: {}",
                truncate_check_error(&err.to_string(), 400)
            )));
        }
        PromiseState::Pending => {
            return Err(JsError::Load(
                "ES module graph check is pending".to_string(),
            ));
        }
    }
    module
        .link(context)
        .map_err(|err| JsError::Load(format!("ES module link error: {err}")))?;
    Ok(())
}

fn truncate_check_error(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max_chars).collect();
    out.push_str("...");
    out
}

fn collect_js_files(
    root: &Path,
    dir: &Path,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), JsError> {
    let canonical_dir = fs::canonicalize(dir)
        .map_err(|err| JsError::Io(format!("failed to resolve lib directory: {err}")))?;
    let dir_label = relative_label(root, dir);
    if !canonical_dir.starts_with(root) {
        return Err(JsError::Load(format!(
            "module path {dir_label} escapes site root"
        )));
    }
    if !canonical_dir.is_dir() {
        return Ok(());
    }
    if !visited.insert(canonical_dir) {
        return Ok(());
    }

    let entries = fs::read_dir(dir)
        .map_err(|err| JsError::Io(format!("failed to read lib directory: {err}")))?;
    for entry in entries {
        let entry = entry.map_err(|err| JsError::Io(format!("failed to read lib entry: {err}")))?;
        let path = entry.path();
        let label = relative_label(root, &path);
        let file_type = entry
            .file_type()
            .map_err(|err| JsError::Io(format!("failed to inspect {label}: {err}")))?;

        if file_type.is_symlink() {
            let target = match fs::canonicalize(&path) {
                Ok(target) => target,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => {
                    return Err(JsError::Io(format!("failed to resolve {label}: {err}")));
                }
            };
            if target.is_dir() {
                if !target.starts_with(root) {
                    return Err(JsError::Load(format!(
                        "module path {label} escapes site root"
                    )));
                }
                collect_js_files(root, &path, visited, out)?;
            } else if target.is_file()
                && path.extension().and_then(|ext| ext.to_str()) == Some("js")
            {
                if !target.starts_with(root) {
                    return Err(JsError::Load(format!(
                        "module path {label} escapes site root"
                    )));
                }
                out.push((label, target));
            }
        } else if file_type.is_dir() {
            collect_js_files(root, &path, visited, out)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("js")
        {
            let target = fs::canonicalize(&path)
                .map_err(|err| JsError::Io(format!("failed to resolve {label}: {err}")))?;
            if !target.starts_with(root) {
                return Err(JsError::Load(format!(
                    "module path {label} escapes site root"
                )));
            }
            if target.is_file() {
                out.push((label, target));
            }
        }
    }
    Ok(())
}

fn relative_label(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn symlink_file(target: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link)
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link)
        }
    }

    fn symlink_dir(target: &Path, link: &Path) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link)
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link)
        }
    }

    #[test]
    fn accepts_valid_entry_and_nested_lib() {
        let root = tempfile::tempdir().unwrap();
        write_file(
            &root.path().join("index.js"),
            "app.get(\"/\", function(){ return \"ok\"; });",
        );
        write_file(&root.path().join("lib/helpers.js"), "module.exports = 1;");
        write_file(
            &root.path().join("lib/nested/deep.js"),
            "module.exports = function () { return 2; };",
        );
        write_file(&root.path().join("lib/notes.txt"), "not javascript {");
        fs::create_dir_all(root.path().join("lib/directory.js")).unwrap();

        assert!(check_js_syntax(root.path()).is_ok());
    }

    #[test]
    fn rejects_syntax_error_in_index() {
        let root = tempfile::tempdir().unwrap();
        write_file(&root.path().join("index.js"), "app.get(\"/\", function() {");

        let err = check_js_syntax(root.path()).unwrap_err();
        match err {
            JsError::Syntax(message) => {
                assert!(message.contains("index.js"), "message = {message}")
            }
            other => panic!("expected syntax error, got {other:?}"),
        }
    }

    #[test]
    fn rejects_syntax_error_in_lib_file() {
        let root = tempfile::tempdir().unwrap();
        write_file(&root.path().join("index.js"), "module.exports = 1;");
        write_file(&root.path().join("lib/nested/bad.js"), "const = ;");

        let err = check_js_syntax(root.path()).unwrap_err();
        match err {
            JsError::Syntax(message) => {
                assert!(message.contains("lib/nested/bad.js"), "message = {message}")
            }
            other => panic!("expected syntax error, got {other:?}"),
        }
    }

    #[test]
    fn missing_entry_is_io_error() {
        let root = tempfile::tempdir().unwrap();
        write_file(&root.path().join("lib/a.js"), "module.exports = 1;");

        let err = check_js_syntax(root.path()).unwrap_err();
        match err {
            JsError::Io(message) => assert!(message.contains("index.js"), "message = {message}"),
            other => panic!("expected io error, got {other:?}"),
        }
    }

    #[test]
    fn accepts_commonjs_wrapper_semantics() {
        let root = tempfile::tempdir().unwrap();
        write_file(
            &root.path().join("index.js"),
            "if (true) { return; }\nmodule.exports = function () {};",
        );
        assert!(check_js_syntax(root.path()).is_ok());
    }

    #[test]
    fn accepts_in_root_symlinked_entry_and_checks_target_syntax() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        write_file(&site.join("real_index.js"), "module.exports = 1;");
        if symlink_file(&site.join("real_index.js"), &site.join("index.js")).is_err() {
            return; // Symlink creation requires privileges on some platforms.
        }
        assert!(check_js_syntax(&site).is_ok());

        write_file(&site.join("real_index.js"), "app.get(\"/\", function() {");
        let err = check_js_syntax(&site).unwrap_err();
        match err {
            JsError::Syntax(message) => {
                assert!(message.contains("index.js"), "message = {message}")
            }
            other => panic!("expected syntax error, got {other:?}"),
        }
    }

    #[test]
    fn checks_in_root_symlinked_lib_file_and_directory_targets() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        write_file(&site.join("index.js"), "module.exports = 1;");
        write_file(
            &site.join("shared/helper.js"),
            "module.exports = function () { return 1; };",
        );
        write_file(&site.join("shared/nested/bad.js"), "module.exports = 2;");
        fs::create_dir_all(site.join("lib")).unwrap();
        if symlink_file(&site.join("shared/helper.js"), &site.join("lib/helper.js")).is_err() {
            return;
        }
        if symlink_dir(&site.join("shared/nested"), &site.join("lib/vendor")).is_err() {
            return;
        }
        assert!(check_js_syntax(&site).is_ok());

        write_file(&site.join("shared/nested/bad.js"), "const = ;");
        let err = check_js_syntax(&site).unwrap_err();
        match err {
            JsError::Syntax(message) => {
                assert!(message.contains("lib/vendor/bad.js"), "message = {message}")
            }
            other => panic!("expected syntax error, got {other:?}"),
        }
    }

    #[test]
    fn rejects_escaping_symlinked_entry() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        let outside = root.path().join("outside");
        fs::create_dir_all(&site).unwrap();
        write_file(&outside.join("index.js"), "module.exports = 1;");
        if symlink_file(&outside.join("index.js"), &site.join("index.js")).is_err() {
            return; // Symlink creation requires privileges on some platforms.
        }

        let err = check_js_syntax(&site).unwrap_err();
        match err {
            JsError::Load(message) => assert!(message.contains("escapes"), "message = {message}"),
            other => panic!("expected load error, got {other:?}"),
        }
    }

    #[test]
    fn rejects_escaping_symlinked_lib_files_and_directories() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("site");
        let outside = root.path().join("outside");
        write_file(&site.join("index.js"), "module.exports = 1;");
        fs::create_dir_all(site.join("lib")).unwrap();
        write_file(&outside.join("evil.js"), "const = ;");
        if symlink_file(&outside.join("evil.js"), &site.join("lib/evil.js")).is_err() {
            return;
        }
        let err = check_js_syntax(&site).unwrap_err();
        match err {
            JsError::Load(message) => assert!(message.contains("escapes"), "message = {message}"),
            other => panic!("expected load error, got {other:?}"),
        }
        fs::remove_file(site.join("lib/evil.js")).unwrap();

        if symlink_dir(&outside, &site.join("lib/vendor")).is_err() {
            return;
        }
        let err = check_js_syntax(&site).unwrap_err();
        match err {
            JsError::Load(message) => assert!(message.contains("escapes"), "message = {message}"),
            other => panic!("expected load error, got {other:?}"),
        }
    }
}
