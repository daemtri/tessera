use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use cap_std::fs::{Dir, OpenOptions};
use tessera_js::sites::SitesError;

use super::policy::validate_site_file_path;
use super::unique_token;
use super::workspace::{open_site_dir, read_regular_file};

#[derive(Debug, Default)]
pub(crate) struct ChangeSet {
    upserts: BTreeMap<String, Vec<u8>>,
    deletes: BTreeSet<String>,
}

impl ChangeSet {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn upsert(&mut self, path: &str, bytes: Vec<u8>) -> Result<(), SitesError> {
        let path = validate_site_file_path(path)?;
        if self.deletes.contains(&path) {
            return Err(SitesError::new(
                "invalid_argument",
                "同一路径不能同时写入和删除",
            ));
        }
        self.upserts.insert(path, bytes);
        Ok(())
    }

    pub(crate) fn delete(&mut self, path: &str) -> Result<(), SitesError> {
        let path = validate_site_file_path(path)?;
        if self.upserts.contains_key(&path) {
            return Err(SitesError::new(
                "invalid_argument",
                "同一路径不能同时写入和删除",
            ));
        }
        self.deletes.insert(path);
        Ok(())
    }

    pub(crate) fn set_config_toml(&mut self, config_toml: String) {
        self.upserts
            .insert("site.toml".to_string(), config_toml.into_bytes());
    }
}

fn invalid_path(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_path", message)
}

fn io_error(context: &str, err: std::io::Error) -> SitesError {
    SitesError::new("io_error", format!("{context}: {err}"))
}

fn injected_failure() -> SitesError {
    SitesError::new("io_error", "注入的写入失败")
}

/// Remove the transaction backup directory (and its parent if empty) on drop.
struct TransactionDirGuard {
    tx_dir: PathBuf,
    parent: PathBuf,
    admin_dir: PathBuf,
}

impl Drop for TransactionDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.tx_dir);
        let _ = std::fs::remove_dir(&self.parent);
        let _ = std::fs::remove_dir(&self.admin_dir);
    }
}

fn validate_change_path(path: &str) -> Result<Vec<String>, SitesError> {
    let normalized = validate_site_file_path(path)?;
    Ok(normalized.split('/').map(str::to_string).collect())
}

fn validate_upsert_path(path: &str) -> Result<Vec<String>, SitesError> {
    if path == "site.toml" {
        return Ok(vec![path.to_string()]);
    }
    validate_change_path(path)
}

fn open_or_create_parent(
    site: &Dir,
    segments: &[String],
    created_dirs: &mut Vec<String>,
) -> Result<Dir, SitesError> {
    let mut current = site
        .try_clone()
        .map_err(|err| io_error("无法访问站点目录", err))?;
    let mut prefix = String::new();
    for segment in segments {
        match current.symlink_metadata(segment) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid_path("路径分量必须是普通目录"));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                current
                    .create_dir(segment)
                    .map_err(|err| io_error("无法创建站点目录", err))?;
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(segment);
                created_dirs.push(prefix.clone());
            }
            Err(err) => return Err(io_error("无法读取目录信息", err)),
        }
        current = current
            .open_dir(segment)
            .map_err(|err| io_error("无法打开站点目录", err))?;
    }
    Ok(current)
}

fn open_existing_parent(site: &Dir, segments: &[String]) -> Result<Option<Dir>, SitesError> {
    let mut current = site
        .try_clone()
        .map_err(|err| io_error("无法访问站点目录", err))?;
    for segment in segments {
        match current.symlink_metadata(segment) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(invalid_path("路径分量必须是普通目录"));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(io_error("无法读取目录信息", err)),
        }
        current = current
            .open_dir(segment)
            .map_err(|err| io_error("无法打开站点目录", err))?;
    }
    Ok(Some(current))
}

fn write_file_in_parent(parent: &Dir, name: &str, bytes: &[u8]) -> Result<(), SitesError> {
    match parent.symlink_metadata(name) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                let _ = parent.remove_file(name);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(io_error("无法读取文件信息", err)),
    }
    parent
        .write(name, bytes)
        .map_err(|err| io_error("无法恢复文件", err))
}

fn prune_empty_parents(site: &Dir, parent_segments: &[String]) {
    for depth in (1..=parent_segments.len()).rev() {
        let mut handle = match site.try_clone() {
            Ok(handle) => handle,
            Err(_) => continue,
        };
        let mut ok = true;
        for segment in &parent_segments[..depth - 1] {
            match handle.open_dir(segment) {
                Ok(next) => handle = next,
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok {
            continue;
        }
        let target = &parent_segments[depth - 1];
        match handle.symlink_metadata(target) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {
                let _ = handle.remove_dir(target);
            }
            _ => {}
        }
    }
}

fn remove_created_dir(site: &Dir, segments: &[&str]) {
    if segments.is_empty() {
        return;
    }
    let mut handle = match site.try_clone() {
        Ok(handle) => handle,
        Err(_) => return,
    };
    for segment in &segments[..segments.len() - 1] {
        match handle.open_dir(segment) {
            Ok(next) => handle = next,
            Err(_) => return,
        }
    }
    let _ = handle.remove_dir(segments[segments.len() - 1]);
}

fn upsert_file(
    site: &Dir,
    segments: &[String],
    bytes: &[u8],
    tx_token: &str,
    index: usize,
    created_dirs: &mut Vec<String>,
) -> Result<(), SitesError> {
    let (file_name, parent_segments) = segments
        .split_last()
        .ok_or_else(|| invalid_path("路径为空"))?;
    let parent = open_or_create_parent(site, parent_segments, created_dirs)?;
    match parent.symlink_metadata(file_name) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid_path("目标不是普通文件"));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(io_error("无法读取文件信息", err)),
    }

    let temp_name = format!(".tessera-tx-{tx_token}-{index}.tmp");
    let write_result = (|| -> Result<(), SitesError> {
        let mut file = parent
            .open_with(&temp_name, &OpenOptions::new().write(true).create_new(true))
            .map_err(|err| io_error("无法创建临时文件", err))?;
        file.write_all(bytes)
            .map_err(|err| io_error("无法写入临时文件", err))?;
        file.sync_all()
            .map_err(|err| io_error("无法同步临时文件", err))?;
        drop(file);
        parent
            .rename(&temp_name, &parent, file_name)
            .map_err(|err| io_error("无法替换站点文件", err))
    })();
    if write_result.is_err() {
        let _ = parent.remove_file(&temp_name);
    }
    write_result
}

fn delete_file(site: &Dir, segments: &[String]) -> Result<(), SitesError> {
    let (file_name, parent_segments) = segments
        .split_last()
        .ok_or_else(|| invalid_path("路径为空"))?;
    let Some(parent) = open_existing_parent(site, parent_segments)? else {
        return Ok(());
    };
    match parent.symlink_metadata(file_name) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(invalid_path("目标不是普通文件"));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(io_error("无法读取文件信息", err)),
    }
    parent
        .remove_file(file_name)
        .map_err(|err| io_error("无法删除站点文件", err))?;
    prune_empty_parents(site, parent_segments);
    Ok(())
}

fn rollback(
    site: &Dir,
    validated: &BTreeMap<String, Vec<String>>,
    backups: &BTreeMap<String, Option<Vec<u8>>>,
    created_dirs: &[String],
) -> Result<(), SitesError> {
    let mut first_error = None;
    for (path, segments) in validated {
        let backup = backups.get(path).and_then(|entry| entry.as_deref());
        let result = match backup {
            Some(bytes) => {
                let mut unused_dirs = Vec::new();
                let (file_name, parent_segments) = segments
                    .split_last()
                    .ok_or_else(|| invalid_path("路径为空"))?;
                open_or_create_parent(site, parent_segments, &mut unused_dirs)
                    .and_then(|parent| write_file_in_parent(&parent, file_name, bytes))
            }
            None => {
                let (file_name, parent_segments) = segments
                    .split_last()
                    .ok_or_else(|| invalid_path("路径为空"))?;
                match open_existing_parent(site, parent_segments) {
                    Ok(Some(parent)) => match parent.symlink_metadata(file_name) {
                        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => parent
                            .remove_file(file_name)
                            .map_err(|err| io_error("无法清理新增文件", err)),
                        Ok(_) => Ok(()),
                        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
                        Err(err) => Err(io_error("无法读取文件信息", err)),
                    },
                    Ok(None) => Ok(()),
                    Err(err) => Err(err),
                }
            }
        };
        if let Err(err) = result
            && first_error.is_none()
        {
            first_error = Some(err);
        }
    }
    for created in created_dirs.iter().rev() {
        let segments: Vec<&str> = created.split('/').collect();
        remove_created_dir(site, &segments);
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Apply a set of validated site file changes atomically with rollback on IO
/// failure. `fail_after` is a test-only failpoint injected after N operations.
pub(crate) fn apply_change_set(
    sites_root: &Path,
    data_dir: &Path,
    site_id: &str,
    change_set: ChangeSet,
    fail_after: Option<usize>,
) -> Result<(), SitesError> {
    let mut validated = BTreeMap::new();
    for path in change_set.upserts.keys() {
        if change_set.deletes.contains(path) {
            return Err(SitesError::new(
                "invalid_argument",
                "同一路径不能同时写入和删除",
            ));
        }
        validated.insert(path.clone(), validate_upsert_path(path)?);
    }
    for path in &change_set.deletes {
        if path == "site.toml" {
            return Err(invalid_path("site.toml 只能经配置接口写入，不能删除"));
        }
        validated.insert(path.clone(), validate_change_path(path)?);
    }

    let site = open_site_dir(sites_root, site_id)?;

    // Read and validate all backups before any mutation.
    let mut backups: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
    for (path, segments) in &validated {
        let existing = if path == "site.toml" {
            read_regular_file(&site, &["site.toml"], None)?
        } else {
            let borrowed: Vec<&str> = segments.iter().map(String::as_str).collect();
            read_regular_file(&site, &borrowed, None)?
        };
        backups.insert(path.clone(), existing);
    }

    let token = unique_token();
    let admin_dir = data_dir.join("admin");
    let transactions_root = admin_dir.join("transactions");
    let tx_dir = transactions_root.join(&token);
    let backup_dir = tx_dir.join("backup");
    std::fs::create_dir_all(&backup_dir).map_err(|err| io_error("无法创建事务目录", err))?;
    let _guard = TransactionDirGuard {
        tx_dir,
        parent: transactions_root,
        admin_dir,
    };

    for (path, backup) in &backups {
        if let Some(bytes) = backup {
            let target = backup_dir.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|err| io_error("无法创建备份目录", err))?;
            }
            std::fs::write(&target, bytes).map_err(|err| io_error("无法写入备份文件", err))?;
        }
    }

    let mut created_dirs = Vec::new();
    let result = (|| -> Result<(), SitesError> {
        let mut steps = 0usize;
        for (index, (path, bytes)) in change_set.upserts.iter().enumerate() {
            let segments = validated
                .get(path)
                .ok_or_else(|| invalid_path("路径未校验"))?;
            upsert_file(&site, segments, bytes, &token, index, &mut created_dirs)?;
            steps += 1;
            if fail_after == Some(steps) {
                return Err(injected_failure());
            }
        }
        for path in &change_set.deletes {
            let segments = validated
                .get(path)
                .ok_or_else(|| invalid_path("路径未校验"))?;
            delete_file(&site, segments)?;
            steps += 1;
            if fail_after == Some(steps) {
                return Err(injected_failure());
            }
        }
        Ok(())
    })();

    if let Err(err) = result {
        if let Err(rollback_err) = rollback(&site, &validated, &backups, &created_dirs) {
            tracing::error!(
                error = %rollback_err.message,
                "site transaction rollback failed"
            );
            return Err(SitesError::new(
                err.code.clone(),
                format!("{}（回滚失败：{}）", err.message, rollback_err.message),
            ));
        }
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_set_rejects_site_toml_and_delete_loop_rejects_config_path() {
        let root = tempfile::tempdir().unwrap();
        let sites_root = root.path().join("sites");
        let data_dir = root.path().join("data");
        let site_dir = sites_root.join("app");
        std::fs::create_dir_all(&site_dir).unwrap();
        std::fs::write(site_dir.join("site.toml"), b"original").unwrap();

        let mut changes = ChangeSet::new();
        assert_eq!(
            changes
                .upsert("site.toml", b"new".to_vec())
                .unwrap_err()
                .code,
            "invalid_path"
        );
        assert_eq!(
            changes.delete("site.toml").unwrap_err().code,
            "invalid_path"
        );
        changes.set_config_toml("updated".to_string());
        assert_eq!(changes.upserts.get("site.toml").unwrap(), b"updated");

        let direct_delete = ChangeSet {
            upserts: BTreeMap::new(),
            deletes: BTreeSet::from(["site.toml".to_string()]),
        };
        let err = apply_change_set(&sites_root, &data_dir, "app", direct_delete, None).unwrap_err();
        assert_eq!(err.code, "invalid_path");
        assert_eq!(
            std::fs::read(site_dir.join("site.toml")).unwrap(),
            b"original"
        );
    }
}
