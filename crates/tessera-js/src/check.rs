//! Offline JavaScript syntax checking for `tessera check`.

use std::fs;
use std::path::{Path, PathBuf};

use boa_engine::{Script, Source, context::ContextBuilder};

use crate::JsError;

/// Parse and compile `index.js` and `lib/**/*.js` without executing any code.
///
/// Only regular files are inspected; symlinks, directories and non-`.js`
/// files under `lib/` are skipped.
pub fn check_js_syntax(site_dir: &Path) -> Result<(), JsError> {
    let root = fs::canonicalize(site_dir)
        .map_err(|err| JsError::Io(format!("failed to resolve site directory: {err}")))?;
    if !root.is_dir() {
        return Err(JsError::Io("site directory is not a directory".to_string()));
    }

    let entry = root.join("index.js");
    let entry_meta = fs::symlink_metadata(&entry).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            JsError::Io("site entry index.js not found".to_string())
        } else {
            JsError::Io(format!("failed to inspect index.js: {err}"))
        }
    })?;
    if !entry_meta.file_type().is_file() {
        return Err(JsError::Io(
            "site entry index.js is not a regular file".to_string(),
        ));
    }

    let mut files: Vec<PathBuf> = vec![entry];
    let lib_dir = root.join("lib");
    match fs::symlink_metadata(&lib_dir) {
        Ok(meta) if meta.file_type().is_dir() => collect_js_files(&lib_dir, &mut files)?,
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(JsError::Io(format!(
                "failed to inspect lib directory: {err}"
            )));
        }
    }
    files.sort();

    let mut context = ContextBuilder::new()
        .build()
        .map_err(|err| JsError::Load(format!("failed to create js parser context: {err}")))?;

    for file in &files {
        let relative = file.strip_prefix(&root).unwrap_or(file);
        let label = relative.to_string_lossy().replace('\\', "/");
        let source = fs::read_to_string(file)
            .map_err(|err| JsError::Io(format!("failed to read {label}: {err}")))?;
        let wrapped = format!(
            "(function (module, exports, require, __filename, __dirname) {{\n{source}\n}});\n"
        );
        Script::parse(Source::from_bytes(wrapped.as_bytes()), None, &mut context)
            .map_err(|err| JsError::Syntax(format!("{label}: {err}")))?;
    }
    Ok(())
}

fn collect_js_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), JsError> {
    let entries = fs::read_dir(dir)
        .map_err(|err| JsError::Io(format!("failed to read lib directory: {err}")))?;
    for entry in entries {
        let entry = entry.map_err(|err| JsError::Io(format!("failed to read lib entry: {err}")))?;
        let file_type = entry
            .file_type()
            .map_err(|err| JsError::Io(format!("failed to inspect lib entry: {err}")))?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_js_files(&path, out)?;
        } else if file_type.is_file() && path.extension().and_then(|ext| ext.to_str()) == Some("js")
        {
            out.push(path);
        }
    }
    Ok(())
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
}
