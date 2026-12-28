//! Site discovery, configuration loading and runtime slot registry.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tessera_config::{SiteConfig, SiteEntryKind, load_site_config};
use tessera_js::{JsConfig, spawn_js_runtime};
use tessera_runtime::SiteRuntime;
use tessera_wasm::{WasmConfig, spawn_wasm_runtime};

use crate::router::normalize_host;
use crate::{HostConfig, HostError};

pub(crate) const MAX_REQUEST_BODY: usize = 1 << 20;
pub(crate) const MAX_RESPONSE_BODY: usize = 16 << 20;

pub(crate) struct SiteSlot {
    pub(crate) config: SiteConfig,
    pub(crate) runtime: Option<Arc<dyn SiteRuntime>>,
    /// Last runtime initialization error, retained for diagnostics/reload.
    #[allow(dead_code)]
    pub(crate) error: Option<String>,
}

pub(crate) struct SiteRegistry {
    pub(crate) hosts: HashMap<String, Arc<SiteSlot>>,
    pub(crate) default_slot: Option<Arc<SiteSlot>>,
    pub(crate) slots: Vec<Arc<SiteSlot>>,
    /// Root directory scanned for site subdirectories (used by reload/rescan).
    #[allow(dead_code)]
    pub(crate) sites_root: PathBuf,
}

impl SiteRegistry {
    pub(crate) fn scan(config: &HostConfig) -> Result<Self, HostError> {
        let entries = std::fs::read_dir(&config.sites_root).map_err(|err| {
            HostError::Io(format!(
                "failed to read sites root {}: {err}",
                config.sites_root.display()
            ))
        })?;

        let mut dirs = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => {
                    tracing::error!(
                        sites_root = %config.sites_root.display(),
                        error = %err,
                        "failed to read sites directory entry"
                    );
                    continue;
                }
            };
            match entry.file_type() {
                Ok(file_type) if file_type.is_dir() => dirs.push(entry.path()),
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(
                        path = %entry.path().display(),
                        error = %err,
                        "failed to inspect sites directory entry"
                    );
                }
            }
        }
        dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

        let mut registry = Self {
            hosts: HashMap::new(),
            default_slot: None,
            slots: Vec::new(),
            sites_root: config.sites_root.clone(),
        };
        let mut seen_ids = HashSet::new();

        for dir in dirs {
            let dir_name = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();

            let loaded = match load_site_config(&dir) {
                Ok(loaded) => loaded,
                Err(err) => {
                    tracing::error!(
                        site_dir = %dir_name,
                        error = %truncate_chars(&err.sanitized(), 300),
                        "skipping site with invalid config"
                    );
                    continue;
                }
            };

            let id = loaded.config.id.clone();
            if seen_ids.contains(&id) {
                tracing::error!(
                    site = %id,
                    site_dir = %dir_name,
                    "skipping site with duplicate id"
                );
                continue;
            }

            let mut domain_hosts = Vec::with_capacity(loaded.config.domains.len());
            let mut conflicting_host = None;
            for domain in &loaded.config.domains {
                let host = normalize_host(&domain.host);
                if host.is_empty() || registry.hosts.contains_key(&host) {
                    conflicting_host = Some(host);
                    break;
                }
                domain_hosts.push(host);
            }
            if let Some(host) = conflicting_host {
                tracing::error!(
                    site = %id,
                    site_dir = %dir_name,
                    host = %host,
                    "skipping site with duplicate or invalid host"
                );
                continue;
            }

            if loaded.config.default && registry.default_slot.is_some() {
                tracing::error!(
                    site = %id,
                    site_dir = %dir_name,
                    "skipping site with extra default=true"
                );
                continue;
            }

            let (runtime, error) = spawn_slot_runtime(config, &loaded, &id);
            let slot = Arc::new(SiteSlot {
                config: loaded.config,
                runtime,
                error,
            });

            seen_ids.insert(id);
            for host in domain_hosts {
                registry.hosts.insert(host, slot.clone());
            }
            if slot.config.default {
                registry.default_slot = Some(slot.clone());
            }
            registry.slots.push(slot);
        }

        Ok(registry)
    }

    pub(crate) fn shutdown(&self) {
        for slot in &self.slots {
            if let Some(runtime) = &slot.runtime {
                runtime.shutdown();
            }
        }
    }
}

fn spawn_slot_runtime(
    host_config: &HostConfig,
    loaded: &tessera_config::LoadedSite,
    id: &str,
) -> (Option<Arc<dyn SiteRuntime>>, Option<String>) {
    match loaded.entry {
        SiteEntryKind::Js => {
            let asset_version = compute_asset_version(&loaded.dir, id);
            let js_config = JsConfig {
                site_id: id.to_string(),
                site_dir: loaded.dir.clone(),
                base_url: loaded.config.base_url.clone(),
                asset_version,
                settings: loaded.config.settings.clone(),
                runtime_timeout: loaded.config.runtime_timeout,
                max_request_body: MAX_REQUEST_BODY,
                max_response_body: MAX_RESPONSE_BODY,
            };
            match spawn_js_runtime(js_config) {
                Ok(runtime) => (Some(runtime), None),
                Err(err) => {
                    let message = truncate_chars(&err.to_string(), 300);
                    tracing::error!(site = %id, error = %message, "failed to start js runtime");
                    (None, Some(message))
                }
            }
        }
        SiteEntryKind::Wasm => {
            let wasm_config = WasmConfig {
                site_id: id.to_string(),
                site_dir: loaded.dir.clone(),
                data_dir: host_config.data_dir.join("sites").join(id),
                wasm: loaded.config.wasm.clone().unwrap_or_default(),
                settings: loaded.config.settings.clone(),
                runtime_timeout: loaded.config.runtime_timeout,
                max_request_body: MAX_REQUEST_BODY,
                max_response_body: MAX_RESPONSE_BODY,
            };
            match spawn_wasm_runtime(wasm_config) {
                Ok(runtime) => (Some(runtime), None),
                Err(err) => {
                    let message = truncate_chars(&err.to_string(), 300);
                    tracing::error!(site = %id, error = %message, "failed to start wasm runtime");
                    (None, Some(message))
                }
            }
        }
    }
}

/// Hash all regular files under `public/**` (sorted by relative path) and return
/// the first 16 lowercase hex characters of the SHA-256 digest, or an empty
/// string when the site has no `public` directory.
fn compute_asset_version(site_dir: &Path, site_id: &str) -> String {
    let public = site_dir.join("public");
    if !public.is_dir() {
        return String::new();
    }
    let mut files = Vec::new();
    collect_public_files(&public, &public, site_id, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    for (relative, path) in files {
        match std::fs::read(&path) {
            Ok(bytes) => hasher.update(&bytes),
            Err(err) => {
                tracing::warn!(
                    site = %site_id,
                    file = %relative,
                    error = %err,
                    "failed to read public file for asset version"
                );
            }
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn collect_public_files(root: &Path, dir: &Path, site_id: &str, out: &mut Vec<(String, PathBuf)>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            tracing::warn!(
                site = %site_id,
                dir = %dir.display(),
                error = %err,
                "failed to read public directory for asset version"
            );
            return;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_public_files(root, &path, site_id, out);
        } else if file_type.is_file() {
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            let relative = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((relative, path));
        }
    }
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        let mut truncated: String = value.chars().take(max_chars).collect();
        truncated.push_str("...");
        truncated
    }
}
