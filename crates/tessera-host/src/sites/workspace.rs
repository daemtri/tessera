use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cap_std::ambient_authority;
use cap_std::fs::{Dir, File, OpenOptions};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tessera_config::{
    CertificateChallenge, DeployConfig, DomainConfig, SharedKvEvictionPolicy, SiteConfig,
    SiteEntryKind, WasmMountSource, parse_site_config,
};
use tessera_js::sites::SitesError;

use super::config::{
    CertificateDraft, DatabaseDraft, DeployDraft, DnsDraft, DomainDraft, SharedKvDraft, SiteDraft,
    WasmDraft, WasmFsDraft, WasmMountDraft, draft_to_toml, revision_of_toml,
};
use super::policy::{
    MAX_PATH_BYTES, MAX_PATH_SEGMENTS, is_editable_file, is_valid_segment, validate_site_file_path,
    validate_site_id,
};
use super::transaction::ChangeSet;
use super::upload::UploadSession;
use super::validate::validate_snapshot;
use super::{
    MAX_FILE_BYTES, MAX_SITE_FILES, MAX_SITE_TOTAL_BYTES, MAX_TEXT_EDIT_BYTES, unique_token,
};

const STARTER_INDEX_JS: &str = "app.get(\"/\", function () { return \"site ready\"; });\n";

pub(crate) struct WorkspaceState {
    pub(crate) uploads: BTreeMap<String, UploadSession>,
}

pub(crate) struct SitesWorkspace {
    pub(crate) sites_root: PathBuf,
    pub(crate) data_dir: PathBuf,
    pub(crate) state: Mutex<WorkspaceState>,
    mutation_lock: Mutex<()>,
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
            mutation_lock: Mutex::new(()),
        }
    }

    pub(super) fn lock_mutations(&self) -> std::sync::MutexGuard<'_, ()> {
        self.mutation_lock
            .lock()
            .unwrap_or_else(|err| err.into_inner())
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
        let revision = revision_of_toml(&config_toml);
        let raw_toml: toml::Value = toml::from_str(&config_toml)
            .map_err(|_| SitesError::new("invalid_config", "site.toml 解析失败"))?;
        let runtime_timeout = raw_toml
            .get("runtime_timeout")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let draft = draft_from_config(config, &raw_toml, runtime_timeout);
        let draft = serde_json::to_value(&draft)
            .map_err(|_| SitesError::new("io_error", "无法序列化站点草稿"))?;
        Ok(json!({
            "id": id,
            "config_toml": config_toml,
            "revision": revision,
            "entry_kind": entry_kind_str(entry),
            "draft": draft,
        }))
    }

    pub(crate) fn sites_create(&self, id: &str, draft: SiteDraft) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        validate_site_id(id)?;
        let root_path = canonicalize_sites_root(&self.sites_root)?;
        let root = open_root_dir(&root_path)?;
        match root.symlink_metadata(id) {
            Ok(_) => return Err(SitesError::new("already_exists", "站点已存在")),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("无法读取站点目录信息", err)),
        }
        let config_toml = draft_to_toml(id, &draft, None)?;
        let revision = revision_of_toml(&config_toml);
        let mut snapshot = TempSnapshot::create(&root, &root_path)?;
        snapshot.write_file("site.toml", config_toml.as_bytes())?;
        snapshot.write_file("index.js", STARTER_INDEX_JS.as_bytes())?;
        validate_snapshot(&snapshot.site_path, id, &self.sites_root)?;

        match root.symlink_metadata(id) {
            Ok(_) => return Err(SitesError::new("already_exists", "站点已存在")),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("无法读取站点目录信息", err)),
        }
        snapshot.close_site();
        let relative = snapshot.relative_site_dir();
        root.rename(&relative, &root, Path::new(id))
            .map_err(|err| io_error("无法创建站点目录", err))?;
        Ok(json!({ "id": id, "revision": revision }))
    }

    pub(crate) fn sites_update_config(
        &self,
        id: &str,
        draft: SiteDraft,
        expected_revision: &str,
    ) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let root_path = canonicalize_sites_root(&self.sites_root)?;
        let root = open_root_dir(&root_path)?;
        let site = open_site_dir(&root_path, id)?;
        let (existing_toml, current_revision) = read_config_text(&site)?;
        if current_revision != expected_revision {
            return Err(SitesError::new(
                "conflict",
                "site.toml 已被修改，请刷新后重试",
            ));
        }
        let new_toml = draft_to_toml(id, &draft, Some(&existing_toml))?;
        let new_revision = revision_of_toml(&new_toml);
        let snapshot = TempSnapshot::create(&root, &root_path)?;
        copy_confined_site_files(&site, &snapshot)?;
        snapshot.write_file("site.toml", new_toml.as_bytes())?;
        validate_snapshot(&snapshot.site_path, id, &self.sites_root)?;

        let mut changes = ChangeSet::new();
        changes.set_config_toml(new_toml);
        super::transaction::apply_change_set(&self.sites_root, &self.data_dir, id, changes, None)?;
        Ok(json!({ "id": id, "revision": new_revision }))
    }

    pub(crate) fn sites_save_raw_config(
        &self,
        id: &str,
        config_toml: &str,
        expected_revision: &str,
    ) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let root_path = canonicalize_sites_root(&self.sites_root)?;
        let root = open_root_dir(&root_path)?;
        let site = open_site_dir(&root_path, id)?;
        let (_existing_toml, current_revision) = read_config_text(&site)?;
        if current_revision != expected_revision {
            return Err(SitesError::new(
                "conflict",
                "site.toml 已被修改，请刷新后重试",
            ));
        }
        if config_toml.len() > MAX_FILE_BYTES {
            return Err(SitesError::new("limit_exceeded", "site.toml 超过大小限制"));
        }
        let new_revision = revision_of_toml(config_toml);
        let snapshot = TempSnapshot::create(&root, &root_path)?;
        copy_confined_site_files(&site, &snapshot)?;
        snapshot.write_file("site.toml", config_toml.as_bytes())?;
        validate_snapshot(&snapshot.site_path, id, &self.sites_root)?;

        let mut changes = ChangeSet::new();
        changes.set_config_toml(config_toml.to_string());
        super::transaction::apply_change_set(&self.sites_root, &self.data_dir, id, changes, None)?;
        Ok(json!({ "id": id, "revision": new_revision }))
    }

    pub(crate) fn sites_delete(&self, id: &str, confirm_id: &str) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        validate_site_id(id)?;
        if confirm_id != id {
            return Err(SitesError::new(
                "invalid_argument",
                "确认 ID 与要删除的站点 ID 不一致",
            ));
        }
        let root = open_root_dir(&self.sites_root)?;
        open_site_dir(&self.sites_root, id)?;
        ensure_internal_dirs(&root, &[".tessera-admin", "trash"])?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or_default();
        let trash_name = format!("{timestamp}-{}-{id}", unique_token());
        let trash_rel = PathBuf::from(".tessera-admin")
            .join("trash")
            .join(&trash_name);
        root.rename(Path::new(id), &root, &trash_rel)
            .map_err(|err| io_error("无法删除站点目录", err))?;
        Ok(json!({ "id": id }))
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

        for root_name in ["lib", "templates", "public", "frontend"] {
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

    pub(crate) fn files_write(
        &self,
        id: &str,
        path: &str,
        content: &str,
        expected_sha256: Option<&str>,
    ) -> Result<Value, SitesError> {
        let normalized = validate_site_file_path(path)?;
        if !is_editable_file(&normalized) {
            return Err(SitesError::new("invalid_argument", "文件不是可编辑文本"));
        }
        let content_bytes = content.as_bytes();
        if content_bytes.len() > MAX_TEXT_EDIT_BYTES {
            return Err(SitesError::new("limit_exceeded", "文本文件超过大小限制"));
        }
        let _mutation = self.lock_mutations();
        let site = self.open_site(id)?;
        let segments: Vec<&str> = normalized.split('/').collect();
        match read_regular_file(&site, &segments, Some(MAX_FILE_BYTES)) {
            Ok(Some(bytes)) => {
                let current = sha256_hex(&bytes);
                match expected_sha256 {
                    Some(expected) if expected == current => {}
                    _ => {
                        return Err(SitesError::new("conflict", "文件已被修改，请刷新后重试"));
                    }
                }
            }
            Ok(None) => {
                if expected_sha256.is_some() {
                    return Err(SitesError::new("conflict", "文件已被修改，请刷新后重试"));
                }
            }
            Err(err)
                if err.code == "invalid_path"
                    && target_is_existing_directory(&site, &segments)? =>
            {
                return Err(SitesError::new("conflict", "目标路径已被占用"));
            }
            Err(err) => return Err(err),
        }
        let new_sha = sha256_hex(content_bytes);
        let mut upserts = BTreeMap::new();
        upserts.insert(normalized.clone(), content_bytes.to_vec());
        let deletes = BTreeSet::new();
        validate_change_snapshot(&self.sites_root, id, &upserts, &deletes)?;

        let mut changes = ChangeSet::new();
        changes.upsert(&normalized, content_bytes.to_vec())?;
        super::transaction::apply_change_set(&self.sites_root, &self.data_dir, id, changes, None)?;
        Ok(json!({
            "path": normalized,
            "sha256": new_sha,
        }))
    }

    pub(crate) fn files_delete(
        &self,
        id: &str,
        path: &str,
        expected_sha256: Option<&str>,
    ) -> Result<Value, SitesError> {
        let normalized = validate_site_file_path(path)?;
        let _mutation = self.lock_mutations();
        let site = self.open_site(id)?;
        let segments: Vec<&str> = normalized.split('/').collect();
        let existing = read_regular_file(&site, &segments, Some(MAX_FILE_BYTES))?
            .ok_or_else(|| SitesError::new("not_found", "文件不存在"))?;
        if let Some(expected) = expected_sha256
            && expected != sha256_hex(&existing)
        {
            return Err(SitesError::new("conflict", "文件已被修改，请刷新后重试"));
        }
        let mut deletes = BTreeSet::new();
        deletes.insert(normalized.clone());
        let upserts = BTreeMap::new();
        validate_change_snapshot(&self.sites_root, id, &upserts, &deletes)?;

        let mut changes = ChangeSet::new();
        changes.delete(&normalized)?;
        super::transaction::apply_change_set(&self.sites_root, &self.data_dir, id, changes, None)?;
        Ok(json!({}))
    }

    fn open_root(&self) -> Result<Dir, SitesError> {
        open_root_dir(&self.sites_root)
    }

    fn open_site(&self, id: &str) -> Result<Dir, SitesError> {
        open_site_dir(&self.sites_root, id)
    }
}

struct TempSnapshot {
    tx_name: String,
    site_path: PathBuf,
    root: Option<Dir>,
    admin: Option<Dir>,
    tmp: Option<Dir>,
    site: Option<Dir>,
}

impl TempSnapshot {
    fn create(root: &Dir, root_path: &Path) -> Result<Self, SitesError> {
        let tx_name = unique_token();
        let root_handle = root
            .try_clone()
            .map_err(|err| io_error("无法访问站点根目录", err))?;
        let admin = ensure_internal_dir(root, &[".tessera-admin"])?;
        let tmp = ensure_internal_dir(&admin, &["tmp"])?;
        let tx = ensure_internal_dir(&tmp, &[tx_name.as_str()])?;
        let site = ensure_internal_dir(&tx, &["site"])?;
        drop(tx);
        let site_path = root_path
            .join(".tessera-admin")
            .join("tmp")
            .join(&tx_name)
            .join("site");
        Ok(Self {
            tx_name,
            site_path,
            root: Some(root_handle),
            admin: Some(admin),
            tmp: Some(tmp),
            site: Some(site),
        })
    }

    fn relative_site_dir(&self) -> PathBuf {
        PathBuf::from(".tessera-admin")
            .join("tmp")
            .join(&self.tx_name)
            .join("site")
    }

    fn close_site(&mut self) {
        self.site.take();
    }

    fn write_file(&self, relative: &str, bytes: &[u8]) -> Result<(), SitesError> {
        let segments: Vec<&str> = relative.split('/').collect();
        if segments.is_empty()
            || segments
                .iter()
                .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
        {
            return Err(invalid_path("快照路径无效"));
        }
        let (file_name, parent_segments) = segments
            .split_last()
            .ok_or_else(|| invalid_path("快照路径无效"))?;
        let site = self
            .site
            .as_ref()
            .ok_or_else(|| SitesError::new("io_error", "快照已关闭"))?;
        let mut current = site
            .try_clone()
            .map_err(|err| io_error("无法访问快照目录", err))?;
        for segment in parent_segments {
            match current.symlink_metadata(segment) {
                Ok(meta) => {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(invalid_path("快照路径分量必须是普通目录"));
                    }
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    current
                        .create_dir(segment)
                        .map_err(|err| io_error("无法创建快照目录", err))?;
                }
                Err(err) => return Err(io_error("无法读取快照目录信息", err)),
            }
            current = current
                .open_dir(segment)
                .map_err(|err| io_error("无法打开快照目录", err))?;
        }
        let mut file = current
            .open_with(file_name, &OpenOptions::new().write(true).create_new(true))
            .map_err(|err| io_error("无法创建快照文件", err))?;
        std::io::Write::write_all(&mut file, bytes)
            .map_err(|err| io_error("无法写入快照文件", err))?;
        Ok(())
    }
}

impl Drop for TempSnapshot {
    fn drop(&mut self) {
        self.site.take();
        if let Some(tmp) = self.tmp.take() {
            let _ = tmp.remove_dir_all(&self.tx_name);
        }
        if let Some(admin) = self.admin.take() {
            let _ = admin.remove_dir("tmp");
        }
        if let Some(root) = self.root.take() {
            let _ = root.remove_dir(".tessera-admin");
        }
    }
}

pub(super) fn target_is_existing_directory(
    site: &Dir,
    segments: &[&str],
) -> Result<bool, SitesError> {
    if segments.is_empty() {
        return Ok(false);
    }
    let mut current = site
        .try_clone()
        .map_err(|err| io_error("无法访问站点目录", err))?;
    for (index, segment) in segments.iter().enumerate() {
        let meta = match current.symlink_metadata(segment) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(io_error("无法读取站点文件信息", err)),
        };
        if meta.file_type().is_symlink() {
            return Ok(false);
        }
        if index + 1 == segments.len() {
            return Ok(meta.is_dir());
        }
        if !meta.is_dir() {
            return Ok(false);
        }
        current = current
            .open_dir(segment)
            .map_err(|err| io_error("无法打开站点目录", err))?;
    }
    Ok(false)
}

pub(super) fn read_config_text(site: &Dir) -> Result<(String, String), SitesError> {
    let bytes = read_regular_file(site, &["site.toml"], Some(MAX_FILE_BYTES))?
        .ok_or_else(|| SitesError::new("invalid_config", "缺少 site.toml"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| SitesError::new("invalid_config", "site.toml 不是有效 UTF-8"))?;
    let revision = revision_of_toml(&text);
    Ok((text, revision))
}

fn copy_confined_site_files(site: &Dir, snapshot: &TempSnapshot) -> Result<(), SitesError> {
    let files = collect_confined_site_files(site)?;
    for (path, bytes) in files {
        snapshot.write_file(&path, &bytes)?;
    }
    Ok(())
}

fn collect_confined_site_files(site: &Dir) -> Result<BTreeMap<String, Vec<u8>>, SitesError> {
    let mut files = BTreeMap::new();
    let mut total_bytes: usize = 0;
    for name in ["index.js", "index.wasm"] {
        if !collect_confined_root_file(site, name, &mut files, &mut total_bytes)? {
            continue;
        }
    }
    for root_name in ["lib", "templates", "public", "frontend"] {
        match site.symlink_metadata(root_name) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid_path("站点资源目录必须是普通目录"));
                }
                let dir = site
                    .open_dir(root_name)
                    .map_err(|err| io_error("无法打开站点目录", err))?;
                collect_confined_dir_files(site, &dir, root_name, &mut files, &mut total_bytes)?;
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("无法读取站点目录信息", err)),
        }
    }
    Ok(files)
}

/// Build a private snapshot of the current site with the given upserts and
/// deletions applied, then validate the complete snapshot.
pub(super) fn validate_change_snapshot(
    sites_root: &Path,
    id: &str,
    upserts: &BTreeMap<String, Vec<u8>>,
    deletes: &BTreeSet<String>,
) -> Result<(), SitesError> {
    let root_path = canonicalize_sites_root(sites_root)?;
    let root = open_root_dir(&root_path)?;
    let site = open_site_dir(sites_root, id)?;
    let config_toml = read_regular_file(&site, &["site.toml"], Some(MAX_FILE_BYTES))?
        .ok_or_else(|| SitesError::new("invalid_config", "缺少 site.toml"))?;
    let mut files = collect_confined_site_files(&site)?;
    for path in deletes {
        if path == "site.toml" {
            return Err(invalid_path("site.toml 只能经配置接口写入"));
        }
        validate_site_file_path(path)?;
        files.remove(path);
    }
    for (path, bytes) in upserts {
        if path == "site.toml" {
            return Err(invalid_path("site.toml 只能经配置接口写入"));
        }
        validate_site_file_path(path)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(SitesError::new("limit_exceeded", "站点文件超过大小限制"));
        }
        files.insert(path.clone(), bytes.clone());
    }
    if files.len() > MAX_SITE_FILES {
        return Err(SitesError::new("limit_exceeded", "站点文件数量超过限制"));
    }
    let mut total_bytes: usize = 0;
    for bytes in files.values() {
        total_bytes = total_bytes.saturating_add(bytes.len());
    }
    if total_bytes > MAX_SITE_TOTAL_BYTES {
        return Err(SitesError::new("limit_exceeded", "站点文件总大小超过限制"));
    }
    let snapshot = TempSnapshot::create(&root, &root_path)?;
    for (path, bytes) in &files {
        snapshot.write_file(path, bytes)?;
    }
    snapshot.write_file("site.toml", &config_toml)?;
    validate_snapshot(&snapshot.site_path, id, sites_root)?;
    Ok(())
}

fn collect_confined_root_file(
    site: &Dir,
    name: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    total_bytes: &mut usize,
) -> Result<bool, SitesError> {
    match site.symlink_metadata(name) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid_path("站点入口必须是普通文件"));
            }
            let bytes = read_regular_file(site, &[name], Some(MAX_FILE_BYTES))?
                .ok_or_else(|| io_error("站点文件消失", std::io::Error::other("missing")))?;
            record_snapshot_memory(name, &bytes, files, total_bytes)?;
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io_error("无法读取站点文件信息", err)),
    }
}

fn collect_confined_dir_files(
    site: &Dir,
    dir: &Dir,
    prefix: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
    total_bytes: &mut usize,
) -> Result<(), SitesError> {
    let entries = dir
        .entries()
        .map_err(|err| io_error("无法读取站点目录", err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error("无法读取站点目录项", err))?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        let file_type = entry
            .file_type()
            .map_err(|err| io_error("无法检查站点目录项", err))?;
        if file_type.is_symlink() {
            return Err(invalid_path("路径中不允许符号链接"));
        }
        let rel = format!("{prefix}/{name}");
        if file_type.is_dir() {
            let descend = matches!(prefix, "lib" | "public" | "frontend")
                || prefix.starts_with("lib/")
                || prefix.starts_with("public/")
                || prefix.starts_with("frontend/");
            if descend {
                let segments: Vec<&str> = rel.split('/').collect();
                if segments.len() < MAX_PATH_SEGMENTS
                    && segments.iter().all(|segment| is_valid_segment(segment))
                    && rel.len() <= MAX_PATH_BYTES
                {
                    let sub = entry
                        .open_dir()
                        .map_err(|err| io_error("无法打开站点目录", err))?;
                    collect_confined_dir_files(site, &sub, &rel, files, total_bytes)?;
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
        let segments: Vec<&str> = rel.split('/').collect();
        let bytes = read_regular_file(site, &segments, Some(MAX_FILE_BYTES))?
            .ok_or_else(|| io_error("站点文件消失", std::io::Error::other("missing")))?;
        record_snapshot_memory(&rel, &bytes, files, total_bytes)?;
    }
    Ok(())
}

fn record_snapshot_memory(
    path: &str,
    bytes: &[u8],
    files: &mut BTreeMap<String, Vec<u8>>,
    total_bytes: &mut usize,
) -> Result<(), SitesError> {
    if files.len() + 1 > MAX_SITE_FILES {
        return Err(SitesError::new("limit_exceeded", "站点文件数量超过限制"));
    }
    let new_total = total_bytes.saturating_add(bytes.len());
    if new_total > MAX_SITE_TOTAL_BYTES {
        return Err(SitesError::new("limit_exceeded", "站点文件总大小超过限制"));
    }
    *total_bytes = new_total;
    files.insert(path.to_string(), bytes.to_vec());
    Ok(())
}

pub(super) fn canonicalize_sites_root(sites_root: &Path) -> Result<PathBuf, SitesError> {
    std::fs::canonicalize(sites_root).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            SitesError::new("not_found", "站点根目录不存在")
        } else {
            io_error("无法解析站点根目录", err)
        }
    })
}

pub(super) fn open_root_dir(sites_root: &Path) -> Result<Dir, SitesError> {
    let root_path = canonicalize_sites_root(sites_root)?;
    Dir::open_ambient_dir(&root_path, ambient_authority())
        .map_err(|err| io_error("无法打开站点根目录", err))
}

pub(super) fn open_site_dir(sites_root: &Path, id: &str) -> Result<Dir, SitesError> {
    validate_site_id(id)?;
    let root = open_root_dir(sites_root)?;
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

pub(super) fn ensure_internal_dir(root: &Dir, segments: &[&str]) -> Result<Dir, SitesError> {
    let mut current = root
        .try_clone()
        .map_err(|err| io_error("无法访问站点根目录", err))?;
    for segment in segments {
        match current.symlink_metadata(segment) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid_path("内部目录必须是普通目录"));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                current
                    .create_dir(segment)
                    .map_err(|err| io_error("无法创建内部目录", err))?;
            }
            Err(err) => return Err(io_error("无法读取内部目录信息", err)),
        }
        current = current
            .open_dir(segment)
            .map_err(|err| io_error("无法打开内部目录", err))?;
    }
    Ok(current)
}

pub(super) fn ensure_internal_dirs(root: &Dir, segments: &[&str]) -> Result<(), SitesError> {
    ensure_internal_dir(root, segments).map(|_| ())
}

pub(super) fn load_site_from_dir(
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
            let descend = matches!(prefix, "lib" | "public" | "frontend")
                || prefix.starts_with("lib/")
                || prefix.starts_with("public/")
                || prefix.starts_with("frontend/");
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

pub(super) fn read_regular_file(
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
                    "path": &domain.path,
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

fn non_empty_secret(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn raw_str_at(root: &toml::Value, keys: &[&str]) -> Option<String> {
    let mut value = root;
    for key in keys {
        value = value.as_table()?.get(*key)?;
    }
    value.as_str().map(str::to_string)
}

fn raw_u64_at(root: &toml::Value, keys: &[&str]) -> Option<u64> {
    let mut value = root;
    for key in keys {
        value = value.as_table()?.get(*key)?;
    }
    value
        .as_integer()
        .and_then(|number| u64::try_from(number).ok())
}

fn draft_from_config(
    config: SiteConfig,
    raw_toml: &toml::Value,
    runtime_timeout: Option<String>,
) -> SiteDraft {
    let certificates = config
        .certificates
        .iter()
        .map(|(name, certificate)| {
            let (zone, dns) = match &certificate.challenge {
                CertificateChallenge::Dns01 { zone, dns } => (
                    Some(zone.clone()),
                    Some(DnsDraft {
                        dns_type: Some(dns.provider.clone()),
                        access_key_id: non_empty_secret(&dns.access_key_id),
                        access_key_secret: non_empty_secret(&dns.access_key_secret),
                        secret_id: non_empty_secret(&dns.secret_id),
                        secret_key: non_empty_secret(&dns.secret_key),
                        endpoint: dns.endpoint.clone(),
                        ttl: Some(dns.ttl),
                    }),
                ),
                CertificateChallenge::Http01 | CertificateChallenge::TlsAlpn01 => (None, None),
            };
            let deploy = match &certificate.deploy {
                DeployConfig::Local => DeployDraft {
                    driver: Some("local".to_string()),
                    listener_id: None,
                    region: None,
                    default: None,
                    access_key_id: None,
                    access_key_secret: None,
                },
                DeployConfig::AliyunAlb {
                    listener_id,
                    region,
                    default,
                    access_key_id,
                    access_key_secret,
                } => DeployDraft {
                    driver: Some("aliyun-alb".to_string()),
                    listener_id: Some(listener_id.clone()),
                    region: Some(region.clone()),
                    default: Some(*default),
                    access_key_id: non_empty_secret(access_key_id),
                    access_key_secret: non_empty_secret(access_key_secret),
                },
            };
            (
                name.clone(),
                CertificateDraft {
                    challenge: Some(certificate.challenge.method().to_string()),
                    zone,
                    extra_domains: certificate.extra_domains.clone(),
                    dns,
                    deploy: Some(deploy),
                },
            )
        })
        .collect::<BTreeMap<_, _>>();

    let databases = config
        .databases
        .iter()
        .map(|(name, database)| {
            let conn_max_lifetime =
                raw_str_at(raw_toml, &["databases", name.as_str(), "conn_max_lifetime"]);
            let conn_max_idle_time = raw_str_at(
                raw_toml,
                &["databases", name.as_str(), "conn_max_idle_time"],
            );
            (
                name.clone(),
                DatabaseDraft {
                    driver: Some(database.driver.clone()),
                    dsn: Some(database.dsn.clone()),
                    read_dsns: database.read_dsns.clone(),
                    default: Some(database.default),
                    max_open_conns: Some(database.max_open_conns),
                    max_idle_conns: Some(database.max_idle_conns),
                    conn_max_lifetime,
                    conn_max_idle_time,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();

    let wasm = config.wasm.as_ref().map(|wasm| {
        let schedule_interval = raw_str_at(raw_toml, &["wasm", "schedule_interval"]);
        let mounts = wasm
            .mounts
            .iter()
            .map(|mount| WasmMountDraft {
                guest: Some(mount.guest.clone()),
                path: Some(format!(
                    "{}{}",
                    match mount.source {
                        WasmMountSource::Site => "site:",
                        WasmMountSource::Data => "data:",
                    },
                    mount.path.to_string_lossy().replace('\\', "/")
                )),
                writable: mount.writable,
            })
            .collect::<Vec<_>>();
        let shared_kv = wasm.shared_kv.as_ref().map(|kv| {
            let default_ttl = raw_str_at(raw_toml, &["wasm", "shared_kv", "default_ttl"]);
            SharedKvDraft {
                max_entries: kv.max_entries,
                max_bytes: kv.max_bytes,
                eviction: Some(
                    match kv.eviction {
                        SharedKvEvictionPolicy::Lru => "lru",
                        SharedKvEvictionPolicy::TinyLfu => "tiny-lfu",
                    }
                    .to_string(),
                ),
                default_ttl,
                max_key_bytes: kv.max_key_bytes,
                max_value_bytes: kv.max_value_bytes,
            }
        });
        WasmDraft {
            max_memory_bytes: raw_u64_at(raw_toml, &["wasm", "max_memory_bytes"]),
            fuel: wasm.fuel,
            schedule_interval,
            workers: raw_u64_at(raw_toml, &["wasm", "workers"])
                .and_then(|value| u32::try_from(value).ok()),
            env: wasm.env.clone(),
            fs: if mounts.is_empty() {
                None
            } else {
                Some(WasmFsDraft { mounts })
            },
            shared_kv,
        }
    });

    SiteDraft {
        base_url: config.base_url,
        default: config.default,
        runtime_timeout,
        domains: config
            .domains
            .iter()
            .map(|domain| DomainDraft {
                host: domain.host.clone(),
                path: Some(domain.path.clone()),
                certificate: domain.certificate.clone(),
            })
            .collect(),
        settings: config.settings,
        certificates: Some(certificates),
        databases: Some(databases),
        wasm,
    }
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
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
    use crate::sites::config::{DomainDraft, SiteDraft};
    use crate::sites::transaction::{ChangeSet, apply_change_set};
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use tessera_config::load_site_config;

    const INDEX_JS: &str = "app.get(\"/\", function () { return \"a\"; });\n";

    fn draft(
        base_url: &str,
        hosts: &[&str],
        default: bool,
        runtime_timeout: Option<&str>,
        settings: &[(&str, &str)],
    ) -> SiteDraft {
        SiteDraft {
            base_url: base_url.to_string(),
            default,
            runtime_timeout: runtime_timeout.map(str::to_string),
            domains: hosts
                .iter()
                .map(|host| DomainDraft {
                    host: host.to_string(),
                    path: None,
                    certificate: None,
                })
                .collect(),
            settings: settings
                .iter()
                .map(|(key, value)| {
                    (
                        key.to_string(),
                        serde_json::Value::String(value.to_string()),
                    )
                })
                .collect(),
            certificates: None,
            databases: None,
            wasm: None,
        }
    }

    fn read_dir_names(path: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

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

    fn write_site_toml(sites_root: &Path, id: &str, config_toml: &str) {
        let dir = sites_root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("site.toml"), config_toml).unwrap();
        std::fs::write(dir.join("index.js"), INDEX_JS).unwrap();
    }

    fn path_draft(base_url: &str, domains: &[(&str, &str, Option<&str>)]) -> SiteDraft {
        SiteDraft {
            base_url: base_url.to_string(),
            default: false,
            runtime_timeout: None,
            domains: domains
                .iter()
                .map(|(host, path, certificate)| DomainDraft {
                    host: (*host).to_string(),
                    path: Some((*path).to_string()),
                    certificate: certificate.map(str::to_string),
                })
                .collect(),
            settings: serde_json::Map::new(),
            certificates: None,
            databases: None,
            wasm: None,
        }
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
        assert_eq!(get["draft"]["databases"]["main"]["driver"], "sqlite");
        assert_eq!(get["draft"]["databases"]["main"]["dsn"], "sqlite://a.db");
        assert!(get["draft"]["certificates"].as_object().unwrap().is_empty());
        assert!(get["draft"]["wasm"].is_null());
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

    #[test]
    fn create_site_writes_valid_starter_and_rejects_duplicates() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "existing", "existing.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let result = workspace
            .sites_create(
                "new",
                draft(
                    "https://new.example.com",
                    &["new.example.com"],
                    false,
                    Some("2s"),
                    &[("k", "v")],
                ),
            )
            .unwrap();
        assert_eq!(result["id"], "new");
        let revision = result["revision"].as_str().unwrap();
        assert_eq!(revision.len(), 64);
        assert_eq!(
            revision,
            sha256_hex(&std::fs::read(sites_root.join("new/site.toml")).unwrap())
        );

        let loaded = load_site_config(&sites_root.join("new")).unwrap();
        assert_eq!(loaded.config.base_url, "https://new.example.com");
        assert_eq!(loaded.config.settings["k"], "v");
        assert_eq!(
            std::fs::read_to_string(sites_root.join("new/index.js")).unwrap(),
            "app.get(\"/\", function () { return \"site ready\"; });\n"
        );

        let duplicate = workspace
            .sites_create(
                "new",
                draft(
                    "https://new2.example.com",
                    &["new2.example.com"],
                    false,
                    None,
                    &[],
                ),
            )
            .unwrap_err();
        assert_eq!(duplicate.code, "already_exists");

        let host_conflict = workspace
            .sites_create(
                "dup",
                draft(
                    "https://existing.example.com",
                    &["existing.example.com"],
                    false,
                    None,
                    &[],
                ),
            )
            .unwrap_err();
        assert_eq!(host_conflict.code, "validation_failed");
        assert!(!sites_root.join("dup").exists());

        workspace
            .sites_create(
                "firstdef",
                draft(
                    "https://firstdef.example.com",
                    &["firstdef.example.com"],
                    true,
                    None,
                    &[],
                ),
            )
            .unwrap();
        let default_conflict = workspace
            .sites_create(
                "seconddef",
                draft(
                    "https://seconddef.example.com",
                    &["seconddef.example.com"],
                    true,
                    None,
                    &[],
                ),
            )
            .unwrap_err();
        assert_eq!(default_conflict.code, "validation_failed");
        assert!(!sites_root.join("seconddef").exists());
    }

    #[test]
    fn update_config_preserves_advanced_sections_and_checks_revision() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        let site_dir = sites_root.join("app");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(
            site_dir.join("site.toml"),
            r#"base_url = "https://app.example.com"
default = false
runtime_timeout = "1s"
[[domains]]
host = "app.example.com"
certificate = "web"

[certificates.web]
zone = "example.com"
extra_domains = ["static.example.com"]

[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"

[certificates.web.deploy]
driver = "local"

[databases.main]
driver = "sqlite"
dsn = "sqlite://app.db"

[settings]
title = "before"
"#,
        )
        .unwrap();
        std::fs::write(site_dir.join("index.js"), INDEX_JS).unwrap();
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let old_revision = workspace.sites_get("app").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let update = SiteDraft {
            base_url: "https://www.app.example.com".to_string(),
            default: false,
            runtime_timeout: Some("3s".to_string()),
            domains: vec![
                DomainDraft {
                    host: "app.example.com".to_string(),
                    path: None,
                    certificate: Some("web".to_string()),
                },
                DomainDraft {
                    host: "www.app.example.com".to_string(),
                    path: None,
                    certificate: Some("web".to_string()),
                },
            ],
            settings: serde_json::from_value(json!({"title": "after", "nested": {"n": 1}}))
                .unwrap(),
            certificates: None,
            databases: None,
            wasm: None,
        };
        let updated = workspace
            .sites_update_config("app", update, &old_revision)
            .unwrap();
        assert_eq!(updated["id"], "app");
        let new_revision = updated["revision"].as_str().unwrap().to_string();
        assert_eq!(new_revision.len(), 64);
        assert_ne!(new_revision, old_revision);

        let config_toml = std::fs::read_to_string(site_dir.join("site.toml")).unwrap();
        assert_eq!(new_revision, sha256_hex(config_toml.as_bytes()));
        let loaded = load_site_config(&site_dir).unwrap();
        assert_eq!(loaded.config.base_url, "https://www.app.example.com");
        assert_eq!(
            loaded.config.runtime_timeout,
            std::time::Duration::from_secs(3)
        );
        assert_eq!(loaded.config.domains.len(), 2);
        assert_eq!(loaded.config.domains[1].host, "www.app.example.com");
        assert_eq!(loaded.config.settings["title"], "after");
        assert_eq!(loaded.config.settings["nested"]["n"], 1);
        assert_eq!(loaded.config.databases["main"].driver, "sqlite");
        match &loaded.config.certificates["web"].challenge {
            tessera_config::CertificateChallenge::Dns01 { zone, .. } => {
                assert_eq!(zone, "example.com")
            }
            other => panic!("expected dns-01 challenge, got {other:?}"),
        }
        assert!(config_toml.contains("[databases.main]"));
        assert!(config_toml.contains("[certificates.web]"));
        assert_eq!(
            workspace.sites_get("app").unwrap()["revision"],
            new_revision
        );

        let stale = workspace
            .sites_update_config(
                "app",
                draft(
                    "https://www.app.example.com",
                    &["www.app.example.com"],
                    false,
                    None,
                    &[("title", "stale")],
                ),
                &old_revision,
            )
            .unwrap_err();
        assert_eq!(stale.code, "conflict");
        assert_eq!(
            std::fs::read(site_dir.join("site.toml")).unwrap(),
            config_toml.as_bytes()
        );
    }

    #[test]
    fn draft_round_trips_certificates_databases_and_settings() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site_toml(
            &sites_root,
            "full",
            r#"base_url = "https://full.example.com"
default = false
runtime_timeout = "2s"

[[domains]]
host = "full.example.com"
certificate = "web"

[[domains]]
host = "api.example.com"
certificate = "api"

[certificates.web]
challenge = "dns-01"
zone = "example.com"
extra_domains = ["static.example.com"]

[certificates.web.dns]
type = "aliyun"
access_key_id = "dns-id"
access_key_secret = "dns-secret"
endpoint = "https://alidns.example.com"
ttl = 900

[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = "lsn-123"
region = "cn-hangzhou"
default = true
access_key_id = "alb-id"
access_key_secret = "alb-secret"

[certificates.api]
challenge = "http-01"

[certificates.api.deploy]
driver = "local"

[databases.main]
driver = "postgres"
dsn = "postgres://main"
read_dsns = ["postgres://read1", "postgres://read2"]
default = true
max_open_conns = 20
max_idle_conns = 4
conn_max_lifetime = "15m"
conn_max_idle_time = "90s"

[databases.cache]
driver = "sqlite"
dsn = "sqlite://cache.db"

[settings]
title = "full"
"#,
        );
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);
        let get = workspace.sites_get("full").unwrap();
        let draft_json = get["draft"].clone();

        assert_eq!(draft_json["certificates"]["web"]["challenge"], "dns-01");
        assert_eq!(draft_json["certificates"]["web"]["zone"], "example.com");
        assert_eq!(
            draft_json["certificates"]["web"]["extra_domains"][0],
            "static.example.com"
        );
        assert_eq!(draft_json["certificates"]["web"]["dns"]["type"], "aliyun");
        assert_eq!(
            draft_json["certificates"]["web"]["dns"]["access_key_secret"],
            "dns-secret"
        );
        assert_eq!(draft_json["certificates"]["web"]["dns"]["ttl"], 900);
        assert_eq!(
            draft_json["certificates"]["web"]["deploy"]["driver"],
            "aliyun-alb"
        );
        assert_eq!(
            draft_json["certificates"]["web"]["deploy"]["listener_id"],
            "lsn-123"
        );
        assert_eq!(
            draft_json["certificates"]["web"]["deploy"]["access_key_secret"],
            "alb-secret"
        );
        assert_eq!(draft_json["certificates"]["api"]["challenge"], "http-01");
        assert!(draft_json["certificates"]["api"]["zone"].is_null());
        assert!(draft_json["certificates"]["api"]["dns"].is_null());
        assert_eq!(
            draft_json["certificates"]["api"]["deploy"]["driver"],
            "local"
        );
        assert_eq!(
            draft_json["databases"]["main"]["read_dsns"][1],
            "postgres://read2"
        );
        assert_eq!(draft_json["databases"]["main"]["max_open_conns"], 20);
        assert_eq!(draft_json["databases"]["main"]["max_idle_conns"], 4);
        assert_eq!(draft_json["databases"]["main"]["conn_max_lifetime"], "15m");
        assert_eq!(draft_json["databases"]["main"]["conn_max_idle_time"], "90s");
        assert_eq!(draft_json["databases"]["cache"]["driver"], "sqlite");
        assert!(draft_json["wasm"].is_null());

        let mut edited = draft_json;
        edited["certificates"]["web"]["extra_domains"] = json!(["cdn.example.com"]);
        edited["certificates"]["web"]["dns"]["ttl"] = json!(1200);
        edited["certificates"]["web"]["deploy"]["listener_id"] = json!("lsn-999");
        edited["certificates"]["web"]["deploy"]["access_key_secret"] = json!("new-alb-secret");
        edited["databases"]["main"]["driver"] = json!("mysql");
        edited["databases"]["main"]["dsn"] = json!("mysql://main2");
        edited["databases"]["main"]["read_dsns"] = json!(["mysql://read"]);
        edited["databases"]["main"]["max_open_conns"] = json!(30);
        edited["databases"]["main"]["max_idle_conns"] = json!(6);
        edited["databases"]["main"]["conn_max_lifetime"] = json!("1h");
        edited["databases"]["main"]["conn_max_idle_time"] = json!("2m");
        edited["settings"]["nested"] = json!({"ok": true});

        let update: SiteDraft = serde_json::from_value(edited).unwrap();
        let revision = get["revision"].as_str().unwrap();
        workspace
            .sites_update_config("full", update, revision)
            .unwrap();

        let config_toml = std::fs::read_to_string(sites_root.join("full/site.toml")).unwrap();
        assert!(config_toml.contains("[certificates.web]"), "{config_toml}");
        assert!(config_toml.contains("[databases.main]"), "{config_toml}");
        let loaded = load_site_config(&sites_root.join("full")).unwrap();
        assert_eq!(loaded.config.certificates.len(), 2);
        assert_eq!(
            loaded.config.certificates["web"].extra_domains,
            ["cdn.example.com"]
        );
        match &loaded.config.certificates["web"].challenge {
            tessera_config::CertificateChallenge::Dns01 { zone, dns } => {
                assert_eq!(zone, "example.com");
                assert_eq!(dns.provider, "aliyun");
                assert_eq!(dns.access_key_id, "dns-id");
                assert_eq!(dns.access_key_secret, "dns-secret");
                assert_eq!(dns.endpoint.as_deref(), Some("https://alidns.example.com"));
                assert_eq!(dns.ttl, 1200);
            }
            other => panic!("expected dns-01 challenge, got {other:?}"),
        }
        match &loaded.config.certificates["web"].deploy {
            tessera_config::DeployConfig::AliyunAlb {
                listener_id,
                region,
                default,
                access_key_id,
                access_key_secret,
            } => {
                assert_eq!(listener_id, "lsn-999");
                assert_eq!(region, "cn-hangzhou");
                assert!(*default);
                assert_eq!(access_key_id, "alb-id");
                assert_eq!(access_key_secret, "new-alb-secret");
            }
            other => panic!("expected aliyun-alb deploy, got {other:?}"),
        }
        assert!(matches!(
            loaded.config.certificates["api"].challenge,
            tessera_config::CertificateChallenge::Http01
        ));
        assert!(matches!(
            loaded.config.certificates["api"].deploy,
            tessera_config::DeployConfig::Local
        ));

        let main_db = &loaded.config.databases["main"];
        assert_eq!(main_db.driver, "mysql");
        assert_eq!(main_db.dsn, "mysql://main2");
        assert_eq!(main_db.read_dsns, ["mysql://read"]);
        assert!(main_db.default);
        assert_eq!(main_db.max_open_conns, 30);
        assert_eq!(main_db.max_idle_conns, 6);
        assert_eq!(
            main_db.conn_max_lifetime,
            std::time::Duration::from_secs(3600)
        );
        assert_eq!(
            main_db.conn_max_idle_time,
            std::time::Duration::from_secs(120)
        );
        assert!(!loaded.config.databases["cache"].default);
        assert_eq!(loaded.config.settings["title"], "full");
        assert_eq!(loaded.config.settings["nested"]["ok"], true);
    }

    #[test]
    fn draft_round_trips_wasm_runtime_config() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        let site_dir = sites_root.join("edge");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(
            site_dir.join("site.toml"),
            r#"base_url = "https://edge.example.com"
[[domains]]
host = "edge.example.com"

[wasm]
max_memory_bytes = 1048576
fuel = 500000
schedule_interval = "5m"
workers = 2

[wasm.env]
APP_ENV = "production"

[wasm.fs]
mounts = [
  { guest = "/public", path = "site:public", writable = false },
  { guest = "/data", path = "data:cache", writable = true },
]

[wasm.shared_kv]
max_entries = 100
max_bytes = 4096
eviction = "tiny-lfu"
default_ttl = "2m"
max_key_bytes = 32
max_value_bytes = 512
"#,
        )
        .unwrap();
        std::fs::write(
            site_dir.join("index.wasm"),
            &include_bytes!("../../../tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm")[..],
        )
        .unwrap();
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);
        let get = workspace.sites_get("edge").unwrap();
        assert_eq!(get["entry_kind"], "wasm");
        let draft_json = get["draft"].clone();

        assert_eq!(draft_json["wasm"]["max_memory_bytes"], 1048576);
        assert_eq!(draft_json["wasm"]["fuel"], 500000);
        assert_eq!(draft_json["wasm"]["schedule_interval"], "5m");
        assert_eq!(draft_json["wasm"]["workers"], 2);
        assert_eq!(draft_json["wasm"]["env"]["APP_ENV"], "production");
        assert_eq!(draft_json["wasm"]["fs"]["mounts"][0]["guest"], "/public");
        assert_eq!(draft_json["wasm"]["fs"]["mounts"][0]["path"], "site:public");
        assert_eq!(draft_json["wasm"]["fs"]["mounts"][0]["writable"], false);
        assert_eq!(draft_json["wasm"]["fs"]["mounts"][1]["path"], "data:cache");
        assert_eq!(draft_json["wasm"]["fs"]["mounts"][1]["writable"], true);
        assert_eq!(draft_json["wasm"]["shared_kv"]["max_entries"], 100);
        assert_eq!(draft_json["wasm"]["shared_kv"]["eviction"], "tiny-lfu");
        assert_eq!(draft_json["wasm"]["shared_kv"]["default_ttl"], "2m");
        assert_eq!(draft_json["wasm"]["shared_kv"]["max_key_bytes"], 32);
        assert_eq!(draft_json["wasm"]["shared_kv"]["max_value_bytes"], 512);

        let mut edited = draft_json;
        edited["wasm"]["max_memory_bytes"] = json!(2097152);
        edited["wasm"]["fuel"] = json!(750000);
        edited["wasm"]["schedule_interval"] = json!("10m");
        edited["wasm"]["workers"] = json!(4);
        edited["wasm"]["env"]["APP_MODE"] = json!("test");
        edited["wasm"]["fs"]["mounts"][1]["path"] = json!("data:tmp");
        edited["wasm"]["fs"]["mounts"][1]["writable"] = json!(false);
        edited["wasm"]["shared_kv"]["max_entries"] = json!(200);
        edited["wasm"]["shared_kv"]["max_bytes"] = json!(8192);
        edited["wasm"]["shared_kv"]["eviction"] = json!("lru");
        edited["wasm"]["shared_kv"]["default_ttl"] = json!("5m");
        edited["wasm"]["shared_kv"]["max_key_bytes"] = json!(64);
        edited["wasm"]["shared_kv"]["max_value_bytes"] = json!(1024);

        let update: SiteDraft = serde_json::from_value(edited).unwrap();
        let revision = get["revision"].as_str().unwrap();
        workspace
            .sites_update_config("edge", update, revision)
            .unwrap();

        let loaded = load_site_config(&site_dir).unwrap();
        let wasm = loaded.config.wasm.expect("wasm config");
        assert_eq!(wasm.max_memory_bytes, 2097152);
        assert_eq!(wasm.fuel, Some(750000));
        assert_eq!(
            wasm.schedule_interval,
            Some(std::time::Duration::from_secs(600))
        );
        assert_eq!(wasm.workers, 4);
        assert_eq!(wasm.env["APP_ENV"], "production");
        assert_eq!(wasm.env["APP_MODE"], "test");
        assert_eq!(wasm.mounts.len(), 2);
        assert_eq!(wasm.mounts[0].guest, "/public");
        assert_eq!(wasm.mounts[0].source, WasmMountSource::Site);
        assert_eq!(wasm.mounts[0].path, Path::new("public"));
        assert!(!wasm.mounts[0].writable);
        assert_eq!(wasm.mounts[1].guest, "/data");
        assert_eq!(wasm.mounts[1].source, WasmMountSource::Data);
        assert_eq!(wasm.mounts[1].path, Path::new("tmp"));
        assert!(!wasm.mounts[1].writable);
        let kv = wasm.shared_kv.expect("shared_kv config");
        assert_eq!(kv.max_entries, Some(200));
        assert_eq!(kv.max_bytes, Some(8192));
        assert_eq!(kv.eviction, SharedKvEvictionPolicy::Lru);
        assert_eq!(kv.default_ttl, Some(std::time::Duration::from_secs(300)));
        assert_eq!(kv.max_key_bytes, Some(64));
        assert_eq!(kv.max_value_bytes, Some(1024));
    }

    #[test]
    fn workspace_preserves_domain_path_on_get_and_update() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        let site_dir = sites_root.join("inkos");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(
            site_dir.join("site.toml"),
            "base_url = \"https://example.com/inkos\"\n[[domains]]\nhost = \"example.com\"\npath = \"/inkos\"\n",
        )
        .unwrap();
        std::fs::write(site_dir.join("index.js"), INDEX_JS).unwrap();
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let list = workspace.list_sites().unwrap();
        assert_eq!(list["sites"][0]["domains"][0]["path"], "/inkos");

        let get = workspace.sites_get("inkos").unwrap();
        assert_eq!(get["draft"]["domains"][0]["host"], "example.com");
        assert_eq!(get["draft"]["domains"][0]["path"], "/inkos");
        let revision = get["revision"].as_str().unwrap().to_string();

        let update: SiteDraft = serde_json::from_value(json!({
            "base_url": "https://example.com/inkos",
            "default": false,
            "domains": [{"host": "example.com", "path": "/inkos"}],
            "settings": {"title": "kept"},
        }))
        .unwrap();
        workspace
            .sites_update_config("inkos", update, &revision)
            .unwrap();

        let config_toml = std::fs::read_to_string(site_dir.join("site.toml")).unwrap();
        assert!(config_toml.contains("path = \"/inkos\""), "{config_toml}");
        let loaded = load_site_config(&site_dir).unwrap();
        assert_eq!(loaded.config.domains[0].host, "example.com");
        assert_eq!(loaded.config.domains[0].path, "/inkos");
        assert_eq!(
            workspace.sites_get("inkos").unwrap()["draft"]["domains"][0]["path"],
            "/inkos"
        );

        let root_site = sites_root.join("root");
        std::fs::create_dir_all(&root_site).unwrap();
        std::fs::write(
            root_site.join("site.toml"),
            "base_url = \"https://example.com\"\n[[domains]]\nhost = \"example.com\"\n",
        )
        .unwrap();
        std::fs::write(root_site.join("index.js"), INDEX_JS).unwrap();
        let root_get = workspace.sites_get("root").unwrap();
        assert_eq!(root_get["draft"]["domains"][0]["path"], "/");
        let root_revision = root_get["revision"].as_str().unwrap().to_string();

        // Old clients that omit path deserialize as None (root) and omit it on write.
        let legacy: SiteDraft = serde_json::from_value(json!({
            "base_url": "https://example.com",
            "default": false,
            "domains": [{"host": "example.com"}],
        }))
        .unwrap();
        assert!(
            serde_json::to_value(&legacy).unwrap()["domains"][0]["path"].is_null(),
            "omitted path must deserialize as None"
        );
        let updated = workspace
            .sites_update_config("root", legacy, &root_revision)
            .unwrap();
        let root_toml = std::fs::read_to_string(root_site.join("site.toml")).unwrap();
        assert!(!root_toml.contains("path ="), "{root_toml}");
        assert_eq!(
            load_site_config(&root_site).unwrap().config.domains[0].path,
            "/"
        );

        // Explicit root path "/" is also omitted from site.toml.
        let revision = updated["revision"].as_str().unwrap().to_string();
        let explicit_root: SiteDraft = serde_json::from_value(json!({
            "base_url": "https://example.com",
            "default": false,
            "domains": [{"host": "example.com", "path": "/"}],
        }))
        .unwrap();
        workspace
            .sites_update_config("root", explicit_root, &revision)
            .unwrap();
        let root_toml = std::fs::read_to_string(root_site.join("site.toml")).unwrap();
        assert!(!root_toml.contains("path ="), "{root_toml}");
        assert_eq!(
            load_site_config(&root_site).unwrap().config.domains[0].path,
            "/"
        );
    }

    #[test]
    fn workspace_allows_same_host_different_path_and_rejects_duplicate_path() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "main", "example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        workspace
            .sites_create(
                "inkos",
                path_draft(
                    "https://example.com/inkos",
                    &[("example.com", "/inkos", None)],
                ),
            )
            .unwrap();
        workspace
            .sites_create(
                "extra",
                path_draft(
                    "https://example.com/extra",
                    &[("example.com", "/extra", None)],
                ),
            )
            .unwrap();

        let duplicate_create = workspace
            .sites_create(
                "dup",
                path_draft(
                    "https://example.com/inkos",
                    &[("example.com", "/inkos", None)],
                ),
            )
            .unwrap_err();
        assert_eq!(duplicate_create.code, "validation_failed");
        assert_eq!(duplicate_create.message, "站点域名与其他站点冲突");
        assert!(!sites_root.join("dup").exists());

        let revision = workspace.sites_get("extra").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let duplicate_save = workspace
            .sites_update_config(
                "extra",
                path_draft(
                    "https://example.com/inkos",
                    &[("example.com", "/inkos", None)],
                ),
                &revision,
            )
            .unwrap_err();
        assert_eq!(duplicate_save.code, "validation_failed");
        assert_eq!(duplicate_save.message, "站点域名与其他站点冲突");
        assert_eq!(
            load_site_config(&sites_root.join("extra"))
                .unwrap()
                .config
                .domains[0]
                .path,
            "/extra"
        );

        workspace
            .sites_create(
                "go",
                path_draft("https://example.com/go", &[("example.com", "/go", None)]),
            )
            .unwrap();
        let revision = workspace.sites_get("extra").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        workspace
            .sites_update_config(
                "extra",
                path_draft(
                    "https://example.com/extra2",
                    &[("example.com", "/extra2", None)],
                ),
                &revision,
            )
            .unwrap();
        assert_eq!(
            load_site_config(&sites_root.join("extra"))
                .unwrap()
                .config
                .domains[0]
                .path,
            "/extra2"
        );
    }

    #[test]
    fn workspace_rejects_cross_site_certificate_domain_claims() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site_toml(
            &sites_root,
            "owner",
            r#"base_url = "https://example.com/admin"
[[domains]]
host = "example.com"
path = "/admin"
certificate = "web"

[certificates.web]
zone = "example.com"
extra_domains = ["static.example.com"]

[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"

[certificates.web.deploy]
driver = "local"
"#,
        );
        write_site_toml(
            &sites_root,
            "candidate",
            r#"base_url = "https://host.example.com/app"
[[domains]]
host = "host.example.com"
path = "/app"
certificate = "web"

[certificates.web]
zone = "example.com"

[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"

[certificates.web.deploy]
driver = "local"
"#,
        );
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        // A cert-less path site on the same host reuses the owner's certificate.
        workspace
            .sites_create(
                "inkos",
                path_draft(
                    "https://example.com/inkos",
                    &[("example.com", "/inkos", None)],
                ),
            )
            .unwrap();
        assert_eq!(
            load_site_config(&sites_root.join("inkos"))
                .unwrap()
                .config
                .domains[0]
                .path,
            "/inkos"
        );

        // Saving a certificate bound to a domain already owned by another site is rejected.
        let revision = workspace.sites_get("candidate").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let bound_claim = workspace
            .sites_update_config(
                "candidate",
                path_draft(
                    "https://example.com/claim",
                    &[("example.com", "/claim", Some("web"))],
                ),
                &revision,
            )
            .unwrap_err();
        assert_eq!(bound_claim.code, "validation_failed");
        assert_eq!(bound_claim.message, "站点证书域名与其他站点冲突");
        assert_eq!(
            load_site_config(&sites_root.join("candidate"))
                .unwrap()
                .config
                .domains[0]
                .host,
            "host.example.com"
        );

        // Saving an extra domain that claims a domain owned by another site is rejected.
        let revision = workspace.sites_get("candidate").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let extra_claim = workspace
            .sites_save_raw_config(
                "candidate",
                r#"base_url = "https://host.example.com/extra"
[[domains]]
host = "host.example.com"
path = "/extra"
certificate = "web"

[certificates.web]
zone = "example.com"
extra_domains = ["static.example.com"]

[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"

[certificates.web.deploy]
driver = "local"
"#,
                &revision,
            )
            .unwrap_err();
        assert_eq!(extra_claim.code, "validation_failed");
        assert_eq!(extra_claim.message, "站点证书域名与其他站点冲突");
        assert_eq!(
            load_site_config(&sites_root.join("candidate"))
                .unwrap()
                .config
                .domains[0]
                .path,
            "/app"
        );

        // A bound host that matches another site's extra_domains is also rejected.
        let revision = workspace.sites_get("candidate").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let bound_extra_claim = workspace
            .sites_save_raw_config(
                "candidate",
                r#"base_url = "https://static.example.com/claim"
[[domains]]
host = "static.example.com"
path = "/claim"
certificate = "web"

[certificates.web]
zone = "example.com"

[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"

[certificates.web.deploy]
driver = "local"
"#,
                &revision,
            )
            .unwrap_err();
        assert_eq!(bound_extra_claim.code, "validation_failed");
        assert_eq!(bound_extra_claim.message, "站点证书域名与其他站点冲突");

        // Saving a cert-less path site on the shared host still succeeds.
        let revision = workspace.sites_get("candidate").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        workspace
            .sites_save_raw_config(
                "candidate",
                "base_url = \"https://example.com/shared\"\n[[domains]]\nhost = \"example.com\"\npath = \"/shared\"\n",
                &revision,
            )
            .unwrap();
        let saved = load_site_config(&sites_root.join("candidate")).unwrap();
        assert_eq!(saved.config.domains[0].path, "/shared");
        assert!(saved.config.certificates.is_empty());
    }

    #[test]
    fn save_raw_config_validates_and_rejects_invalid_config() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "jsapp", "jsapp.example.com");
        let js_dir = sites_root.join("jsapp");
        let js_index = "const marker = 1;\napp.get(\"/\", function () { return \"ok\"; });\n";
        std::fs::write(js_dir.join("index.js"), js_index).unwrap();
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let revision = workspace.sites_get("jsapp").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let original_toml = std::fs::read(js_dir.join("site.toml")).unwrap();

        let invalid_toml = workspace
            .sites_save_raw_config("jsapp", "base_url = [", &revision)
            .unwrap_err();
        assert!(
            matches!(
                invalid_toml.code.as_str(),
                "validation_failed" | "invalid_config"
            ),
            "{}",
            invalid_toml.code
        );
        assert_eq!(
            std::fs::read(js_dir.join("site.toml")).unwrap(),
            original_toml
        );
        assert_eq!(
            std::fs::read_to_string(js_dir.join("index.js")).unwrap(),
            js_index
        );

        let duplicate_host = workspace
            .sites_save_raw_config(
                "jsapp",
                "base_url = \"https://jsapp.example.com\"\n[[domains]]\nhost = \"jsapp.example.com\"\n[[domains]]\nhost = \"jsapp.example.com\"\n",
                &revision,
            )
            .unwrap_err();
        assert!(
            matches!(
                duplicate_host.code.as_str(),
                "validation_failed" | "invalid_config"
            ),
            "{}",
            duplicate_host.code
        );
        assert_eq!(
            std::fs::read(js_dir.join("site.toml")).unwrap(),
            original_toml
        );

        std::fs::write(js_dir.join("index.js"), "app.get(").unwrap();
        let js_error = workspace
            .sites_save_raw_config(
                "jsapp",
                "base_url = \"https://jsapp.example.com\"\n[[domains]]\nhost = \"jsapp.example.com\"\n[settings]\nnote = \"x\"\n",
                &revision,
            )
            .unwrap_err();
        assert_eq!(js_error.code, "validation_failed");
        assert!(!js_error.message.contains("app.get"));
        assert_eq!(
            std::fs::read(js_dir.join("site.toml")).unwrap(),
            original_toml
        );
        assert_eq!(
            std::fs::read_to_string(js_dir.join("index.js")).unwrap(),
            "app.get("
        );

        let wasm_dir = sites_root.join("wasmapp");
        std::fs::create_dir_all(&wasm_dir).unwrap();
        let wasm_toml = "base_url = \"https://wasmapp.example.com\"\n[[domains]]\nhost = \"wasmapp.example.com\"\n";
        std::fs::write(wasm_dir.join("site.toml"), wasm_toml).unwrap();
        std::fs::write(wasm_dir.join("index.wasm"), b"not wasm").unwrap();
        let wasm_revision = workspace.sites_get("wasmapp").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let wasm_error = workspace
            .sites_save_raw_config(
                "wasmapp",
                "base_url = \"https://wasmapp.example.com\"\n[[domains]]\nhost = \"wasmapp.example.com\"\n[settings]\nnote = \"x\"\n",
                &wasm_revision,
            )
            .unwrap_err();
        assert_eq!(wasm_error.code, "validation_failed");
        assert_eq!(
            std::fs::read_to_string(wasm_dir.join("site.toml")).unwrap(),
            wasm_toml
        );
        assert_eq!(
            std::fs::read(wasm_dir.join("index.wasm")).unwrap(),
            b"not wasm"
        );

        write_site(&sites_root, "okapp", "okapp.example.com");
        let ok_dir = sites_root.join("okapp");
        let ok_index = "app.get(\"/\", function () { return \"ok\"; });\n";
        std::fs::write(ok_dir.join("index.js"), ok_index).unwrap();
        let ok_revision = workspace.sites_get("okapp").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let new_toml = "base_url = \"https://okapp.example.com\"\n[[domains]]\nhost = \"okapp.example.com\"\n[settings]\nnote = \"updated\"\n";
        let saved = workspace
            .sites_save_raw_config("okapp", new_toml, &ok_revision)
            .unwrap();
        assert_eq!(saved["id"], "okapp");
        let saved_revision = saved["revision"].as_str().unwrap();
        assert_eq!(saved_revision.len(), 64);
        assert_eq!(
            std::fs::read_to_string(ok_dir.join("site.toml")).unwrap(),
            new_toml
        );
        assert_eq!(
            std::fs::read_to_string(ok_dir.join("index.js")).unwrap(),
            ok_index
        );
        assert_eq!(saved_revision, sha256_hex(new_toml.as_bytes()));
    }

    #[test]
    fn transaction_rolls_back_on_io_failure() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        let site_dir = sites_root.join("txsite");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(site_dir.join("index.js"), b"old").unwrap();

        let mut changes = ChangeSet::new();
        changes.upsert("index.js", b"new".to_vec()).unwrap();
        changes
            .upsert("public/other.txt", b"other".to_vec())
            .unwrap();
        let err = apply_change_set(&sites_root, &data_dir, "txsite", changes, Some(1)).unwrap_err();
        assert_eq!(err.code, "io_error");
        assert_eq!(std::fs::read(site_dir.join("index.js")).unwrap(), b"old");
        assert!(!site_dir.join("public/other.txt").exists());
        assert!(!site_dir.join("public").exists());
        let transactions = data_dir.join("admin/transactions");
        assert!(
            !transactions.exists() || read_dir_names(&transactions).is_empty(),
            "transaction backup directory must be cleaned"
        );
        let tmp_root = sites_root.join(".tessera-admin/tmp");
        assert!(
            !tmp_root.exists() || read_dir_names(&tmp_root).is_empty(),
            "temporary directory must be cleaned"
        );
        let leftovers: Vec<String> = read_dir_names(&site_dir)
            .into_iter()
            .filter(|name| name.starts_with(".tessera"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    #[test]
    fn deleted_site_moves_to_hidden_trash_and_is_not_rescanned() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "gone", "gone.example.com");
        write_site(&sites_root, "keep", "keep.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let wrong = workspace.sites_delete("gone", "wrong").unwrap_err();
        assert_eq!(wrong.code, "invalid_argument");
        assert!(sites_root.join("gone/site.toml").exists());

        let deleted = workspace.sites_delete("gone", "gone").unwrap();
        assert_eq!(deleted["id"], "gone");
        assert!(!sites_root.join("gone").exists());
        let trash_root = sites_root.join(".tessera-admin/trash");
        let trash_dirs: Vec<String> = read_dir_names(&trash_root)
            .into_iter()
            .filter(|name| name.ends_with("-gone"))
            .collect();
        assert_eq!(trash_dirs.len(), 1, "trash dirs: {trash_dirs:?}");
        assert!(trash_root.join(&trash_dirs[0]).join("site.toml").is_file());

        let list = workspace.list_sites().unwrap();
        let ids: Vec<&str> = list["sites"]
            .as_array()
            .unwrap()
            .iter()
            .map(|site| site["id"].as_str().unwrap())
            .collect();
        assert!(!ids.contains(&"gone"));
        assert!(ids.contains(&"keep"));
    }

    #[test]
    fn cross_site_conflict_scan_reads_config_without_valid_entry() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");

        let missing = sites_root.join("missing");
        std::fs::create_dir_all(&missing).unwrap();
        std::fs::write(
            missing.join("site.toml"),
            "base_url = \"https://missing.example.com\"\n[[domains]]\nhost = \"missing.example.com\"\n",
        )
        .unwrap();

        let ambiguous = sites_root.join("ambiguous");
        std::fs::create_dir_all(&ambiguous).unwrap();
        std::fs::write(
            ambiguous.join("site.toml"),
            "base_url = \"https://ambiguous.example.com\"\n[[domains]]\nhost = \"ambiguous.example.com\"\n",
        )
        .unwrap();
        std::fs::write(ambiguous.join("index.js"), INDEX_JS).unwrap();
        std::fs::write(ambiguous.join("index.wasm"), b"not wasm").unwrap();

        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);
        for (new_id, host) in [
            ("newmissing", "missing.example.com"),
            ("newambiguous", "ambiguous.example.com"),
        ] {
            let base_url = format!("https://{host}");
            let err = workspace
                .sites_create(new_id, draft(&base_url, &[host], false, None, &[]))
                .unwrap_err();
            assert_eq!(err.code, "validation_failed", "{new_id}");
            assert!(!sites_root.join(new_id).exists(), "{new_id}");
        }
    }

    #[test]
    fn create_rejects_symlinked_internal_directories() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        let external = root.path().join("external");
        std::fs::create_dir_all(&sites_root).unwrap();
        std::fs::create_dir_all(&external).unwrap();
        if !create_dir_symlink(&external, &sites_root.join(".tessera-admin")) {
            return;
        }
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);
        let err = workspace
            .sites_create(
                "new",
                draft(
                    "https://new.example.com",
                    &["new.example.com"],
                    false,
                    None,
                    &[],
                ),
            )
            .unwrap_err();
        assert_eq!(err.code, "invalid_path");
        assert!(!sites_root.join("new").exists());
        assert!(read_dir_names(&external).is_empty());
    }

    #[test]
    fn concurrent_config_updates_are_serialized() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "app", "app.example.com");
        let workspace = Arc::new(SitesWorkspace::new(sites_root.clone(), data_dir));
        let revision = workspace.sites_get("app").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for title in ["one", "two"] {
            let workspace = workspace.clone();
            let barrier = barrier.clone();
            let revision = revision.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let draft = SiteDraft {
                    base_url: "https://app.example.com".to_string(),
                    default: false,
                    runtime_timeout: None,
                    domains: vec![DomainDraft {
                        host: "app.example.com".to_string(),
                        path: None,
                        certificate: None,
                    }],
                    settings: serde_json::from_value(json!({ "title": title })).unwrap(),
                    certificates: None,
                    databases: None,
                    wasm: None,
                };
                workspace.sites_update_config("app", draft, &revision)
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        let successes = results.iter().filter(|result| result.is_ok()).count();
        let conflicts = results
            .iter()
            .filter(|result| matches!(result, Err(err) if err.code == "conflict"))
            .count();
        assert_eq!(successes, 1, "{results:?}");
        assert_eq!(conflicts, 1, "{results:?}");
        let loaded = load_site_config(&sites_root.join("app")).unwrap();
        let title = loaded.config.settings["title"].as_str().unwrap();
        assert!(title == "one" || title == "two");
        let current = workspace.sites_get("app").unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            current,
            sha256_hex(&std::fs::read(sites_root.join("app/site.toml")).unwrap())
        );
    }

    #[test]
    fn concurrent_creates_with_conflicting_hosts_are_serialized() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        std::fs::create_dir_all(&sites_root).unwrap();
        let workspace = Arc::new(SitesWorkspace::new(sites_root.clone(), data_dir));
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for id in ["alpha", "beta"] {
            let workspace = workspace.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                workspace.sites_create(
                    id,
                    draft(
                        "https://same.example.com",
                        &["same.example.com"],
                        false,
                        None,
                        &[],
                    ),
                )
            }));
        }
        let results: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        let successes = results.iter().filter(|result| result.is_ok()).count();
        let validation_failures = results
            .iter()
            .filter(|result| matches!(result, Err(err) if err.code == "validation_failed"))
            .count();
        assert_eq!(successes, 1, "{results:?}");
        assert_eq!(validation_failures, 1, "{results:?}");
        let created = [sites_root.join("alpha"), sites_root.join("beta")]
            .into_iter()
            .filter(|path| path.is_dir())
            .count();
        assert_eq!(created, 1);
    }

    #[test]
    fn text_file_edit_checks_sha_and_validates_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let read = workspace.files_read("a", "index.js").unwrap();
        let old_sha = read["sha256"].as_str().unwrap().to_string();
        let updated = "app.get(\"/\", function () { return \"updated\"; });\n";
        let written = workspace
            .files_write("a", "index.js", updated, Some(&old_sha))
            .unwrap();
        assert_eq!(written["path"], "index.js");
        let new_sha = written["sha256"].as_str().unwrap().to_string();
        assert_eq!(new_sha, sha256_hex(updated.as_bytes()));
        assert_eq!(
            std::fs::read_to_string(sites_root.join("a/index.js")).unwrap(),
            updated
        );

        let conflict = workspace
            .files_write("a", "index.js", "app.get(\"/x\", 1);\n", Some(&old_sha))
            .unwrap_err();
        assert_eq!(conflict.code, "conflict");
        assert_eq!(
            std::fs::read_to_string(sites_root.join("a/index.js")).unwrap(),
            updated
        );

        let invalid = workspace
            .files_write("a", "index.js", "app.get(", Some(&new_sha))
            .unwrap_err();
        assert_eq!(invalid.code, "validation_failed");
        assert_eq!(
            std::fs::read_to_string(sites_root.join("a/index.js")).unwrap(),
            updated
        );

        let new_file = workspace
            .files_write("a", "lib/new.js", "module.exports = 2;\n", None)
            .unwrap();
        assert_eq!(new_file["path"], "lib/new.js");
        assert_eq!(new_file["sha256"], sha256_hex(b"module.exports = 2;\n"));
        assert_eq!(
            std::fs::read_to_string(sites_root.join("a/lib/new.js")).unwrap(),
            "module.exports = 2;\n"
        );

        let existing_without_expected = workspace
            .files_write("a", "index.js", updated, None)
            .unwrap_err();
        assert_eq!(existing_without_expected.code, "conflict");

        for bad_path in ["site.toml", "../x"] {
            let err = workspace.files_write("a", bad_path, "x", None).unwrap_err();
            assert_eq!(err.code, "invalid_path", "{bad_path}");
        }

        let too_large = "a".repeat(MAX_TEXT_EDIT_BYTES + 1);
        let err = workspace
            .files_write("a", "index.js", &too_large, Some(&new_sha))
            .unwrap_err();
        assert_eq!(err.code, "limit_exceeded");
        assert_eq!(
            std::fs::read_to_string(sites_root.join("a/index.js")).unwrap(),
            updated
        );

        std::fs::create_dir_all(sites_root.join("a/public/occupied.css")).unwrap();
        let err = workspace
            .files_write("a", "public/occupied.css", "x", None)
            .unwrap_err();
        assert_eq!(err.code, "conflict");
    }

    #[test]
    fn delete_file_checks_digest_and_cannot_remove_entry() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let a_dir = sites_root.join("a");
        std::fs::create_dir_all(a_dir.join("public")).unwrap();
        std::fs::write(a_dir.join("public/x.css"), "body{}\n").unwrap();
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let wrong = workspace
            .files_delete("a", "public/x.css", Some("deadbeef"))
            .unwrap_err();
        assert_eq!(wrong.code, "conflict");
        assert!(a_dir.join("public/x.css").exists());

        let deleted = workspace
            .files_delete("a", "public/x.css", Some(&sha256_hex(b"body{}\n")))
            .unwrap();
        assert!(deleted.as_object().unwrap().is_empty());
        assert!(!a_dir.join("public/x.css").exists());

        let missing = workspace
            .files_delete("a", "public/missing.css", None)
            .unwrap_err();
        assert_eq!(missing.code, "not_found");

        let entry = workspace.files_delete("a", "index.js", None).unwrap_err();
        assert_eq!(entry.code, "validation_failed");
        assert_eq!(
            std::fs::read_to_string(a_dir.join("index.js")).unwrap(),
            INDEX_JS
        );

        for bad_path in ["site.toml", "../x"] {
            let err = workspace.files_delete("a", bad_path, None).unwrap_err();
            assert_eq!(err.code, "invalid_path", "{bad_path}");
        }
    }
}
