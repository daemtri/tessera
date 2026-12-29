use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use cap_std::ambient_authority;
use cap_std::fs::{Dir, File};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tessera_config::{DomainConfig, SiteConfig, SiteEntryKind, parse_site_config};
use tessera_js::sites::SitesError;

use super::policy::{
    MAX_PATH_BYTES, MAX_PATH_SEGMENTS, is_editable_file, is_valid_segment, validate_site_file_path,
    validate_site_id,
};
use super::{MAX_FILE_BYTES, MAX_SITE_FILES, MAX_SITE_TOTAL_BYTES, MAX_TEXT_EDIT_BYTES};

pub(crate) struct UploadFile {
    pub(crate) size: u64,
    pub(crate) received: u64,
    pub(crate) finished: bool,
}

pub(crate) struct UploadSession {
    pub(crate) upload_id: String,
    pub(crate) site_id: String,
    pub(crate) files: BTreeMap<String, UploadFile>,
    pub(crate) deletes: BTreeSet<String>,
    pub(crate) created_at: Instant,
}

pub(crate) struct WorkspaceState {
    pub(crate) uploads: BTreeMap<String, UploadSession>,
}

pub(crate) struct SitesWorkspace {
    pub(crate) sites_root: PathBuf,
    pub(crate) data_dir: PathBuf,
    pub(crate) state: Mutex<WorkspaceState>,
}

struct FileEntry {
    path: String,
    size: u64,
    editable: bool,
    kind: &'static str,
}

impl SitesWorkspace {
    pub(crate) fn new(sites_root: PathBuf, data_dir: PathBuf) -> Self {
        Self {
            sites_root,
            data_dir,
            state: Mutex::new(WorkspaceState {
                uploads: BTreeMap::new(),
            }),
        }
    }

    pub(crate) fn list_sites(&self) -> Result<Value, SitesError> {
        let root = self.open_root()?;
        let entries = root
            .entries()
            .map_err(|err| io_error("无法读取站点目录", err))?;
        let mut sites = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| io_error("无法读取站点目录项", err))?;
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            if name.starts_with('.') || validate_site_id(name).is_err() {
                continue;
            }
            let file_type = entry
                .file_type()
                .map_err(|err| io_error("无法检查站点目录项", err))?;
            if !file_type.is_dir() || file_type.is_symlink() {
                continue;
            }
            let loaded = root
                .open_dir(name)
                .map_err(|err| io_error("无法打开站点目录", err))
                .and_then(|site| load_site_from_dir(name, &site));
            match loaded {
                Ok((config, entry, _)) => {
                    sites.push(json!({
                        "id": name,
                        "valid": true,
                        "base_url": config.base_url,
                        "default": config.default,
                        "domains": domains_json(&config.domains),
                        "entry_kind": entry_kind_str(entry),
                    }));
                }
                Err(err) => {
                    sites.push(json!({
                        "id": name,
                        "valid": false,
                        "error": truncate_chars(&err.message, 200),
                    }));
                }
            }
        }
        sites.sort_by(|a, b| {
            a["id"]
                .as_str()
                .unwrap_or_default()
                .cmp(b["id"].as_str().unwrap_or_default())
        });
        Ok(json!({ "sites": sites }))
    }

    pub(crate) fn sites_get(&self, id: &str) -> Result<Value, SitesError> {
        let site = self.open_site(id)?;
        let (config, entry, config_toml) = load_site_from_dir(id, &site)?;
        let revision = sha256_hex(config_toml.as_bytes());
        let raw_toml: toml::Value = toml::from_str(&config_toml)
            .map_err(|_| SitesError::new("invalid_config", "site.toml 解析失败"))?;
        let runtime_timeout = raw_toml
            .get("runtime_timeout")
            .and_then(|value| value.as_str())
            .map(|value| Value::String(value.to_string()))
            .unwrap_or(Value::Null);
        let draft = json!({
            "base_url": config.base_url,
            "default": config.default,
            "runtime_timeout": runtime_timeout,
            "domains": domains_json(&config.domains),
            "settings": Value::Object(config.settings),
        });
        Ok(json!({
            "id": id,
            "config_toml": config_toml,
            "revision": revision,
            "entry_kind": entry_kind_str(entry),
            "draft": draft,
        }))
    }

    pub(crate) fn files_list(&self, id: &str) -> Result<Value, SitesError> {
        let site = self.open_site(id)?;
        let mut files = Vec::new();
        let mut total_bytes: usize = 0;

        for name in ["index.js", "index.wasm"] {
            match site.symlink_metadata(name) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_file() {
                        return Err(invalid_path("站点入口必须是普通文件"));
                    }
                    record_file(name, meta.len(), &mut files, &mut total_bytes)?;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(io_error("无法读取站点文件信息", err)),
            }
        }

        for root_name in ["lib", "templates", "public"] {
            match site.symlink_metadata(root_name) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(invalid_path("站点资源目录必须是普通目录"));
                    }
                    let dir = site
                        .open_dir(root_name)
                        .map_err(|err| io_error("无法打开站点目录", err))?;
                    walk_site_dir(&dir, root_name, &mut files, &mut total_bytes)?;
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(io_error("无法读取站点目录信息", err)),
            }
        }

        files.sort_by(|a, b| a.path.cmp(&b.path));
        let values: Vec<Value> = files
            .into_iter()
            .map(|file| {
                json!({
                    "path": file.path,
                    "size": file.size,
                    "editable": file.editable,
                    "kind": file.kind,
                })
            })
            .collect();
        Ok(json!({ "files": values }))
    }

    pub(crate) fn files_read(&self, id: &str, path: &str) -> Result<Value, SitesError> {
        let normalized = validate_site_file_path(path)?;
        if !is_editable_file(&normalized) {
            return Err(SitesError::new("invalid_argument", "文件不是可编辑文本"));
        }
        let site = self.open_site(id)?;
        let segments: Vec<&str> = normalized.split('/').collect();
        let bytes = read_regular_file(&site, &segments, Some(MAX_TEXT_EDIT_BYTES))?
            .ok_or_else(|| SitesError::new("not_found", "文件不存在"))?;
        let sha256 = sha256_hex(&bytes);
        let content = String::from_utf8(bytes)
            .map_err(|_| SitesError::new("invalid_argument", "文件不是有效 UTF-8 文本"))?;
        Ok(json!({
            "path": normalized,
            "content": content,
            "sha256": sha256,
        }))
    }

    fn open_root(&self) -> Result<Dir, SitesError> {
        let root_path = std::fs::canonicalize(&self.sites_root).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                SitesError::new("not_found", "站点根目录不存在")
            } else {
                io_error("无法解析站点根目录", err)
            }
        })?;
        Dir::open_ambient_dir(&root_path, ambient_authority())
            .map_err(|err| io_error("无法打开站点根目录", err))
    }

    fn open_site(&self, id: &str) -> Result<Dir, SitesError> {
        validate_site_id(id)?;
        let root = self.open_root()?;
        let meta = match root.symlink_metadata(id) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(SitesError::new("not_found", "站点不存在"));
            }
            Err(err) => return Err(io_error("无法读取站点目录信息", err)),
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(invalid_path("站点目录必须是普通目录"));
        }
        root.open_dir(id)
            .map_err(|err| io_error("无法打开站点目录", err))
    }
}

fn load_site_from_dir(
    id: &str,
    site: &Dir,
) -> Result<(SiteConfig, SiteEntryKind, String), SitesError> {
    let bytes = read_regular_file(site, &["site.toml"], Some(MAX_FILE_BYTES))?
        .ok_or_else(|| SitesError::new("invalid_config", "缺少 site.toml"))?;
    let config_toml = String::from_utf8(bytes)
        .map_err(|_| SitesError::new("invalid_config", "site.toml 不是有效 UTF-8"))?;
    let entry = detect_entry_kind(site)?;
    let config = parse_site_config(id, &config_toml, entry)
        .map_err(|err| SitesError::new("invalid_config", truncate_chars(&err.sanitized(), 200)))?;
    Ok((config, entry, config_toml))
}

fn detect_entry_kind(site: &Dir) -> Result<SiteEntryKind, SitesError> {
    let mut has_js = false;
    let mut has_wasm = false;
    for (name, is_js) in [("index.js", true), ("index.wasm", false)] {
        match site.symlink_metadata(name) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(invalid_path("路径中不允许符号链接"));
                }
                if !meta.is_file() {
                    return Err(invalid_path("站点入口必须是普通文件"));
                }
                if is_js {
                    has_js = true;
                } else {
                    has_wasm = true;
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("无法读取站点入口信息", err)),
        }
    }
    match (has_js, has_wasm) {
        (true, false) => Ok(SiteEntryKind::Js),
        (false, true) => Ok(SiteEntryKind::Wasm),
        (true, true) => Err(SitesError::new(
            "invalid_config",
            "index.js 与 index.wasm 不能同时存在，站点入口必须互斥",
        )),
        (false, false) => Err(SitesError::new(
            "invalid_config",
            "缺少站点入口文件：必须存在 index.js 或 index.wasm 之一",
        )),
    }
}

fn walk_site_dir(
    dir: &Dir,
    prefix: &str,
    files: &mut Vec<FileEntry>,
    total_bytes: &mut usize,
) -> Result<(), SitesError> {
    let entries = dir
        .entries()
        .map_err(|err| io_error("无法读取站点目录", err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error("无法读取站点目录项", err))?;
        let name_os = entry.file_name();
        let name = name_os.to_str();
        let file_type = entry
            .file_type()
            .map_err(|err| io_error("无法检查站点目录项", err))?;
        if file_type.is_symlink() {
            return Err(invalid_path("路径中不允许符号链接"));
        }
        let Some(name) = name else {
            continue;
        };
        let rel = format!("{prefix}/{name}");
        if file_type.is_dir() {
            let descend = matches!(prefix, "lib" | "public")
                || prefix.starts_with("lib/")
                || prefix.starts_with("public/");
            if descend {
                let segments: Vec<&str> = rel.split('/').collect();
                if segments.len() < MAX_PATH_SEGMENTS
                    && segments.iter().all(|segment| is_valid_segment(segment))
                    && rel.len() <= MAX_PATH_BYTES
                {
                    let sub = entry
                        .open_dir()
                        .map_err(|err| io_error("无法打开站点目录", err))?;
                    walk_site_dir(&sub, &rel, files, total_bytes)?;
                }
            }
            continue;
        }
        if !file_type.is_file() {
            return Err(invalid_path("不支持的站点文件类型"));
        }
        if validate_site_file_path(&rel).is_err() {
            continue;
        }
        let meta = dir
            .symlink_metadata(name)
            .map_err(|err| io_error("无法读取站点文件信息", err))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(invalid_path("站点文件必须是普通文件"));
        }
        record_file(&rel, meta.len(), files, total_bytes)?;
    }
    Ok(())
}

fn record_file(
    path: &str,
    size: u64,
    files: &mut Vec<FileEntry>,
    total_bytes: &mut usize,
) -> Result<(), SitesError> {
    if files.len() + 1 > MAX_SITE_FILES {
        return Err(SitesError::new("limit_exceeded", "站点文件数量超过限制"));
    }
    let size_usize = usize::try_from(size).unwrap_or(usize::MAX);
    let new_total = total_bytes.saturating_add(size_usize);
    if new_total > MAX_SITE_TOTAL_BYTES {
        return Err(SitesError::new("limit_exceeded", "站点文件总大小超过限制"));
    }
    *total_bytes = new_total;
    let editable = is_editable_file(path);
    files.push(FileEntry {
        path: path.to_string(),
        size,
        editable,
        kind: if editable { "text" } else { "binary" },
    });
    Ok(())
}

fn read_regular_file(
    dir: &Dir,
    segments: &[&str],
    max_bytes: Option<usize>,
) -> Result<Option<Vec<u8>>, SitesError> {
    if segments.is_empty() {
        return Err(invalid_path("路径为空"));
    }
    let mut current = dir
        .try_clone()
        .map_err(|err| io_error("无法访问目录", err))?;
    for (index, segment) in segments.iter().enumerate() {
        let meta = match current.symlink_metadata(segment) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(io_error("无法读取文件信息", err)),
        };
        if meta.file_type().is_symlink() {
            return Err(invalid_path("路径中不允许符号链接"));
        }
        let is_last = index + 1 == segments.len();
        if !is_last {
            if !meta.is_dir() {
                return Err(invalid_path("路径分量不是目录"));
            }
            current = current
                .open_dir(segment)
                .map_err(|err| io_error("无法打开目录", err))?;
            continue;
        }
        if !meta.is_file() {
            return Err(invalid_path("目标不是普通文件"));
        }
        if let Some(limit) = max_bytes
            && meta.len() > limit as u64
        {
            return Err(SitesError::new("limit_exceeded", "文件超过大小限制"));
        }
        let file: File = current
            .open(segment)
            .map_err(|err| io_error("无法打开文件", err))?;
        let opened_meta = file
            .metadata()
            .map_err(|err| io_error("无法读取文件信息", err))?;
        if !opened_meta.is_file() {
            return Err(invalid_path("目标不是普通文件"));
        }
        let mut bytes = Vec::new();
        match max_bytes {
            Some(limit) => {
                file.take(limit.saturating_add(1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|err| io_error("无法读取文件", err))?;
                if bytes.len() > limit {
                    return Err(SitesError::new("limit_exceeded", "文件超过大小限制"));
                }
            }
            None => {
                file.take(u64::MAX)
                    .read_to_end(&mut bytes)
                    .map_err(|err| io_error("无法读取文件", err))?;
            }
        }
        return Ok(Some(bytes));
    }
    Ok(None)
}

fn domains_json(domains: &[DomainConfig]) -> Value {
    Value::Array(
        domains
            .iter()
            .map(|domain| {
                json!({
                    "host": &domain.host,
                    "certificate": &domain.certificate,
                })
            })
            .collect(),
    )
}

fn entry_kind_str(kind: SiteEntryKind) -> &'static str {
    match kind {
        SiteEntryKind::Js => "js",
        SiteEntryKind::Wasm => "wasm",
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

fn invalid_path(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_path", message)
}

fn io_error(context: &str, err: std::io::Error) -> SitesError {
    SitesError::new("io_error", format!("{context}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const INDEX_JS: &str = "app.get(\"/\", function () { return \"a\"; });\n";

    fn write_site(sites_root: &Path, id: &str, host: &str) {
        let dir = sites_root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("site.toml"),
            format!(
                "base_url = \"https://{host}\"\n[[domains]]\nhost = \"{host}\"\n\n[databases.main]\ndriver = \"sqlite\"\ndsn = \"sqlite://{id}.db\"\n\n[settings]\ntitle = \"{id}\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), INDEX_JS).unwrap();
    }

    #[allow(unused_variables)]
    fn create_dir_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[allow(unused_variables)]
    fn create_file_symlink(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn workspace_lists_and_reads_site_files_without_exposing_config() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "b", "b.example.com");
        write_site(&sites_root, "a", "a.example.com");
        let a_dir = sites_root.join("a");
        std::fs::create_dir_all(a_dir.join("lib")).unwrap();
        std::fs::create_dir_all(a_dir.join("public")).unwrap();
        std::fs::write(a_dir.join("lib/x.js"), "module.exports = 1;\n").unwrap();
        let binary = [0u8, 159, 146, 150];
        std::fs::write(a_dir.join("public/logo.bin"), binary).unwrap();

        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let list = workspace.list_sites().unwrap();
        let ids: Vec<&str> = list["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| site["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["a", "b"]);
        assert_eq!(list["sites"][0]["valid"], true);
        assert_eq!(list["sites"][0]["entry_kind"], "js");
        assert_eq!(list["sites"][0]["base_url"], "https://a.example.com");

        let get = workspace.sites_get("a").unwrap();
        assert_eq!(get["id"], "a");
        assert_eq!(get["entry_kind"], "js");
        assert_eq!(get["revision"].as_str().unwrap().len(), 64);
        assert_eq!(get["draft"]["base_url"], "https://a.example.com");
        assert!(get["draft"]["runtime_timeout"].is_null());
        assert_eq!(get["draft"]["settings"]["title"], "a");
        assert_eq!(get["draft"]["domains"][0]["host"], "a.example.com");
        assert!(
            get["config_toml"]
                .as_str()
                .unwrap()
                .contains("[databases.main]")
        );
        assert!(get["draft"].get("databases").is_none());
        assert!(get.get("databases").is_none());

        let files = workspace.files_list("a").unwrap();
        let entries = files["files"].as_array().unwrap();
        let paths: Vec<&str> = entries
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect();
        assert!(paths.contains(&"index.js"));
        assert!(paths.contains(&"lib/x.js"));
        assert!(paths.contains(&"public/logo.bin"));
        assert!(!paths.contains(&"site.toml"));
        let logo = entries
            .iter()
            .find(|file| file["path"] == "public/logo.bin")
            .unwrap();
        assert_eq!(logo["kind"], "binary");
        assert_eq!(logo["editable"], false);
        assert_eq!(logo["size"], 4);

        let read = workspace.files_read("a", "index.js").unwrap();
        assert_eq!(read["path"], "index.js");
        assert_eq!(read["content"], INDEX_JS);
        assert_eq!(read["sha256"].as_str().unwrap().len(), 64);

        let err = workspace.files_read("a", "public/logo.bin").unwrap_err();
        assert_eq!(err.code, "invalid_argument");
    }

    #[test]
    fn workspace_lists_invalid_site_with_safe_error() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        write_site(&sites_root, "a", "a.example.com");
        let broken = sites_root.join("broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("index.js"), INDEX_JS).unwrap();
        std::fs::write(
            broken.join("site.toml"),
            "base_url = \"https://broken.example.com\"\n[[domains]]\nhost = \"broken.example.com\"\n[databases.main]\ndsn = \"secret-dsn-value\"\n",
        )
        .unwrap();
        let hidden = sites_root.join(".hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::copy(sites_root.join("a/site.toml"), hidden.join("site.toml")).unwrap();
        std::fs::write(hidden.join("index.js"), INDEX_JS).unwrap();

        let workspace = SitesWorkspace::new(sites_root, root.path().join("data"));
        let list = workspace.list_sites().unwrap();
        let sites = list["sites"].as_array().unwrap();
        let ids: Vec<&str> = sites
            .iter()
            .map(|site| site["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["a", "broken"]);
        let broken = sites.iter().find(|site| site["id"] == "broken").unwrap();
        assert_eq!(broken["valid"], false);
        assert!(broken.get("base_url").is_none());
        let error = broken["error"].as_str().unwrap();
        assert!(error.chars().count() <= 200);
        assert!(!error.contains("secret-dsn-value"));
    }

    #[test]
    fn workspace_rejects_symlinked_config_and_entry_without_following() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let external = root.path().join("external");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(
            external.join("site.toml"),
            "base_url = \"https://leaked.example.com\"\n[[domains]]\nhost = \"leaked.example.com\"\n",
        )
        .unwrap();
        std::fs::write(external.join("index.js"), INDEX_JS).unwrap();

        let victim = sites_root.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("index.js"), INDEX_JS).unwrap();
        if !create_file_symlink(&external.join("site.toml"), &victim.join("site.toml")) {
            return;
        }

        let workspace = SitesWorkspace::new(sites_root.clone(), root.path().join("data"));
        let list = workspace.list_sites().unwrap();
        let victim_entry = list["sites"]
            .as_array()
            .unwrap()
            .iter()
            .find(|site| site["id"] == "victim")
            .unwrap();
        assert_eq!(victim_entry["valid"], false);
        assert!(victim_entry.get("base_url").is_none());
        assert!(!victim_entry["error"].as_str().unwrap().contains("leaked"));
        let err = workspace.sites_get("victim").unwrap_err();
        assert_eq!(err.code, "invalid_path");
        assert!(!err.message.contains("leaked"));

        let entrylink = sites_root.join("entrylink");
        std::fs::create_dir_all(&entrylink).unwrap();
        std::fs::write(
            entrylink.join("site.toml"),
            "base_url = \"https://entrylink.example.com\"\n[[domains]]\nhost = \"entrylink.example.com\"\n",
        )
        .unwrap();
        if create_file_symlink(&external.join("index.js"), &entrylink.join("index.js")) {
            let list = workspace.list_sites().unwrap();
            let entry = list["sites"]
                .as_array()
                .unwrap()
                .iter()
                .find(|site| site["id"] == "entrylink")
                .unwrap();
            assert_eq!(entry["valid"], false);
            assert!(entry.get("base_url").is_none());
            let err = workspace.sites_get("entrylink").unwrap_err();
            assert_eq!(err.code, "invalid_path");
        }
    }

    #[test]
    fn workspace_rejects_symlinked_site_or_component() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let external = root.path().join("external");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("secret.txt"), "top-secret").unwrap();
        write_site(&sites_root, "a", "a.example.com");
        let a_dir = sites_root.join("a");
        std::fs::create_dir_all(a_dir.join("public")).unwrap();
        std::fs::write(a_dir.join("public/ok.css"), "body{}").unwrap();

        let escape = sites_root.join("escape");
        if !create_dir_symlink(&external, &escape) {
            return;
        }
        let public_link = a_dir.join("public/link");
        if !create_dir_symlink(&external, &public_link) {
            return;
        }

        let workspace = SitesWorkspace::new(sites_root.clone(), root.path().join("data"));
        let list = workspace.list_sites().unwrap();
        let ids: Vec<&str> = list["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| site["id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"a"));
        assert!(!ids.contains(&"escape"));
        assert!(workspace.files_list("escape").is_err());
        let err = workspace
            .files_read("a", "public/link/secret.txt")
            .unwrap_err();
        assert_eq!(err.code, "invalid_path");
        assert!(workspace.files_list("a").is_err());

        let leak = a_dir.join("public/leak.txt");
        if create_file_symlink(&external.join("secret.txt"), &leak) {
            let err = workspace.files_read("a", "public/leak.txt").unwrap_err();
            assert_eq!(err.code, "invalid_path");
        }
    }
}
