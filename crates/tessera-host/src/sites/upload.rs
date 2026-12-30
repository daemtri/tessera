//! Chunked upload sessions and staging for the `sites` workspace.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::{Instant, SystemTime};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};
use rand::RngCore;
use serde_json::{Value, json};
use tessera_js::sites::SitesError;

use super::policy::validate_site_file_path;
use super::transaction::{ChangeSet, apply_change_set};
use super::workspace::{
    SitesWorkspace, WorkspaceState, ensure_internal_dir, load_site_from_dir, open_site_dir,
    read_config_text, read_regular_file, validate_change_snapshot,
};
use super::{
    MAX_FILE_BYTES, MAX_SITE_FILES, MAX_UPLOAD_TOTAL_BYTES, UPLOAD_CHUNK_BYTES, UPLOAD_STALE_AFTER,
};

const MAX_ENCODED_CHUNK_BYTES: usize = 4 * ((UPLOAD_CHUNK_BYTES + 2) / 3);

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
    pub(crate) declared_bytes: u64,
}

fn invalid_argument(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_argument", message)
}

fn invalid_path(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_path", message)
}

fn not_found(message: impl Into<String>) -> SitesError {
    SitesError::new("not_found", message)
}

fn io_error(context: &str, err: std::io::Error) -> SitesError {
    SitesError::new("io_error", format!("{context}: {err}"))
}

fn random_upload_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let mut id = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(&mut id, "{byte:02x}");
    }
    id
}

fn open_internal_subdir(parent: &Dir, name: &str) -> Result<Option<Dir>, SitesError> {
    match parent.symlink_metadata(name) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(invalid_path("内部目录必须是普通目录"));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_error("无法读取内部目录信息", err)),
    }
    parent
        .open_dir(name)
        .map(Some)
        .map_err(|err| io_error("无法打开内部目录", err))
}

fn open_uploads_root(data_dir: &Path, create: bool) -> Result<Option<Dir>, SitesError> {
    if create {
        std::fs::create_dir_all(data_dir).map_err(|err| io_error("无法创建数据目录", err))?;
    }
    let data = match Dir::open_ambient_dir(data_dir, ambient_authority()) {
        Ok(dir) => dir,
        Err(err) if !create && err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(io_error("无法打开数据目录", err)),
    };
    if create {
        let admin = ensure_internal_dir(&data, &["admin"])?;
        let uploads = ensure_internal_dir(&admin, &["uploads"])?;
        return Ok(Some(uploads));
    }
    let Some(admin) = open_internal_subdir(&data, "admin")? else {
        return Ok(None);
    };
    open_internal_subdir(&admin, "uploads")
}

fn open_session_files_root(data_dir: &Path, upload_id: &str) -> Result<Dir, SitesError> {
    let uploads = open_uploads_root(data_dir, false)?.ok_or_else(|| not_found("上传会话不存在"))?;
    let session =
        open_internal_subdir(&uploads, upload_id)?.ok_or_else(|| not_found("上传会话不存在"))?;
    open_internal_subdir(&session, "files")?.ok_or_else(|| not_found("上传会话暂存不存在"))
}

fn create_session_staging(uploads_root: &Dir, upload_id: &str) -> Result<(), SitesError> {
    uploads_root
        .create_dir(upload_id)
        .map_err(|err| io_error("无法创建上传暂存目录", err))?;
    let session = uploads_root
        .open_dir(upload_id)
        .map_err(|err| io_error("无法打开上传暂存目录", err))?;
    ensure_internal_dir(&session, &["files"])?;
    Ok(())
}

fn remove_staging_dir(data_dir: &Path, upload_id: &str) -> Result<(), SitesError> {
    let Some(uploads) = open_uploads_root(data_dir, false)? else {
        return Ok(());
    };
    match uploads.symlink_metadata(upload_id) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(invalid_path("上传暂存目录无效"));
            }
            match uploads.remove_dir_all(upload_id) {
                Ok(()) => Ok(()),
                Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                Err(err) => Err(io_error("无法清理上传暂存目录", err)),
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(io_error("无法读取上传暂存目录信息", err)),
    }
}

fn ensure_session_fresh(
    data_dir: &Path,
    state: &mut WorkspaceState,
    upload_id: &str,
) -> Result<(), SitesError> {
    let stale = match state.uploads.get(upload_id) {
        None => return Err(not_found("上传会话不存在")),
        Some(session) => session.created_at.elapsed() >= UPLOAD_STALE_AFTER,
    };
    if stale {
        let _ = remove_staging_dir(data_dir, upload_id);
        state.uploads.remove(upload_id);
        return Err(not_found("上传会话不存在"));
    }
    Ok(())
}

fn cleanup_stale_uploads(uploads: &Dir, state: &mut WorkspaceState) -> Result<(), SitesError> {
    let stale_sessions: Vec<String> = state
        .uploads
        .iter()
        .filter(|(_, session)| session.created_at.elapsed() >= UPLOAD_STALE_AFTER)
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale_sessions {
        let _ = uploads.remove_dir_all(&id);
        state.uploads.remove(&id);
    }

    let now = SystemTime::now();
    let mut stale_dirs = Vec::new();
    {
        let entries = uploads
            .entries()
            .map_err(|err| io_error("无法读取上传暂存目录", err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error("无法读取上传暂存目录项", err))?;
            let name_os = entry.file_name();
            let Some(name) = name_os.to_str() else {
                continue;
            };
            let file_type = entry
                .file_type()
                .map_err(|err| io_error("无法检查上传暂存目录项", err))?;
            if !file_type.is_dir() || file_type.is_symlink() {
                continue;
            }
            if state.uploads.contains_key(name) {
                continue;
            }
            let Ok(meta) = uploads.symlink_metadata(name) else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if now
                .duration_since(modified.into_std())
                .is_ok_and(|age| age >= UPLOAD_STALE_AFTER)
            {
                stale_dirs.push(name.to_string());
            }
        }
    }
    for name in stale_dirs {
        let _ = uploads.remove_dir_all(&name);
    }
    Ok(())
}

fn create_staged_file(files_root: &Dir, path: &str) -> Result<(), SitesError> {
    let segments: Vec<&str> = path.split('/').collect();
    let (file_name, parent_segments) = segments
        .split_last()
        .ok_or_else(|| invalid_path("路径为空"))?;
    let mut current = files_root
        .try_clone()
        .map_err(|err| io_error("无法访问上传暂存目录", err))?;
    for segment in parent_segments {
        match current.symlink_metadata(segment) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid_path("上传暂存路径分量必须是普通目录"));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                current
                    .create_dir(segment)
                    .map_err(|err| io_error("无法创建上传暂存目录", err))?;
            }
            Err(err) => return Err(io_error("无法读取上传暂存目录信息", err)),
        }
        current = current
            .open_dir(segment)
            .map_err(|err| io_error("无法打开上传暂存目录", err))?;
    }
    let file = current
        .open_with(file_name, &OpenOptions::new().write(true).create_new(true))
        .map_err(|err| io_error("无法创建上传暂存文件", err))?;
    drop(file);
    Ok(())
}

fn append_staged_chunk(files_root: &Dir, path: &str, bytes: &[u8]) -> Result<(), SitesError> {
    let segments: Vec<&str> = path.split('/').collect();
    let (file_name, parent_segments) = segments
        .split_last()
        .ok_or_else(|| invalid_path("路径为空"))?;
    let mut current = files_root
        .try_clone()
        .map_err(|err| io_error("无法访问上传暂存目录", err))?;
    for segment in parent_segments {
        let meta = match current.symlink_metadata(segment) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(not_found("上传暂存文件不存在"));
            }
            Err(err) => return Err(io_error("无法读取上传暂存目录信息", err)),
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(invalid_path("上传暂存路径分量必须是普通目录"));
        }
        current = current
            .open_dir(segment)
            .map_err(|err| io_error("无法打开上传暂存目录", err))?;
    }
    match current.symlink_metadata(file_name) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid_path("上传暂存目标必须是普通文件"));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(not_found("上传暂存文件不存在"));
        }
        Err(err) => return Err(io_error("无法读取上传暂存文件信息", err)),
    }
    let mut file = current
        .open_with(file_name, &OpenOptions::new().append(true))
        .map_err(|err| io_error("无法打开上传暂存文件", err))?;
    file.write_all(bytes)
        .map_err(|err| io_error("无法写入上传暂存文件", err))?;
    file.flush()
        .map_err(|err| io_error("无法刷新上传暂存文件", err))?;
    Ok(())
}

impl SitesWorkspace {
    pub(crate) fn upload_site_id(&self, upload_id: &str) -> Result<String, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        state
            .uploads
            .get(upload_id)
            .map(|session| session.site_id.clone())
            .ok_or_else(|| not_found("上传会话不存在"))
    }

    pub(crate) fn uploads_begin(&self, site_id: &str) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let site = open_site_dir(&self.sites_root, site_id)?;
        load_site_from_dir(site_id, &site)?;
        let uploads_root = open_uploads_root(&self.data_dir, true)?
            .ok_or_else(|| io_error("无法创建上传暂存目录", std::io::Error::other("missing")))?;
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        cleanup_stale_uploads(&uploads_root, &mut state)?;
        let upload_id = loop {
            let candidate = random_upload_id();
            if !state.uploads.contains_key(&candidate) {
                break candidate;
            }
        };
        create_session_staging(&uploads_root, &upload_id)?;
        state.uploads.insert(
            upload_id.clone(),
            UploadSession {
                upload_id: upload_id.clone(),
                site_id: site_id.to_string(),
                files: BTreeMap::new(),
                deletes: BTreeSet::new(),
                created_at: Instant::now(),
                declared_bytes: 0,
            },
        );
        Ok(json!({ "upload_id": upload_id }))
    }

    pub(crate) fn uploads_add_file(
        &self,
        upload_id: &str,
        path: &str,
        size: u64,
    ) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        let normalized = validate_site_file_path(path)?;
        if size > MAX_FILE_BYTES as u64 {
            return Err(SitesError::new("limit_exceeded", "文件超过大小限制"));
        }
        let session = state
            .uploads
            .get_mut(upload_id)
            .ok_or_else(|| not_found("上传会话不存在"))?;
        if session.files.contains_key(&normalized) || session.deletes.contains(&normalized) {
            return Err(invalid_argument("同一路径不能重复声明"));
        }
        if session.files.len() >= MAX_SITE_FILES {
            return Err(SitesError::new(
                "limit_exceeded",
                "上传会话文件数量超过限制",
            ));
        }
        let new_total = session.declared_bytes.saturating_add(size);
        if new_total > MAX_UPLOAD_TOTAL_BYTES as u64 {
            return Err(SitesError::new("limit_exceeded", "上传会话总大小超过限制"));
        }
        let files_root = open_session_files_root(&self.data_dir, upload_id)?;
        create_staged_file(&files_root, &normalized)?;
        session.files.insert(
            normalized,
            UploadFile {
                size,
                received: 0,
                finished: false,
            },
        );
        session.declared_bytes = new_total;
        Ok(json!({ "offset": 0 }))
    }

    pub(crate) fn uploads_chunk(
        &self,
        upload_id: &str,
        path: &str,
        offset: u64,
        data_base64: &str,
    ) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        let normalized = validate_site_file_path(path)?;
        let session = state
            .uploads
            .get_mut(upload_id)
            .ok_or_else(|| not_found("上传会话不存在"))?;
        let file = session
            .files
            .get_mut(&normalized)
            .ok_or_else(|| invalid_argument("文件未在上传会话中声明"))?;
        if file.finished {
            return Err(invalid_argument("文件已完成上传"));
        }
        if offset != file.received {
            return Err(invalid_argument("上传偏移不匹配"));
        }
        if data_base64.len() > MAX_ENCODED_CHUNK_BYTES {
            return Err(SitesError::new("limit_exceeded", "上传分块超过大小限制"));
        }
        let bytes = STANDARD
            .decode(data_base64)
            .map_err(|_| invalid_argument("Base64 数据无效"))?;
        if bytes.len() > UPLOAD_CHUNK_BYTES {
            return Err(SitesError::new("limit_exceeded", "上传分块超过大小限制"));
        }
        let next = file.received.saturating_add(bytes.len() as u64);
        if next > file.size {
            return Err(SitesError::new("limit_exceeded", "超过声明的文件大小"));
        }
        let files_root = open_session_files_root(&self.data_dir, upload_id)?;
        append_staged_chunk(&files_root, &normalized, &bytes)?;
        file.received = next;
        Ok(json!({ "offset": next }))
    }

    pub(crate) fn uploads_finish_file(
        &self,
        upload_id: &str,
        path: &str,
    ) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        let normalized = validate_site_file_path(path)?;
        let session = state
            .uploads
            .get_mut(upload_id)
            .ok_or_else(|| not_found("上传会话不存在"))?;
        let file = session
            .files
            .get_mut(&normalized)
            .ok_or_else(|| invalid_argument("文件未在上传会话中声明"))?;
        if file.received != file.size {
            return Err(SitesError::new("upload_incomplete", "文件尚未上传完整"));
        }
        file.finished = true;
        Ok(json!({ "size": file.size }))
    }

    pub(crate) fn uploads_delete_path(
        &self,
        upload_id: &str,
        path: &str,
    ) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        let normalized = validate_site_file_path(path)?;
        let session = state
            .uploads
            .get_mut(upload_id)
            .ok_or_else(|| not_found("上传会话不存在"))?;
        if session.files.contains_key(&normalized) {
            return Err(invalid_argument("同一路径不能同时上传和删除"));
        }
        session.deletes.insert(normalized);
        Ok(json!({}))
    }

    pub(crate) fn uploads_commit(&self, upload_id: &str) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        let (site_id, upserts, deletes) = {
            let session = state
                .uploads
                .get(upload_id)
                .ok_or_else(|| not_found("上传会话不存在"))?;
            if session.files.is_empty() && session.deletes.is_empty() {
                return Err(SitesError::new(
                    "upload_incomplete",
                    "上传会话没有可提交的变更",
                ));
            }
            if session.files.values().any(|file| !file.finished) {
                return Err(SitesError::new("upload_incomplete", "上传文件尚未完成"));
            }
            let files_root = open_session_files_root(&self.data_dir, upload_id)?;
            let mut upserts = BTreeMap::new();
            for (path, file) in &session.files {
                let segments: Vec<&str> = path.split('/').collect();
                let bytes = read_regular_file(&files_root, &segments, Some(MAX_FILE_BYTES))?
                    .ok_or_else(|| not_found("上传暂存文件不存在"))?;
                if bytes.len() as u64 != file.size || bytes.len() as u64 != file.received {
                    return Err(SitesError::new("io_error", "上传暂存文件大小不一致"));
                }
                upserts.insert(path.clone(), bytes);
            }
            (session.site_id.clone(), upserts, session.deletes.clone())
        };

        let site = open_site_dir(&self.sites_root, &site_id)?;
        let (_config_text, revision) = read_config_text(&site)?;
        validate_change_snapshot(&self.sites_root, &site_id, &upserts, &deletes)?;
        let mut changes = ChangeSet::new();
        for (path, bytes) in upserts {
            changes.upsert(&path, bytes)?;
        }
        for path in &deletes {
            changes.delete(path)?;
        }
        apply_change_set(&self.sites_root, &self.data_dir, &site_id, changes, None)?;
        let _ = remove_staging_dir(&self.data_dir, upload_id);
        state.uploads.remove(upload_id);
        Ok(json!({ "id": site_id, "revision": revision }))
    }

    pub(crate) fn uploads_abort(&self, upload_id: &str) -> Result<Value, SitesError> {
        let _mutation = self.lock_mutations();
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        ensure_session_fresh(&self.data_dir, &mut state, upload_id)?;
        remove_staging_dir(&self.data_dir, upload_id)?;
        state.uploads.remove(upload_id);
        Ok(json!({}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sites::SitesWorkspace;
    use crate::sites::{MAX_FILE_BYTES, MAX_SITE_FILES, UPLOAD_CHUNK_BYTES};
    use base64::engine::general_purpose::STANDARD;
    use std::path::Path;
    use std::time::{Duration, SystemTime};
    use tessera_config::{SiteEntryKind, load_site_config};

    const INDEX_JS: &str = "app.get(\"/\", function () { return \"a\"; });\n";

    fn write_site(sites_root: &Path, id: &str, host: &str) {
        let dir = sites_root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("site.toml"),
            format!(
                "base_url = \"https://{host}\"\n[[domains]]\nhost = \"{host}\"\n\n[settings]\ntitle = \"{id}\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), INDEX_JS).unwrap();
    }

    #[cfg(windows)]
    fn open_dir_for_mtime(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap()
    }

    #[cfg(not(windows))]
    fn open_dir_for_mtime(path: &Path) -> std::fs::File {
        std::fs::File::open(path).unwrap()
    }

    fn upload_bytes(workspace: &SitesWorkspace, upload_id: &str, path: &str, bytes: &[u8]) {
        let added = workspace
            .uploads_add_file(upload_id, path, bytes.len() as u64)
            .unwrap();
        assert_eq!(added["offset"].as_u64(), Some(0));
        let mut offset = 0usize;
        while offset < bytes.len() {
            let end = (offset + UPLOAD_CHUNK_BYTES).min(bytes.len());
            let encoded = STANDARD.encode(&bytes[offset..end]);
            let result = workspace
                .uploads_chunk(upload_id, path, offset as u64, &encoded)
                .unwrap();
            assert_eq!(result["offset"].as_u64(), Some(end as u64));
            offset = end;
        }
        let finished = workspace.uploads_finish_file(upload_id, path).unwrap();
        assert_eq!(finished["size"].as_u64(), Some(bytes.len() as u64));
    }

    #[test]
    fn chunked_upload_restores_binary_bytes_exactly() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir.clone());

        let begin = workspace.uploads_begin("a").unwrap();
        let upload_id = begin["upload_id"].as_str().unwrap().to_string();
        assert_eq!(upload_id.len(), 32);
        assert!(
            upload_id
                .chars()
                .all(|ch| matches!(ch, '0'..='9' | 'a'..='f'))
        );

        let size = 700 * 1024usize;
        let bytes: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
        let added = workspace
            .uploads_add_file(&upload_id, "public/blob.bin", size as u64)
            .unwrap();
        assert_eq!(added["offset"].as_u64(), Some(0));

        let mut offset = 0usize;
        while offset < size {
            let end = (offset + UPLOAD_CHUNK_BYTES).min(size);
            let encoded = STANDARD.encode(&bytes[offset..end]);
            let result = workspace
                .uploads_chunk(&upload_id, "public/blob.bin", offset as u64, &encoded)
                .unwrap();
            assert_eq!(result["offset"].as_u64(), Some(end as u64));
            offset = end;
        }

        let finished = workspace
            .uploads_finish_file(&upload_id, "public/blob.bin")
            .unwrap();
        assert_eq!(finished["size"].as_u64(), Some(size as u64));
        let committed = workspace.uploads_commit(&upload_id).unwrap();
        assert_eq!(committed["id"], "a");
        assert_eq!(committed["revision"].as_str().unwrap().len(), 64);

        let on_disk = std::fs::read(sites_root.join("a/public/blob.bin")).unwrap();
        assert_eq!(on_disk, bytes);
        assert!(!data_dir.join("admin/uploads").join(&upload_id).exists());
        let uploads_root = data_dir.join("admin/uploads");
        if uploads_root.exists() {
            assert_eq!(std::fs::read_dir(&uploads_root).unwrap().count(), 0);
        }
    }

    #[test]
    fn chunked_upload_switch_entry_js_to_wasm() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let wasm = include_bytes!("../../../tessera-wasm/tests/fixtures/wasi_http_guest.wasm");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let first = workspace.uploads_begin("a").unwrap();
        let first_id = first["upload_id"].as_str().unwrap();
        upload_bytes(&workspace, first_id, "index.wasm", wasm);
        let failed = workspace.uploads_commit(first_id).unwrap_err();
        assert_eq!(failed.code, "validation_failed");
        assert_eq!(
            std::fs::read_to_string(sites_root.join("a/index.js")).unwrap(),
            INDEX_JS
        );
        assert!(!sites_root.join("a/index.wasm").exists());
        workspace.uploads_abort(first_id).unwrap();

        let second = workspace.uploads_begin("a").unwrap();
        let second_id = second["upload_id"].as_str().unwrap();
        upload_bytes(&workspace, second_id, "index.wasm", wasm);
        workspace
            .uploads_delete_path(second_id, "index.js")
            .unwrap();
        let committed = workspace.uploads_commit(second_id).unwrap();
        assert_eq!(committed["id"], "a");

        assert!(!sites_root.join("a/index.js").exists());
        assert_eq!(
            std::fs::read(sites_root.join("a/index.wasm")).unwrap(),
            wasm
        );
        let loaded = load_site_config(&sites_root.join("a")).unwrap();
        assert_eq!(loaded.entry, SiteEntryKind::Wasm);
    }

    #[test]
    fn upload_rejects_bad_offset_base64_and_quota() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir.clone());

        let begin = workspace.uploads_begin("a").unwrap();
        let upload_id = begin["upload_id"].as_str().unwrap().to_string();
        workspace
            .uploads_add_file(&upload_id, "public/small.bin", 10)
            .unwrap();

        let duplicate = workspace
            .uploads_add_file(&upload_id, "public/small.bin", 10)
            .unwrap_err();
        assert_eq!(duplicate.code, "invalid_argument");

        let overlap = workspace
            .uploads_delete_path(&upload_id, "public/small.bin")
            .unwrap_err();
        assert_eq!(overlap.code, "invalid_argument");

        let bad_offset = workspace
            .uploads_chunk(&upload_id, "public/small.bin", 1, "AAAA")
            .unwrap_err();
        assert_eq!(bad_offset.code, "invalid_argument");

        let bad_base64 = workspace
            .uploads_chunk(&upload_id, "public/small.bin", 0, "@@@")
            .unwrap_err();
        assert_eq!(bad_base64.code, "invalid_argument");

        let over_declared = STANDARD.encode([0u8; 11]);
        let too_much = workspace
            .uploads_chunk(&upload_id, "public/small.bin", 0, &over_declared)
            .unwrap_err();
        assert_eq!(too_much.code, "limit_exceeded");

        let unfinished = workspace
            .uploads_finish_file(&upload_id, "public/small.bin")
            .unwrap_err();
        assert_eq!(unfinished.code, "upload_incomplete");

        let ten = STANDARD.encode([1u8; 10]);
        let ok = workspace
            .uploads_chunk(&upload_id, "public/small.bin", 0, &ten)
            .unwrap();
        assert_eq!(ok["offset"].as_u64(), Some(10));
        let commit_before_finish = workspace.uploads_commit(&upload_id).unwrap_err();
        assert_eq!(commit_before_finish.code, "upload_incomplete");

        let too_large_file = workspace
            .uploads_add_file(&upload_id, "public/huge.bin", MAX_FILE_BYTES as u64 + 1)
            .unwrap_err();
        assert_eq!(too_large_file.code, "limit_exceeded");

        for bad_path in ["site.toml", "../x"] {
            let err = workspace
                .uploads_add_file(&upload_id, bad_path, 1)
                .unwrap_err();
            assert_eq!(err.code, "invalid_path", "add {bad_path}");
            let err = workspace
                .uploads_delete_path(&upload_id, bad_path)
                .unwrap_err();
            assert_eq!(err.code, "invalid_path", "delete {bad_path}");
        }

        workspace.uploads_abort(&upload_id).unwrap();
        let after_abort_chunk = workspace
            .uploads_chunk(&upload_id, "public/small.bin", 10, "")
            .unwrap_err();
        assert_eq!(after_abort_chunk.code, "not_found");
        let after_abort_commit = workspace.uploads_commit(&upload_id).unwrap_err();
        assert_eq!(after_abort_commit.code, "not_found");
        let missing_abort = workspace.uploads_abort("missing").unwrap_err();
        assert_eq!(missing_abort.code, "not_found");

        let empty = workspace.uploads_begin("a").unwrap();
        let empty_id = empty["upload_id"].as_str().unwrap();
        let empty_commit = workspace.uploads_commit(empty_id).unwrap_err();
        assert_eq!(empty_commit.code, "upload_incomplete");
        workspace.uploads_abort(empty_id).unwrap();

        let quota = workspace.uploads_begin("a").unwrap();
        let quota_id = quota["upload_id"].as_str().unwrap();
        for index in 0..4 {
            workspace
                .uploads_add_file(
                    quota_id,
                    &format!("public/q{index}.bin"),
                    MAX_FILE_BYTES as u64,
                )
                .unwrap();
        }
        let over_session = workspace
            .uploads_add_file(quota_id, "public/over.bin", 1)
            .unwrap_err();
        assert_eq!(over_session.code, "limit_exceeded");
        workspace.uploads_abort(quota_id).unwrap();

        let old_dir = data_dir.join("admin/uploads/old-session");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join("marker"), b"old").unwrap();
        let old_time = SystemTime::now() - Duration::from_secs(2 * 3600);
        open_dir_for_mtime(&old_dir).set_modified(old_time).unwrap();
        let fresh = workspace.uploads_begin("a").unwrap();
        let fresh_id = fresh["upload_id"].as_str().unwrap();
        assert!(!old_dir.exists());
        assert!(data_dir.join("admin/uploads").join(fresh_id).exists());
        workspace.uploads_abort(fresh_id).unwrap();
    }

    #[test]
    fn uploaded_delete_and_upload_commit_are_atomic_on_validation_failure() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let a_dir = sites_root.join("a");
        std::fs::create_dir_all(a_dir.join("public")).unwrap();
        std::fs::write(a_dir.join("public/old.css"), "old{}\n").unwrap();
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir);

        let begin = workspace.uploads_begin("a").unwrap();
        let upload_id = begin["upload_id"].as_str().unwrap();
        upload_bytes(&workspace, upload_id, "public/a.css", b"new{}\n");
        workspace
            .uploads_delete_path(upload_id, "public/old.css")
            .unwrap();
        upload_bytes(&workspace, upload_id, "index.js", b"app.get(");

        let failed = workspace.uploads_commit(upload_id).unwrap_err();
        assert_eq!(failed.code, "validation_failed");
        assert_eq!(
            std::fs::read_to_string(a_dir.join("public/old.css")).unwrap(),
            "old{}\n"
        );
        assert!(!a_dir.join("public/a.css").exists());
        assert_eq!(
            std::fs::read_to_string(a_dir.join("index.js")).unwrap(),
            INDEX_JS
        );
        workspace.uploads_abort(upload_id).unwrap();
    }

    #[test]
    fn upload_enforces_file_count_and_encoded_chunk_bounds() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir.clone());

        let begin = workspace.uploads_begin("a").unwrap();
        let upload_id = begin["upload_id"].as_str().unwrap();
        for index in 0..MAX_SITE_FILES {
            let added = workspace
                .uploads_add_file(upload_id, &format!("public/f{index}.bin"), 0)
                .unwrap();
            assert_eq!(added["offset"].as_u64(), Some(0));
        }
        let over_count = workspace
            .uploads_add_file(upload_id, "public/over.bin", 0)
            .unwrap_err();
        assert_eq!(over_count.code, "limit_exceeded");
        workspace.uploads_abort(upload_id).unwrap();
        assert!(!data_dir.join("admin/uploads").join(upload_id).exists());

        let begin = workspace.uploads_begin("a").unwrap();
        let upload_id = begin["upload_id"].as_str().unwrap();
        workspace
            .uploads_add_file(upload_id, "public/chunk.bin", 10)
            .unwrap();
        let max_encoded = 4 * ((UPLOAD_CHUNK_BYTES + 2) / 3);
        let oversized_encoded = "!".repeat(max_encoded + 1);
        let rejected = workspace
            .uploads_chunk(upload_id, "public/chunk.bin", 0, &oversized_encoded)
            .unwrap_err();
        assert_eq!(rejected.code, "limit_exceeded");

        let valid = STANDARD.encode([7u8; 10]);
        let accepted = workspace
            .uploads_chunk(upload_id, "public/chunk.bin", 0, &valid)
            .unwrap();
        assert_eq!(accepted["offset"].as_u64(), Some(10));
        workspace.uploads_abort(upload_id).unwrap();
    }

    fn expire_session(workspace: &SitesWorkspace, upload_id: &str) {
        let mut state = workspace
            .state
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let session = state.uploads.get_mut(upload_id).unwrap();
        session.created_at = std::time::Instant::now() - Duration::from_secs(2 * 3600);
    }

    #[test]
    fn expired_sessions_are_cleaned_and_return_not_found() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        write_site(&sites_root, "a", "a.example.com");
        let workspace = SitesWorkspace::new(sites_root.clone(), data_dir.clone());

        for operation in [
            "add_file",
            "chunk",
            "finish",
            "delete_path",
            "commit",
            "abort",
        ] {
            let begin = workspace.uploads_begin("a").unwrap();
            let upload_id = begin["upload_id"].as_str().unwrap().to_string();
            workspace
                .uploads_add_file(&upload_id, "public/expired.bin", 1)
                .unwrap();
            expire_session(&workspace, &upload_id);

            let err = match operation {
                "add_file" => workspace
                    .uploads_add_file(&upload_id, "public/other.bin", 1)
                    .unwrap_err(),
                "chunk" => workspace
                    .uploads_chunk(&upload_id, "public/expired.bin", 0, "AQ==")
                    .unwrap_err(),
                "finish" => workspace
                    .uploads_finish_file(&upload_id, "public/expired.bin")
                    .unwrap_err(),
                "delete_path" => workspace
                    .uploads_delete_path(&upload_id, "public/expired.bin")
                    .unwrap_err(),
                "commit" => workspace.uploads_commit(&upload_id).unwrap_err(),
                "abort" => workspace.uploads_abort(&upload_id).unwrap_err(),
                _ => unreachable!(),
            };
            assert_eq!(err.code, "not_found", "{operation}");
            assert!(
                !data_dir.join("admin/uploads").join(&upload_id).exists(),
                "staging cleanup for {operation}"
            );
            let state = workspace
                .state
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            assert!(
                !state.uploads.contains_key(&upload_id),
                "session removed for {operation}"
            );
        }
    }
}
