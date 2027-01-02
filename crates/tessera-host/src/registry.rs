//! Site discovery, configuration loading and runtime slot registry.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tessera_config::{LoadedSite, SiteConfig, SiteEntryKind, load_site_config};
use tessera_js::sites::SitesCapability;
use tessera_js::{JsConfig, JsDatabaseConfig, spawn_js_runtime};
use tessera_proxy::ProxyTable;
use tessera_runtime::{RuntimeError, RuntimeRequest, RuntimeResponse, SiteRuntime};
use tessera_wasm::{SharedKvHost, WasmConfig, spawn_wasm_runtime};

use crate::router::normalize_host;
use crate::sites::{ScopedSitesCapability, SitesWorkspace};
use crate::{HostConfig, HostError};

pub(crate) const MAX_REQUEST_BODY: usize = 1 << 20;
pub(crate) const MAX_RESPONSE_BODY: usize = 16 << 20;
const RESCAN_INTERVAL: Duration = Duration::from_secs(1);

/// Wrapper around a site runtime that supports deferred shutdown when a slot
/// is removed while requests still hold a reference to it.
///
/// Replacement drops the old lease without forcing shutdown; the underlying
/// worker exits naturally after the last in-flight reference is dropped.
pub(crate) struct RuntimeLease {
    inner: Arc<dyn SiteRuntime>,
    shutdown_on_drop: AtomicBool,
}

impl RuntimeLease {
    fn active(inner: Arc<dyn SiteRuntime>) -> Self {
        Self {
            inner,
            shutdown_on_drop: AtomicBool::new(false),
        }
    }

    pub(crate) async fn handle(
        &self,
        req: RuntimeRequest,
    ) -> Result<RuntimeResponse, RuntimeError> {
        self.inner.handle(req).await
    }

    pub(crate) fn shutdown(&self) {
        self.inner.shutdown();
    }

    pub(crate) fn proxy_table(&self) -> Option<Arc<ProxyTable>> {
        self.inner.proxy_table()
    }

    pub(crate) fn start_background(&self, handle: &tokio::runtime::Handle) {
        self.inner.start_background(handle);
    }

    pub(crate) fn stop_background(&self) {
        self.inner.stop_background();
    }

    fn retire(&self) {
        self.inner.stop_background();
        self.shutdown_on_drop.store(true, Ordering::Release);
    }
}

impl Drop for RuntimeLease {
    fn drop(&mut self) {
        if self.shutdown_on_drop.load(Ordering::Acquire) {
            self.inner.shutdown();
        }
    }
}

pub(crate) struct SiteSlot {
    pub(crate) config: SiteConfig,
    pub(crate) runtime: Option<Arc<RuntimeLease>>,
    /// Last runtime initialization error, retained for diagnostics/reload.
    #[allow(dead_code)]
    pub(crate) error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DomainEntry {
    Exact(String),
    Wildcard(String),
}

impl DomainEntry {
    fn display(&self) -> String {
        match self {
            Self::Exact(host) => host.clone(),
            Self::Wildcard(base) => format!("*.{base}"),
        }
    }
}

fn parse_domain_entry(raw: &str) -> Option<DomainEntry> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("*.") {
        let base = normalize_host(rest);
        if base.is_empty() || base.contains('*') {
            return None;
        }
        Some(DomainEntry::Wildcard(base))
    } else {
        let host = normalize_host(trimmed);
        if host.is_empty() || host.contains('*') {
            return None;
        }
        Some(DomainEntry::Exact(host))
    }
}

struct PathRoute {
    path: String,
    slot: Arc<SiteSlot>,
}

type RouteMap = HashMap<String, Vec<PathRoute>>;

pub(crate) struct RouteMatch {
    pub slot: Arc<SiteSlot>,
    pub mount_path: String,
    pub needs_trailing_slash: bool,
}

#[derive(Default)]
struct RegistryState {
    slots: BTreeMap<String, Arc<SiteSlot>>,
    hosts: RouteMap,
    wildcards: RouteMap,
    default_slot: Option<Arc<SiteSlot>>,
    /// Retired runtimes still draining in-flight requests while their lease is
    /// kept alive by router tasks; tracked so host shutdown can cancel them.
    retired: Vec<Weak<RuntimeLease>>,
}

impl RegistryState {
    fn track_retired(&mut self, lease: &Arc<RuntimeLease>) {
        self.retired.retain(|weak| weak.strong_count() > 0);
        self.retired.push(Arc::downgrade(lease));
    }
}

struct Assignment {
    slots: BTreeMap<String, Arc<SiteSlot>>,
    hosts: RouteMap,
    wildcards: RouteMap,
    default_slot: Option<Arc<SiteSlot>>,
    rejected: HashMap<String, String>,
}

struct ApplyOutcome {
    applied: bool,
    retired: Vec<Arc<SiteSlot>>,
}

pub(crate) struct SiteRegistry {
    config: Arc<HostConfig>,
    shared_kv: Arc<SharedKvHost>,
    /// Shared by every granted JS runtime (including reloads) so mutations are
    /// serialized across grantees and generations and upload sessions are
    /// visible to all authorized managers.
    sites_workspace: Arc<SitesWorkspace>,
    state: RwLock<RegistryState>,
    /// Serializes reload/rescan mutations without blocking request routing.
    reload_lock: Mutex<()>,
    /// Site directory -> last logged failure fingerprint.
    failures: Mutex<HashMap<String, String>>,
    last_rescan: Mutex<Option<Instant>>,
    runtime_handle: Mutex<Option<tokio::runtime::Handle>>,
    shutdown: AtomicBool,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

enum SpawnFailure {
    Js(String),
    Wasm(String),
}

impl SpawnFailure {
    fn message(&self) -> &str {
        match self {
            Self::Js(message) | Self::Wasm(message) => message,
        }
    }

    fn log_start_failure(&self, site: &str) {
        let summary = sanitize_runtime_error(self.message());
        match self {
            Self::Js(_) => {
                tracing::error!(site = %site, error = %summary, "failed to start js runtime");
            }
            Self::Wasm(_) => {
                tracing::error!(site = %site, error = %summary, "failed to start wasm runtime");
            }
        }
    }
}

impl SiteRegistry {
    pub(crate) fn scan(config: &Arc<HostConfig>) -> Result<Self, HostError> {
        let dirs = list_site_dirs(&config.sites_root).map_err(|err| {
            HostError::Io(format!(
                "failed to read sites root {}: {err}",
                config.sites_root.display()
            ))
        })?;

        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let registry = Self {
            config: config.clone(),
            shared_kv: Arc::new(SharedKvHost::new()),
            sites_workspace: Arc::new(SitesWorkspace::new(
                config.sites_root.clone(),
                config.data_dir.clone(),
            )),
            state: RwLock::new(RegistryState::default()),
            reload_lock: Mutex::new(()),
            failures: Mutex::new(HashMap::new()),
            last_rescan: Mutex::new(None),
            runtime_handle: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            shutdown_tx,
        };

        let mut slots = BTreeMap::new();
        let mut hosts: RouteMap = HashMap::new();
        let mut wildcards: RouteMap = HashMap::new();
        let mut default_slot: Option<Arc<SiteSlot>> = None;
        let mut seen_ids = HashSet::new();

        for (dir_name, dir) in dirs {
            let loaded = match load_site_config(&dir) {
                Ok(loaded) => loaded,
                Err(err) => {
                    let summary = truncate_chars(&err.sanitized(), 300);
                    if registry.record_failure(&dir_name, &format!("config:{summary}")) {
                        tracing::error!(
                            site_dir = %dir_name,
                            error = %summary,
                            "skipping site with invalid config"
                        );
                    }
                    continue;
                }
            };

            let id = loaded.config.id.clone();
            if seen_ids.contains(&id) {
                let summary = format!("duplicate id {id}");
                if registry.record_failure(&dir_name, &format!("conflict:{summary}")) {
                    tracing::error!(
                        site = %id,
                        site_dir = %dir_name,
                        "skipping site with duplicate id"
                    );
                }
                continue;
            }

            let mut domain_entries = Vec::with_capacity(loaded.config.domains.len());
            let mut conflict: Option<(String, String)> = None;
            for domain in &loaded.config.domains {
                let Some(entry) = parse_domain_entry(&domain.host) else {
                    conflict = Some((String::new(), "invalid host".to_string()));
                    break;
                };
                let path = domain.path.as_str();
                let duplicate = match &entry {
                    DomainEntry::Exact(host) => route_exists(&hosts, host, path),
                    DomainEntry::Wildcard(base) => route_exists(&wildcards, base, path),
                };
                if duplicate {
                    let host = entry.display();
                    let summary = format!("duplicate host {host} path {path}");
                    conflict = Some((host, summary));
                    break;
                }
                domain_entries.push((entry, domain.path.clone()));
            }
            if let Some((host, summary)) = conflict {
                if registry.record_failure(&dir_name, &format!("conflict:{summary}")) {
                    tracing::error!(
                        site = %id,
                        site_dir = %dir_name,
                        host = %host,
                        error = %summary,
                        "skipping site with duplicate or invalid host"
                    );
                }
                continue;
            }

            if loaded.config.default && default_slot.is_some() {
                let summary = "extra default=true".to_string();
                if registry.record_failure(&dir_name, &format!("conflict:{summary}")) {
                    tracing::error!(
                        site = %id,
                        site_dir = %dir_name,
                        "skipping site with extra default=true"
                    );
                }
                continue;
            }

            let (runtime, error) = match spawn_slot_runtime(
                config,
                &loaded,
                &id,
                &registry.shared_kv,
                &registry.sites_workspace,
            ) {
                Ok(runtime) => (Some(Arc::new(RuntimeLease::active(runtime))), None),
                Err(failure) => {
                    let message = truncate_chars(failure.message(), 300);
                    if registry.record_failure(&id, &format!("runtime:{message}")) {
                        failure.log_start_failure(&id);
                    }
                    (None, Some(message))
                }
            };
            let slot = Arc::new(SiteSlot {
                config: loaded.config,
                runtime,
                error,
            });
            let default_site = slot.config.default;

            seen_ids.insert(id);
            for (entry, path) in domain_entries {
                let route = PathRoute {
                    path,
                    slot: slot.clone(),
                };
                match entry {
                    DomainEntry::Exact(host) => hosts.entry(host).or_default().push(route),
                    DomainEntry::Wildcard(base) => wildcards.entry(base).or_default().push(route),
                }
            }
            if default_site {
                default_slot = Some(slot.clone());
            }
            slots.insert(dir_name, slot);
        }
        sort_routes(&mut hosts);
        sort_routes(&mut wildcards);

        *write_lock(&registry.state) = RegistryState {
            slots,
            hosts,
            wildcards,
            default_slot,
            retired: Vec::new(),
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            registry.attach_runtime_handle(handle);
        }
        Ok(registry)
    }

    pub(crate) fn attach_runtime_handle(&self, handle: tokio::runtime::Handle) {
        {
            let mut guard = lock_mutex(&self.runtime_handle);
            if guard.is_none() {
                *guard = Some(handle.clone());
            }
        }
        let slots: Vec<Arc<SiteSlot>> = {
            let state = read_lock(&self.state);
            state.slots.values().cloned().collect()
        };
        for slot in slots {
            if let Some(runtime) = &slot.runtime {
                runtime.start_background(&handle);
            }
        }
    }

    fn current_runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        lock_mutex(&self.runtime_handle).clone()
    }

    pub(crate) fn resolve(&self, host: &str) -> Option<Arc<SiteSlot>> {
        let state = read_lock(&self.state);
        if !host.is_empty() {
            if let Some(routes) = state.hosts.get(host) {
                return select_host_slot(routes);
            }
            if let Some((label, base)) = host.split_once('.')
                && !label.is_empty()
                && let Some(routes) = state.wildcards.get(base)
            {
                return select_host_slot(routes);
            }
        }
        state.default_slot.clone()
    }

    pub(crate) fn resolve_request(&self, host: &str, path: &str) -> Option<RouteMatch> {
        let state = read_lock(&self.state);
        if !host.is_empty() {
            if let Some(routes) = state.hosts.get(host) {
                return find_route(routes, path);
            }
            if let Some((label, base)) = host.split_once('.')
                && !label.is_empty()
                && let Some(routes) = state.wildcards.get(base)
            {
                return find_route(routes, path);
            }
        }
        state.default_slot.as_ref().map(|slot| RouteMatch {
            slot: slot.clone(),
            mount_path: "/".to_string(),
            needs_trailing_slash: false,
        })
    }

    pub(crate) fn local_certificate_dir_for(&self, host: &str) -> Option<PathBuf> {
        let host = normalize_host(host);
        if host.is_empty() {
            return None;
        }
        let state = read_lock(&self.state);
        let mut exact = None;
        let mut wildcard = None;
        for (site_id, slot) in &state.slots {
            for (cert_name, cert) in &slot.config.certificates {
                if !matches!(cert.deploy, tessera_config::DeployConfig::Local) {
                    continue;
                }
                // Certificate ownership is host-level: mount paths do not
                // participate, so path-mounted sites share one local cert.
                let patterns = slot
                    .config
                    .domains
                    .iter()
                    .filter(|domain| domain.certificate.as_deref() == Some(cert_name.as_str()))
                    .map(|domain| domain.host.as_str())
                    .chain(cert.extra_domains.iter().map(String::as_str));
                for pattern in patterns {
                    let (matched, is_wildcard) = if let Some(base) = pattern.strip_prefix("*.") {
                        let matched = host
                            .strip_suffix(base)
                            .and_then(|prefix| prefix.strip_suffix('.'))
                            .is_some_and(|label| !label.is_empty() && !label.contains('.'));
                        (matched, true)
                    } else {
                        (pattern == host, false)
                    };
                    if !matched {
                        continue;
                    }
                    let dir = self
                        .config
                        .data_dir
                        .join("certs")
                        .join(site_id)
                        .join(cert_name);
                    if is_wildcard {
                        wildcard.get_or_insert(dir);
                    } else {
                        exact.get_or_insert(dir);
                    }
                }
            }
        }
        exact.or(wildcard)
    }

    pub(crate) fn has_host(&self, host: &str) -> bool {
        if host.is_empty() {
            return false;
        }
        let state = read_lock(&self.state);
        if state.hosts.contains_key(host) {
            return true;
        }
        host.split_once('.')
            .is_some_and(|(label, base)| !label.is_empty() && state.wildcards.contains_key(base))
    }

    pub(crate) fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    pub(crate) fn subscribe_shutdown(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    pub(crate) fn shutdown(&self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.shutdown_tx.send(true);
        let (slots, retired): (Vec<Arc<SiteSlot>>, Vec<Arc<RuntimeLease>>) = {
            let mut state = write_lock(&self.state);
            let slots = state.slots.values().cloned().collect();
            let retired = std::mem::take(&mut state.retired)
                .into_iter()
                .filter_map(|weak| weak.upgrade())
                .collect();
            (slots, retired)
        };
        for slot in slots {
            if let Some(runtime) = &slot.runtime {
                runtime.shutdown();
            }
        }
        for lease in retired {
            lease.shutdown();
        }
        self.shared_kv.clear();
    }

    /// Rebuild the runtime for one site directory, or remove it when the
    /// directory or `site.toml` is gone.
    pub(crate) fn reload_site(&self, site_name: &str) {
        let _guard = lock_mutex(&self.reload_lock);
        if self.is_shutdown() {
            return;
        }
        let dir = self.config.sites_root.join(site_name);
        if !dir.is_dir() || !dir.join("site.toml").is_file() {
            self.remove_site_locked(site_name);
            return;
        }

        let loaded = match load_site_config(&dir) {
            Ok(loaded) => loaded,
            Err(err) => {
                let summary = truncate_chars(&err.sanitized(), 300);
                self.log_reload_failure_once(site_name, &format!("config:{summary}"), &summary);
                return;
            }
        };
        let id = loaded.config.id.clone();
        let existing = read_lock(&self.state).slots.get(site_name).cloned();

        // Existing live slots always have precedence: reject a reload that
        // claims another live site's host/id/default instead of evicting it.
        {
            let existing_other: BTreeMap<String, Arc<SiteSlot>> = {
                let state = read_lock(&self.state);
                state
                    .slots
                    .iter()
                    .filter(|(key, _)| key.as_str() != site_name)
                    .map(|(key, slot)| (key.clone(), slot.clone()))
                    .collect()
            };
            if let Some(reason) = conflict_reason(&existing_other, &loaded.config) {
                let summary = format!("conflict: {reason}");
                self.log_reload_failure_once(site_name, &summary, &summary);
                return;
            }
        }

        let (runtime, error) = match spawn_slot_runtime(
            &self.config,
            &loaded,
            &id,
            &self.shared_kv,
            &self.sites_workspace,
        ) {
            Ok(runtime) => {
                if let Some(handle) = self.current_runtime_handle() {
                    runtime.start_background(&handle);
                }
                (Some(Arc::new(RuntimeLease::active(runtime))), None)
            }
            Err(failure) => {
                let message = truncate_chars(failure.message(), 300);
                let fingerprint_input = format!("runtime:{message}");
                let summary = format!("runtime start failed: {}", sanitize_runtime_error(&message));
                self.log_reload_failure_once(site_name, &fingerprint_input, &summary);
                if existing.is_some() {
                    // Failed reload keeps the previous config and runtime.
                    return;
                }
                (None, Some(message))
            }
        };

        if self.is_shutdown() {
            if let Some(runtime) = runtime {
                runtime.shutdown();
            }
            return;
        }

        let new_slot = Arc::new(SiteSlot {
            config: loaded.config,
            runtime,
            error,
        });
        let success = new_slot.runtime.is_some();
        let assignment = {
            let mut entries = read_lock(&self.state).slots.clone();
            entries.insert(site_name.to_string(), new_slot);
            let (hosts, wildcards, default_slot) = build_routing(&entries);
            Assignment {
                slots: entries,
                hosts,
                wildcards,
                default_slot,
                rejected: HashMap::new(),
            }
        };
        let outcome = self.apply_assignment(assignment, Some(site_name));
        if outcome.applied && success {
            self.clear_failure(site_name);
        }
        drop(outcome.retired);
    }

    /// Rescan the sites root, adding new/previous-rejected sites and removing
    /// directories or `site.toml` files that disappeared.
    pub(crate) fn rescan(&self) {
        let _guard = lock_mutex(&self.reload_lock);
        if self.is_shutdown() {
            return;
        }
        let dirs = match list_site_dirs(&self.config.sites_root) {
            Ok(dirs) => dirs,
            Err(err) => {
                tracing::error!(
                    sites_root = %self.config.sites_root.display(),
                    error = %err,
                    "failed to rescan sites root"
                );
                return;
            }
        };
        let dir_map: BTreeMap<String, PathBuf> = dirs.into_iter().collect();
        let current = read_lock(&self.state).slots.clone();

        let mut entries = BTreeMap::new();
        for (key, slot) in &current {
            if let Some(dir) = dir_map.get(key)
                && dir.join("site.toml").is_file()
            {
                entries.insert(key.clone(), slot.clone());
            }
        }

        let mut candidates: Vec<(String, LoadedSite)> = Vec::new();
        for (name, dir) in &dir_map {
            if entries.contains_key(name) || !dir.join("site.toml").is_file() {
                continue;
            }
            match load_site_config(dir) {
                Ok(loaded) => candidates.push((name.clone(), loaded)),
                Err(err) => {
                    let summary = truncate_chars(&err.sanitized(), 300);
                    if self.record_failure(name, &format!("config:{summary}")) {
                        tracing::error!(
                            site_dir = %name,
                            error = %summary,
                            "skipping site with invalid config"
                        );
                    }
                }
            }
        }

        let mut newcomers = BTreeMap::new();
        for (name, loaded) in &candidates {
            newcomers.insert(
                name.clone(),
                Arc::new(SiteSlot {
                    config: loaded.config.clone(),
                    runtime: None,
                    error: None,
                }),
            );
        }
        // Existing accepted slots keep precedence over conflicting newcomers.
        let assignment = assign_with_precedence(entries.clone(), newcomers);
        for (name, _) in &candidates {
            if !assignment.slots.contains_key(name) {
                let reason = assignment
                    .rejected
                    .get(name)
                    .cloned()
                    .unwrap_or_else(|| "conflict".to_string());
                let summary = format!("conflict: {reason}");
                self.log_reload_failure_once(name, &summary, &summary);
            }
        }

        let mut accepted_new: BTreeMap<String, Arc<SiteSlot>> = BTreeMap::new();
        let mut succeeded: Vec<String> = Vec::new();
        for (name, loaded) in &candidates {
            if !assignment.slots.contains_key(name) {
                continue;
            }
            if self.is_shutdown() {
                shutdown_slots(accepted_new.into_values().collect());
                return;
            }
            let id = loaded.config.id.clone();
            let (runtime, error, success) = match spawn_slot_runtime(
                &self.config,
                loaded,
                &id,
                &self.shared_kv,
                &self.sites_workspace,
            ) {
                Ok(runtime) => {
                    if let Some(handle) = self.current_runtime_handle() {
                        runtime.start_background(&handle);
                    }
                    (Some(Arc::new(RuntimeLease::active(runtime))), None, true)
                }
                Err(failure) => {
                    let message = truncate_chars(failure.message(), 300);
                    let fingerprint_input = format!("runtime:{message}");
                    let summary =
                        format!("runtime start failed: {}", sanitize_runtime_error(&message));
                    self.log_reload_failure_once(name, &fingerprint_input, &summary);
                    (None, Some(message), false)
                }
            };
            if success {
                succeeded.push(name.clone());
            }
            accepted_new.insert(
                name.clone(),
                Arc::new(SiteSlot {
                    config: loaded.config.clone(),
                    runtime,
                    error,
                }),
            );
            if self.is_shutdown() {
                shutdown_slots(accepted_new.into_values().collect());
                return;
            }
        }

        let final_assignment = assign_with_precedence(entries.clone(), accepted_new);
        let outcome = self.apply_assignment(final_assignment, None);
        if outcome.applied {
            for name in succeeded {
                self.clear_failure(&name);
            }
            for key in current.keys() {
                if !dir_map
                    .get(key)
                    .is_some_and(|dir| dir.join("site.toml").is_file())
                {
                    self.clear_failure(key);
                }
            }
        }
        drop(outcome.retired);
    }

    /// Trigger a rescan at most once per second for unknown-host requests.
    pub(crate) fn maybe_rescan(&self) -> bool {
        if self.is_shutdown() {
            return false;
        }
        {
            let mut last = lock_mutex(&self.last_rescan);
            let now = Instant::now();
            if let Some(previous) = *last
                && now.duration_since(previous) < RESCAN_INTERVAL
            {
                return false;
            }
            *last = Some(now);
        }
        self.rescan();
        true
    }

    fn remove_site_locked(&self, site_name: &str) {
        let removed = {
            let mut state = write_lock(&self.state);
            let Some(removed) = state.slots.remove(site_name) else {
                drop(state);
                self.clear_failure(site_name);
                return;
            };
            if let Some(runtime) = &removed.runtime {
                state.track_retired(runtime);
            }
            let (hosts, wildcards, default_slot) = build_routing(&state.slots);
            state.hosts = hosts;
            state.wildcards = wildcards;
            state.default_slot = default_slot;
            removed
        };
        if let Some(runtime) = &removed.runtime {
            runtime.retire();
        }
        drop(removed);
        self.shared_kv.remove_site(site_name);
        self.clear_failure(site_name);
    }

    fn apply_assignment(
        &self,
        assignment: Assignment,
        replacement_key: Option<&str>,
    ) -> ApplyOutcome {
        let Assignment {
            slots: new_slots,
            hosts,
            wildcards,
            default_slot,
            ..
        } = assignment;
        let removed_site_ids: Vec<String> = read_lock(&self.state)
            .slots
            .keys()
            .filter(|key| !new_slots.contains_key(*key))
            .cloned()
            .collect();
        let old_slots = {
            let mut state = write_lock(&self.state);
            if self.is_shutdown() {
                // Host shutdown raced with runtime construction: refuse the
                // insert and shut down newly built runtimes exactly once.
                let refused: Vec<Arc<SiteSlot>> = new_slots
                    .iter()
                    .filter(|(key, new_slot)| {
                        !state
                            .slots
                            .get(*key)
                            .is_some_and(|old_slot| Arc::ptr_eq(old_slot, new_slot))
                    })
                    .map(|(_, slot)| slot.clone())
                    .collect();
                drop(state);
                shutdown_slots(refused);
                return ApplyOutcome {
                    applied: false,
                    retired: Vec::new(),
                };
            }
            let old = std::mem::replace(&mut state.slots, new_slots.clone());
            state.hosts = hosts;
            state.wildcards = wildcards;
            state.default_slot = default_slot;
            for (key, old_slot) in &old {
                if new_slots
                    .get(key)
                    .is_some_and(|new_slot| Arc::ptr_eq(new_slot, old_slot))
                {
                    continue;
                }
                if let Some(runtime) = &old_slot.runtime {
                    state.track_retired(runtime);
                }
            }
            old
        };
        let mut retired = Vec::new();
        for (key, old_slot) in old_slots {
            if new_slots
                .get(&key)
                .is_some_and(|new_slot| Arc::ptr_eq(new_slot, &old_slot))
            {
                continue;
            }
            if Some(key.as_str()) == replacement_key {
                // Atomic replacement: stop old health checks immediately while
                // old in-flight requests drain with the previous proxy rules.
                if let Some(runtime) = &old_slot.runtime {
                    runtime.stop_background();
                }
                continue;
            }
            if let Some(runtime) = &old_slot.runtime {
                runtime.retire();
            }
            retired.push(old_slot);
        }
        for site_id in removed_site_ids {
            self.shared_kv.remove_site(&site_id);
        }
        ApplyOutcome {
            applied: true,
            retired,
        }
    }

    fn record_failure(&self, site: &str, input: &str) -> bool {
        let fingerprint = failure_fingerprint(input);
        let mut failures = lock_mutex(&self.failures);
        if failures.get(site).is_some_and(|prev| *prev == fingerprint) {
            return false;
        }
        failures.insert(site.to_string(), fingerprint);
        true
    }

    fn clear_failure(&self, site: &str) {
        lock_mutex(&self.failures).remove(site);
    }

    fn log_reload_failure_once(&self, site: &str, fingerprint_input: &str, summary: &str) {
        if self.record_failure(site, fingerprint_input) {
            tracing::error!(
                site = %site,
                error = %truncate_chars(summary, 300),
                "site reload failed"
            );
        }
    }
}

fn failure_fingerprint(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn apply_slot(
    key: String,
    slot: Arc<SiteSlot>,
    slots: &mut BTreeMap<String, Arc<SiteSlot>>,
    hosts: &mut RouteMap,
    wildcards: &mut RouteMap,
    default_slot: &mut Option<Arc<SiteSlot>>,
    seen_ids: &mut HashSet<String>,
) -> Result<(), String> {
    let id = slot.config.id.clone();
    if seen_ids.contains(&id) {
        return Err("duplicate id".to_string());
    }
    let mut domain_entries = Vec::with_capacity(slot.config.domains.len());
    for domain in &slot.config.domains {
        let Some(entry) = parse_domain_entry(&domain.host) else {
            return Err("invalid host".to_string());
        };
        let path = domain.path.as_str();
        let duplicate = match &entry {
            DomainEntry::Exact(host) => route_exists(hosts, host, path),
            DomainEntry::Wildcard(base) => route_exists(wildcards, base, path),
        };
        if duplicate {
            return Err(format!("duplicate host {} path {path}", entry.display()));
        }
        domain_entries.push((entry, domain.path.clone()));
    }
    if slot.config.default && default_slot.is_some() {
        return Err("extra default=true".to_string());
    }
    seen_ids.insert(id);
    for (entry, path) in domain_entries {
        let route = PathRoute {
            path,
            slot: slot.clone(),
        };
        match entry {
            DomainEntry::Exact(host) => hosts.entry(host).or_default().push(route),
            DomainEntry::Wildcard(base) => wildcards.entry(base).or_default().push(route),
        }
    }
    if slot.config.default {
        *default_slot = Some(slot.clone());
    }
    slots.insert(key, slot);
    Ok(())
}

/// Assign slots with `existing` accepted slots retaining precedence; newcomers
/// are considered in sorted directory order afterwards.
fn assign_with_precedence(
    existing: BTreeMap<String, Arc<SiteSlot>>,
    newcomers: BTreeMap<String, Arc<SiteSlot>>,
) -> Assignment {
    let mut slots = BTreeMap::new();
    let mut hosts: RouteMap = HashMap::new();
    let mut wildcards: RouteMap = HashMap::new();
    let mut default_slot: Option<Arc<SiteSlot>> = None;
    let mut rejected = HashMap::new();
    let mut seen_ids = HashSet::new();

    for (key, slot) in existing {
        if let Err(reason) = apply_slot(
            key.clone(),
            slot,
            &mut slots,
            &mut hosts,
            &mut wildcards,
            &mut default_slot,
            &mut seen_ids,
        ) {
            rejected.insert(key, reason);
        }
    }
    for (key, slot) in newcomers {
        if let Err(reason) = apply_slot(
            key.clone(),
            slot,
            &mut slots,
            &mut hosts,
            &mut wildcards,
            &mut default_slot,
            &mut seen_ids,
        ) {
            rejected.insert(key, reason);
        }
    }
    sort_routes(&mut hosts);
    sort_routes(&mut wildcards);

    Assignment {
        slots,
        hosts,
        wildcards,
        default_slot,
        rejected,
    }
}

/// Cold-start assignment: sorted directory first-wins.
#[cfg(test)]
fn compute_assignment(entries: BTreeMap<String, Arc<SiteSlot>>) -> Assignment {
    assign_with_precedence(BTreeMap::new(), entries)
}

fn conflict_reason(
    existing: &BTreeMap<String, Arc<SiteSlot>>,
    config: &SiteConfig,
) -> Option<String> {
    let mut routes: HashSet<(String, String)> = HashSet::new();
    let mut ids: HashSet<String> = HashSet::new();
    let mut default_taken = false;
    for slot in existing.values() {
        ids.insert(slot.config.id.clone());
        for domain in &slot.config.domains {
            if let Some(entry) = parse_domain_entry(&domain.host) {
                routes.insert((entry.display(), domain.path.clone()));
            }
        }
        if slot.config.default {
            default_taken = true;
        }
    }
    if ids.contains(&config.id) {
        return Some("duplicate id".to_string());
    }
    for domain in &config.domains {
        let Some(entry) = parse_domain_entry(&domain.host) else {
            return Some("invalid host".to_string());
        };
        let host = entry.display();
        if routes.contains(&(host.clone(), domain.path.clone())) {
            return Some(format!("duplicate host {host} path {}", domain.path));
        }
    }
    if config.default && default_taken {
        return Some("extra default=true".to_string());
    }
    None
}

fn shutdown_slots(slots: Vec<Arc<SiteSlot>>) {
    for slot in &slots {
        if let Some(runtime) = &slot.runtime {
            runtime.shutdown();
        }
    }
    drop(slots);
}

fn sanitize_runtime_error(message: &str) -> String {
    // Runtime error strings may echo JS source/values; keep only the
    // category prefix (e.g. "js syntax error") for log-safe summaries.
    match message.find(": ") {
        Some(index) if index > 0 && index <= 32 => message[..index].to_string(),
        _ => "runtime error".to_string(),
    }
}

fn build_routing(
    slots: &BTreeMap<String, Arc<SiteSlot>>,
) -> (RouteMap, RouteMap, Option<Arc<SiteSlot>>) {
    let mut hosts: RouteMap = HashMap::new();
    let mut wildcards: RouteMap = HashMap::new();
    let mut default_slot = None;
    for slot in slots.values() {
        for domain in &slot.config.domains {
            let routes = match parse_domain_entry(&domain.host) {
                Some(DomainEntry::Exact(host)) => hosts.entry(host).or_default(),
                Some(DomainEntry::Wildcard(base)) => wildcards.entry(base).or_default(),
                None => continue,
            };
            if !routes.iter().any(|route| route.path == domain.path) {
                routes.push(PathRoute {
                    path: domain.path.clone(),
                    slot: slot.clone(),
                });
            }
        }
        if slot.config.default {
            default_slot = Some(slot.clone());
        }
    }
    sort_routes(&mut hosts);
    sort_routes(&mut wildcards);
    (hosts, wildcards, default_slot)
}

fn route_exists(routes: &RouteMap, host: &str, path: &str) -> bool {
    routes
        .get(host)
        .is_some_and(|entries| entries.iter().any(|route| route.path == path))
}

fn sort_routes(routes: &mut RouteMap) {
    for entries in routes.values_mut() {
        entries.sort_by_key(|route| std::cmp::Reverse(route.path.len()));
    }
}

fn find_route(routes: &[PathRoute], path: &str) -> Option<RouteMatch> {
    routes.iter().find_map(|route| {
        let matches = route.path == "/"
            || path == route.path
            || path
                .strip_prefix(&route.path)
                .is_some_and(|rest| rest.starts_with('/'));
        if !matches {
            return None;
        }
        Some(RouteMatch {
            slot: route.slot.clone(),
            mount_path: route.path.clone(),
            needs_trailing_slash: route.path != "/" && path == route.path,
        })
    })
}

/// Backward-compatible `resolve(host)` selection within a host group: prefer
/// the root route when present, otherwise the deterministic longest route.
fn select_host_slot(routes: &[PathRoute]) -> Option<Arc<SiteSlot>> {
    routes
        .iter()
        .find(|route| route.path == "/")
        .or_else(|| routes.first())
        .map(|route| route.slot.clone())
}

fn list_site_dirs(sites_root: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let entries = std::fs::read_dir(sites_root)?;
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                tracing::error!(
                    sites_root = %sites_root.display(),
                    error = %err,
                    "failed to read sites directory entry"
                );
                continue;
            }
        };
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    continue;
                }
                dirs.push((name, entry.path()));
            }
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
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(dirs)
}

fn spawn_slot_runtime(
    host_config: &HostConfig,
    loaded: &LoadedSite,
    id: &str,
    shared_kv: &Arc<SharedKvHost>,
    sites_workspace: &Arc<SitesWorkspace>,
) -> Result<Arc<dyn SiteRuntime>, SpawnFailure> {
    let databases = loaded
        .config
        .databases
        .iter()
        .map(|(name, db)| {
            (
                name.clone(),
                JsDatabaseConfig {
                    name: name.clone(),
                    driver: db.driver.clone(),
                    dsn: db.dsn.clone(),
                    read_dsns: db.read_dsns.clone(),
                    default: db.default,
                    max_open_conns: db.max_open_conns,
                    max_idle_conns: db.max_idle_conns,
                    conn_max_lifetime: db.conn_max_lifetime,
                    conn_max_idle_time: db.conn_max_idle_time,
                },
            )
        })
        .collect();
    match loaded.entry {
        SiteEntryKind::Js => {
            let asset_version = compute_asset_version(&loaded.dir, id);
            let sites = match host_config.capabilities.sites.get(id) {
                Some(grant) => {
                    let capability: Arc<dyn SitesCapability> =
                        Arc::new(ScopedSitesCapability::new(
                            sites_workspace.clone(),
                            id.to_string(),
                            grant.clone(),
                        ));
                    Some(capability)
                }
                None => None,
            };
            let js_config = JsConfig {
                site_id: id.to_string(),
                site_dir: loaded.dir.clone(),
                base_url: loaded.config.base_url.clone(),
                asset_version,
                settings: loaded.config.settings.clone(),
                runtime_timeout: loaded.config.runtime_timeout,
                max_request_body: MAX_REQUEST_BODY,
                max_response_body: MAX_RESPONSE_BODY,
                databases,
                sites,
            };
            spawn_js_runtime(js_config)
                .map_err(|err| SpawnFailure::Js(truncate_chars(&err.to_string(), 300)))
        }
        SiteEntryKind::Wasm => {
            let wasm_config = WasmConfig {
                site_id: id.to_string(),
                site_dir: loaded.dir.clone(),
                data_dir: host_config.data_dir.join("sites").join(id),
                wasm: loaded.config.wasm.clone().unwrap_or_default(),
                settings: loaded.config.settings.clone(),
                databases,
                shared_kv_host: Some(shared_kv.clone()),
                runtime_timeout: loaded.config.runtime_timeout,
                max_request_body: MAX_REQUEST_BODY,
                max_response_body: MAX_RESPONSE_BODY,
            };
            spawn_wasm_runtime(wasm_config)
                .map_err(|err| SpawnFailure::Wasm(truncate_chars(&err.to_string(), 300)))
        }
    }
}

fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|err| err.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|err| err.into_inner())
}

fn lock_mutex<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(|err| err.into_inner())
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    struct FakeRuntime {
        body: &'static str,
        shutdown_called: Arc<AtomicBool>,
        started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    #[async_trait::async_trait]
    impl SiteRuntime for FakeRuntime {
        async fn handle(&self, _req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError> {
            let started = self.started.lock().unwrap().take();
            if let Some(started) = started {
                let _ = started.send(());
            }
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            Ok(RuntimeResponse::new(
                http::StatusCode::OK,
                bytes::Bytes::from_static(self.body.as_bytes()),
            ))
        }

        fn shutdown(&self) {
            self.shutdown_called.store(true, Ordering::SeqCst);
        }
    }

    fn test_config(root: &Path, sites: PathBuf) -> Arc<HostConfig> {
        Arc::new(HostConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            base_url: None,
            sites_root: sites,
            data_dir: root.join("data"),
            trust_proxy: false,
            version: "2.0.0".into(),
            watch_debounce: Duration::from_millis(50),
            capabilities: Default::default(),
            acme_challenges: None,
            https_listen: None,
            tls_alpn_challenges: None,
        })
    }

    fn site_slot_config() -> SiteConfig {
        tessera_config::parse_site_config(
            "app",
            "base_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
            SiteEntryKind::Js,
        )
        .unwrap()
    }

    fn registry_with_slot(
        config: Arc<HostConfig>,
        runtime: Option<Arc<RuntimeLease>>,
    ) -> SiteRegistry {
        let slot = Arc::new(SiteSlot {
            config: site_slot_config(),
            runtime,
            error: None,
        });
        let mut slots = BTreeMap::new();
        slots.insert("app".to_string(), slot);
        let (hosts, wildcards, default_slot) = build_routing(&slots);
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let sites_workspace = Arc::new(SitesWorkspace::new(
            config.sites_root.clone(),
            config.data_dir.clone(),
        ));
        SiteRegistry {
            config,
            shared_kv: Arc::new(SharedKvHost::new()),
            sites_workspace,
            state: RwLock::new(RegistryState {
                slots,
                hosts,
                wildcards,
                default_slot,
                retired: Vec::new(),
            }),
            reload_lock: Mutex::new(()),
            failures: Mutex::new(HashMap::new()),
            last_rescan: Mutex::new(None),
            runtime_handle: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            shutdown_tx,
        }
    }

    fn replace_test_slot(registry: &SiteRegistry, runtime: Arc<RuntimeLease>) {
        let new_slot = Arc::new(SiteSlot {
            config: site_slot_config(),
            runtime: Some(runtime),
            error: None,
        });
        let mut entries = read_lock(&registry.state).slots.clone();
        entries.insert("app".to_string(), new_slot);
        let assignment = compute_assignment(entries);
        let outcome = registry.apply_assignment(assignment, Some("app"));
        assert!(outcome.applied);
        drop(outcome.retired);
    }

    fn http_request() -> Request<axum::body::Body> {
        Request::builder()
            .uri("/")
            .header("host", "app.example.com")
            .body(axum::body::Body::empty())
            .unwrap()
    }

    #[test]
    fn local_certificate_dir_prefers_exact_and_matches_single_label_wildcard() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let write = |id: &str, toml: &str| {
            let dir = sites.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("site.toml"), toml).unwrap();
            std::fs::write(
                dir.join("index.js"),
                "app.get(\"/\", function(){ return \"ok\"; });",
            )
            .unwrap();
        };
        write(
            "alpha",
            r#"base_url = "https://a.example.com"
[[domains]]
host = "a.example.com"
certificate = "exact"
[[domains]]
host = "wild.example.com"
certificate = "wild"
[certificates.exact]
zone = "example.com"
[certificates.exact.dns]
type = "aliyun"
[certificates.exact.deploy]
driver = "local"
[certificates.wild]
zone = "example.com"
extra_domains = ["*.example.com"]
[certificates.wild.dns]
type = "aliyun"
[certificates.wild.deploy]
driver = "local"
"#,
        );
        write(
            "beta",
            r#"base_url = "https://alb.other.test"
[[domains]]
host = "alb.other.test"
certificate = "web"
[certificates.web]
zone = "other.test"
[certificates.web.dns]
type = "aliyun"
[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = "lsn-1"
default = true
"#,
        );
        let config = test_config(root.path(), sites);
        let registry = SiteRegistry::scan(&config).unwrap();
        let certs = root.path().join("data").join("certs");
        assert_eq!(
            registry.local_certificate_dir_for("A.EXAMPLE.COM."),
            Some(certs.join("alpha").join("exact"))
        );
        assert_eq!(
            registry.local_certificate_dir_for("b.example.com"),
            Some(certs.join("alpha").join("wild"))
        );
        assert_eq!(registry.local_certificate_dir_for("a.b.example.com"), None);
        assert_eq!(registry.local_certificate_dir_for("alb.other.test"), None);
        assert_eq!(registry.local_certificate_dir_for("unknown.test"), None);
        registry.shutdown();
    }

    #[tokio::test]
    async fn replacement_keeps_old_runtime_alive_until_inflight_finishes() {
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let config = test_config(root.path(), root.path().join("sites"));
        let old_shutdown = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (gate_tx, gate_rx) = tokio::sync::oneshot::channel();
        let old_inner = Arc::new(FakeRuntime {
            body: "old",
            shutdown_called: old_shutdown.clone(),
            started: Mutex::new(Some(started_tx)),
            gate: Mutex::new(Some(gate_rx)),
        });
        let old_weak = Arc::downgrade(&old_inner);
        let old_dyn: Arc<dyn SiteRuntime> = old_inner;
        let old_lease = Arc::new(RuntimeLease::active(old_dyn));
        let registry = Arc::new(registry_with_slot(config.clone(), Some(old_lease)));
        let app = crate::router::build_router(config, registry.clone());

        let app_for_req = app.clone();
        let inflight = tokio::spawn(async move {
            let resp = app_for_req.oneshot(http_request()).await.unwrap();
            let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            body.to_vec()
        });
        started_rx.await.unwrap();

        let new_shutdown = Arc::new(AtomicBool::new(false));
        let new_inner = Arc::new(FakeRuntime {
            body: "new",
            shutdown_called: new_shutdown.clone(),
            started: Mutex::new(None),
            gate: Mutex::new(None),
        });
        replace_test_slot(
            &registry,
            Arc::new(RuntimeLease::active(new_inner as Arc<dyn SiteRuntime>)),
        );

        assert!(
            !old_shutdown.load(Ordering::SeqCst),
            "replacement must not force-shutdown old runtime"
        );
        assert!(
            old_weak.upgrade().is_some(),
            "old runtime must stay alive while request is in flight"
        );

        let resp = app.clone().oneshot(http_request()).await.unwrap();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        assert_eq!(&body[..], b"new", "new requests must use new runtime");

        gate_tx.send(()).unwrap();
        let old_body = inflight.await.unwrap();
        assert_eq!(
            old_body, b"old",
            "in-flight request must finish on old runtime"
        );
        let deadline = Instant::now() + Duration::from_secs(1);
        while old_weak.upgrade().is_some() && Instant::now() < deadline {
            tokio::task::yield_now().await;
        }
        assert!(
            old_weak.upgrade().is_none(),
            "old runtime must drop after in-flight request finishes"
        );
        assert!(
            !old_shutdown.load(Ordering::SeqCst),
            "old runtime still must not have been force-shutdown"
        );
        assert!(!new_shutdown.load(Ordering::SeqCst));
        registry.shutdown();
    }

    #[tokio::test]
    async fn deletion_lets_inflight_finish_then_shuts_down_old_runtime() {
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let config = test_config(root.path(), root.path().join("sites"));
        let old_shutdown = Arc::new(AtomicBool::new(false));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (gate_tx, gate_rx) = tokio::sync::oneshot::channel();
        let old_inner = Arc::new(FakeRuntime {
            body: "old",
            shutdown_called: old_shutdown.clone(),
            started: Mutex::new(Some(started_tx)),
            gate: Mutex::new(Some(gate_rx)),
        });
        let old_weak = Arc::downgrade(&old_inner);
        let old_dyn: Arc<dyn SiteRuntime> = old_inner;
        let old_lease = Arc::new(RuntimeLease::active(old_dyn));
        let registry = Arc::new(registry_with_slot(config.clone(), Some(old_lease)));
        let app = crate::router::build_router(config, registry.clone());

        let app_for_req = app.clone();
        let inflight = tokio::spawn(async move {
            let resp = app_for_req.oneshot(http_request()).await.unwrap();
            let body = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            body.to_vec()
        });
        started_rx.await.unwrap();

        {
            let _guard = lock_mutex(&registry.reload_lock);
            registry.remove_site_locked("app");
        }
        assert!(
            !old_shutdown.load(Ordering::SeqCst),
            "in-flight request must not be cut off by forced shutdown"
        );

        let resp = app.clone().oneshot(http_request()).await.unwrap();
        assert_eq!(resp.status(), http::StatusCode::NOT_FOUND);

        gate_tx.send(()).unwrap();
        let old_body = inflight.await.unwrap();
        assert_eq!(old_body, b"old");
        let deadline = Instant::now() + Duration::from_secs(1);
        while old_weak.upgrade().is_some() && Instant::now() < deadline {
            tokio::task::yield_now().await;
        }
        assert!(old_weak.upgrade().is_none());
        assert!(
            old_shutdown.load(Ordering::SeqCst),
            "removed runtime must shut down after last reference drops"
        );
        registry.shutdown();
    }

    #[test]
    fn reload_failure_logs_once_per_fingerprint_without_secrets() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("app");
        std::fs::create_dir_all(&dir).unwrap();
        let valid_toml = "base_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n";
        std::fs::write(dir.join("site.toml"), valid_toml).unwrap();
        std::fs::write(
            dir.join("index.js"),
            br#"app.get("/", function(){ return "v1"; });"#,
        )
        .unwrap();
        let config = test_config(root.path(), sites.clone());
        let registry = SiteRegistry::scan(&config).unwrap();

        std::fs::write(
            dir.join("site.toml"),
            "base_url = \"https://app.example.com\"\n[[domains]]\nhost = \"app.example.com\"\ndsn = \"postgres://user:S3CR3T-DSN@db.example.com/app\n",
        )
        .unwrap();

        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer_buffer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || SharedWriter(writer_buffer.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            registry.reload_site("app");
            registry.reload_site("app");
        });

        let logs = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert_eq!(
            logs.matches("site reload failed").count(),
            1,
            "same failure fingerprint should log ERROR once: {logs}"
        );
        assert!(!logs.contains("S3CR3T"), "secret leaked into logs: {logs}");
        assert!(
            !logs.contains("postgres://user"),
            "DSN leaked into logs: {logs}"
        );
        let slot = registry.resolve("app.example.com").unwrap();
        assert!(
            slot.runtime.is_some(),
            "failed reload must retain old runtime"
        );
        registry.shutdown();
    }

    #[test]
    fn rescan_is_rate_limited_to_once_per_second() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        std::fs::create_dir_all(&sites).unwrap();
        let config = test_config(root.path(), sites.clone());
        let registry = SiteRegistry::scan(&config).unwrap();

        let late = sites.join("late");
        std::fs::create_dir_all(&late).unwrap();
        std::fs::write(
            late.join("site.toml"),
            "base_url=\"https://late.example.com\"\n[[domains]]\nhost=\"late.example.com\"\n",
        )
        .unwrap();
        std::fs::write(
            late.join("index.js"),
            br#"app.get("/", function(){ return "late"; });"#,
        )
        .unwrap();

        assert!(registry.maybe_rescan());
        assert!(registry.has_host("late.example.com"));
        assert!(
            !registry.maybe_rescan(),
            "second rescan within one second must be skipped"
        );
        registry.shutdown();
    }

    fn write_disk_site(dir: &Path, _id: &str, host: &str, default: bool, js: &[u8]) {
        std::fs::create_dir_all(dir).unwrap();
        let default_line = if default { "default=true\n" } else { "" };
        std::fs::write(
            dir.join("site.toml"),
            format!(
                "base_url=\"https://{host}\"\n{default_line}[[domains]]\nhost=\"{host}\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), js).unwrap();
    }

    fn write_path_site(dir: &Path, host: &str, path: &str, default: bool, js: &[u8]) {
        std::fs::create_dir_all(dir).unwrap();
        let default_line = if default { "default=true\n" } else { "" };
        let base_url = if path == "/" {
            format!("https://{host}")
        } else {
            format!("https://{host}{path}")
        };
        std::fs::write(
            dir.join("site.toml"),
            format!(
                "base_url=\"{base_url}\"\n{default_line}[[domains]]\nhost=\"{host}\"\npath=\"{path}\"\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), js).unwrap();
    }

    fn slot_with_domain(
        id: &str,
        base_url: &str,
        domain: &str,
        path: &str,
        default: bool,
    ) -> Arc<SiteSlot> {
        let default_line = if default { "default=true\n" } else { "" };
        slot_with_toml(
            id,
            &format!(
                "base_url=\"{base_url}\"\n{default_line}[[domains]]\nhost=\"{domain}\"\npath=\"{path}\"\n"
            ),
        )
    }

    fn sample_request(host: &str) -> RuntimeRequest {
        RuntimeRequest {
            method: http::Method::GET,
            uri: "/".parse().unwrap(),
            host: host.to_string(),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::new(),
        }
    }

    fn capture_logs<T>(f: impl FnOnce() -> T) -> (T, String) {
        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        let writer_buffer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || SharedWriter(writer_buffer.clone()))
            .finish();
        let result = tracing::subscriber::with_default(subscriber, f);
        let logs = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        (result, logs)
    }

    fn slot_with_toml(id: &str, toml_body: &str) -> Arc<SiteSlot> {
        let config = tessera_config::parse_site_config(id, toml_body, SiteEntryKind::Js).unwrap();
        Arc::new(SiteSlot {
            config,
            runtime: None,
            error: None,
        })
    }

    fn registry_from_slots(slots: BTreeMap<String, Arc<SiteSlot>>) -> SiteRegistry {
        let base = std::env::temp_dir();
        let config = test_config(&base, base.join("sites"));
        let (hosts, wildcards, default_slot) = build_routing(&slots);
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let sites_workspace = Arc::new(SitesWorkspace::new(
            config.sites_root.clone(),
            config.data_dir.clone(),
        ));
        SiteRegistry {
            config,
            shared_kv: Arc::new(SharedKvHost::new()),
            sites_workspace,
            state: RwLock::new(RegistryState {
                slots,
                hosts,
                wildcards,
                default_slot,
                retired: Vec::new(),
            }),
            reload_lock: Mutex::new(()),
            failures: Mutex::new(HashMap::new()),
            last_rescan: Mutex::new(None),
            runtime_handle: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            shutdown_tx,
        }
    }

    #[test]
    fn path_routes_same_host_longest_prefix_and_boundaries() {
        let mut slots = BTreeMap::new();
        slots.insert(
            "root".to_string(),
            slot_with_domain("root", "https://example.com", "example.com", "/", false),
        );
        slots.insert(
            "inkos".to_string(),
            slot_with_domain(
                "inkos",
                "https://example.com/inkos",
                "example.com",
                "/inkos",
                false,
            ),
        );
        slots.insert(
            "admin".to_string(),
            slot_with_domain(
                "admin",
                "https://example.com/admin",
                "example.com",
                "/admin",
                false,
            ),
        );
        slots.insert(
            "api".to_string(),
            slot_with_domain(
                "api",
                "https://example.com/inkos/api",
                "example.com",
                "/inkos/api",
                false,
            ),
        );
        let registry = registry_from_slots(slots);

        let matched = registry.resolve_request("example.com", "/inkos/x").unwrap();
        assert_eq!(matched.slot.config.id, "inkos");
        assert_eq!(matched.mount_path, "/inkos");
        assert!(!matched.needs_trailing_slash);

        let matched = registry.resolve_request("example.com", "/inkos").unwrap();
        assert_eq!(matched.slot.config.id, "inkos");
        assert_eq!(matched.mount_path, "/inkos");
        assert!(matched.needs_trailing_slash);

        let matched = registry.resolve_request("example.com", "/inkos/").unwrap();
        assert_eq!(matched.slot.config.id, "inkos");
        assert!(!matched.needs_trailing_slash);

        let matched = registry
            .resolve_request("example.com", "/inkos/api/v1")
            .unwrap();
        assert_eq!(matched.slot.config.id, "api");
        assert_eq!(matched.mount_path, "/inkos/api");
        assert!(!matched.needs_trailing_slash);

        let matched = registry
            .resolve_request("example.com", "/inkos/api")
            .unwrap();
        assert_eq!(matched.slot.config.id, "api");
        assert_eq!(matched.mount_path, "/inkos/api");
        assert!(matched.needs_trailing_slash);

        let matched = registry.resolve_request("example.com", "/inkos2").unwrap();
        assert_eq!(matched.slot.config.id, "root");
        assert_eq!(matched.mount_path, "/");
        assert!(!matched.needs_trailing_slash);

        // Callers pass only the URI path component, so query strings cannot
        // affect route selection.
        let matched = registry.resolve_request("example.com", "/other").unwrap();
        assert_eq!(matched.slot.config.id, "root");
        assert_eq!(matched.mount_path, "/");
        assert!(!matched.needs_trailing_slash);

        let matched = registry.resolve_request("example.com", "/admin/x").unwrap();
        assert_eq!(matched.slot.config.id, "admin");
        assert_eq!(matched.mount_path, "/admin");
        assert!(!matched.needs_trailing_slash);

        // resolve(host) is backward compatible: prefer the root route when a
        // host group has one, even if longer mounted routes also exist.
        assert_eq!(registry.resolve("example.com").unwrap().config.id, "root");
    }

    #[test]
    fn path_routes_conflict_and_host_priority() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        write_path_site(
            &sites.join("aaa"),
            "example.com",
            "/",
            false,
            br#"app.get("/", function(){ return "aaa"; });"#,
        );
        write_path_site(
            &sites.join("mid"),
            "example.com",
            "/inkos",
            false,
            br#"app.get("/", function(){ return "mid"; });"#,
        );
        write_path_site(
            &sites.join("zzz"),
            "example.com",
            "/inkos",
            false,
            br#"app.get("/", function(){ return "zzz"; });"#,
        );
        let config = test_config(root.path(), sites);
        let (registry, logs) = capture_logs(|| SiteRegistry::scan(&config).unwrap());
        assert_eq!(
            registry
                .resolve_request("example.com", "/inkos/x")
                .unwrap()
                .slot
                .config
                .id,
            "mid",
            "first site in directory order keeps the (host,path) route"
        );
        assert!(!read_lock(&registry.state).slots.contains_key("zzz"));
        assert!(logs.contains("duplicate host example.com"), "logs: {logs}");
        assert!(logs.contains("site_dir=zzz"), "logs: {logs}");
        registry.shutdown();

        let mut slots = BTreeMap::new();
        slots.insert(
            "wild".to_string(),
            slot_with_domain(
                "wild",
                "https://s.example.com/wild",
                "*.example.com",
                "/wild",
                false,
            ),
        );
        slots.insert(
            "exact".to_string(),
            slot_with_domain(
                "exact",
                "https://exact.example.com/only",
                "exact.example.com",
                "/only",
                false,
            ),
        );
        slots.insert(
            "fallback".to_string(),
            slot_with_domain(
                "fallback",
                "https://fallback.test",
                "fallback.test",
                "/",
                true,
            ),
        );
        let registry = registry_from_slots(slots);

        let matched = registry
            .resolve_request("exact.example.com", "/only/x")
            .unwrap();
        assert_eq!(matched.slot.config.id, "exact");
        assert_eq!(matched.mount_path, "/only");
        assert!(!matched.needs_trailing_slash);

        // An exact host whose routes exist but none match must not fall
        // through to wildcard or default routes.
        assert!(
            registry
                .resolve_request("exact.example.com", "/wild/x")
                .is_none()
        );
        assert!(registry.resolve_request("exact.example.com", "/").is_none());

        // Missing exact host falls to a single-label wildcard route.
        let matched = registry
            .resolve_request("x.example.com", "/wild/a")
            .unwrap();
        assert_eq!(matched.slot.config.id, "wild");
        assert_eq!(matched.mount_path, "/wild");
        assert!(!matched.needs_trailing_slash);

        // A wildcard host with no matching path also refuses to fall through.
        assert!(
            registry
                .resolve_request("x.example.com", "/other")
                .is_none()
        );

        // Multi-label hosts do not match the single-label wildcard.
        let matched = registry
            .resolve_request("a.b.example.com", "/anything")
            .unwrap();
        assert_eq!(matched.slot.config.id, "fallback");
        assert_eq!(matched.mount_path, "/");
        assert!(!matched.needs_trailing_slash);

        // No matching host/path falls back to the default site root.
        let matched = registry
            .resolve_request("unknown.test", "/anything")
            .unwrap();
        assert_eq!(matched.slot.config.id, "fallback");
        assert_eq!(matched.mount_path, "/");
        assert!(!matched.needs_trailing_slash);

        assert!(registry.has_host("exact.example.com"));
        assert!(registry.has_host("x.example.com"));
        assert!(!registry.has_host("unknown.test"));

        // Without a root route, "/" must not invent a match.
        let mut only_mounted = BTreeMap::new();
        only_mounted.insert(
            "inkos".to_string(),
            slot_with_domain(
                "inkos",
                "https://example.com/inkos",
                "example.com",
                "/inkos",
                false,
            ),
        );
        let mounted = registry_from_slots(only_mounted);
        assert!(mounted.resolve_request("example.com", "/").is_none());
        assert!(mounted.resolve_request("example.com", "/other").is_none());
        let matched = mounted.resolve_request("example.com", "/inkos").unwrap();
        assert_eq!(matched.slot.config.id, "inkos");
        assert!(matched.needs_trailing_slash);
        assert!(mounted.has_host("example.com"));
        assert_eq!(mounted.resolve("example.com").unwrap().config.id, "inkos");
    }

    #[test]
    fn path_routes_survive_rescan_and_reload() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        write_path_site(
            &sites.join("root-site"),
            "example.com",
            "/",
            false,
            br#"app.get("/", function(){ return "root"; });"#,
        );
        write_path_site(
            &sites.join("inkos"),
            "example.com",
            "/inkos",
            false,
            br#"app.get("/", function(){ return "inkos"; });"#,
        );
        let config = test_config(root.path(), sites.clone());
        let registry = SiteRegistry::scan(&config).unwrap();
        assert_eq!(
            registry
                .resolve_request("example.com", "/inkos/x")
                .unwrap()
                .slot
                .config
                .id,
            "inkos"
        );
        assert_eq!(
            registry
                .resolve_request("example.com", "/other")
                .unwrap()
                .slot
                .config
                .id,
            "root-site"
        );

        // Rescan picks up a newly added path route.
        write_path_site(
            &sites.join("admin"),
            "example.com",
            "/admin",
            false,
            br#"app.get("/", function(){ return "admin"; });"#,
        );
        registry.rescan();
        let matched = registry.resolve_request("example.com", "/admin/x").unwrap();
        assert_eq!(matched.slot.config.id, "admin");
        assert_eq!(matched.mount_path, "/admin");
        assert_eq!(
            registry
                .resolve_request("example.com", "/inkos/x")
                .unwrap()
                .slot
                .config
                .id,
            "inkos"
        );

        // Reload moves the site's route to a new path and removes the old one.
        write_path_site(
            &sites.join("inkos"),
            "example.com",
            "/docs",
            false,
            br#"app.get("/", function(){ return "inkos2"; });"#,
        );
        registry.reload_site("inkos");
        let matched = registry.resolve_request("example.com", "/docs/x").unwrap();
        assert_eq!(matched.slot.config.id, "inkos");
        assert_eq!(matched.mount_path, "/docs");
        assert_eq!(
            registry
                .resolve_request("example.com", "/inkos/x")
                .unwrap()
                .slot
                .config
                .id,
            "root-site"
        );

        // Removing a site removes its route.
        std::fs::remove_file(sites.join("admin").join("site.toml")).unwrap();
        registry.reload_site("admin");
        assert_eq!(
            registry
                .resolve_request("example.com", "/admin/x")
                .unwrap()
                .slot
                .config
                .id,
            "root-site"
        );
        assert_eq!(
            registry
                .resolve_request("example.com", "/docs/x")
                .unwrap()
                .slot
                .config
                .id,
            "inkos"
        );
        registry.shutdown();
    }

    #[test]
    fn wildcard_routes_exact_then_single_label_then_default() {
        let mut slots = BTreeMap::new();
        slots.insert(
            "wild".to_string(),
            slot_with_toml(
                "wild",
                "base_url=\"https://s.example.com\"\n[[domains]]\nhost=\"*.example.com\"\n",
            ),
        );
        slots.insert(
            "exact".to_string(),
            slot_with_toml(
                "exact",
                "base_url=\"https://api.example.com\"\n[[domains]]\nhost=\"api.example.com\"\n",
            ),
        );
        slots.insert(
            "other".to_string(),
            slot_with_toml(
                "other",
                "base_url=\"https://a.sub.example.com\"\n[[domains]]\nhost=\"*.sub.example.com\"\n",
            ),
        );
        slots.insert(
            "fallback".to_string(),
            slot_with_toml(
                "fallback",
                "base_url=\"https://fallback.test\"\ndefault=true\n[[domains]]\nhost=\"fallback.test\"\n",
            ),
        );
        let registry = registry_from_slots(slots);

        // Exact beats wildcard.
        assert_eq!(
            registry.resolve("api.example.com").unwrap().config.id,
            "exact"
        );
        // Single-label wildcard matches.
        assert_eq!(
            registry.resolve("x.example.com").unwrap().config.id,
            "wild"
        );
        // Multi-label and root do not match *.example.com, so they fall to default.
        assert_eq!(
            registry.resolve("a.b.example.com").unwrap().config.id,
            "fallback"
        );
        assert_eq!(
            registry.resolve("example.com").unwrap().config.id,
            "fallback"
        );
        assert_eq!(
            registry.resolve("unknown.test").unwrap().config.id,
            "fallback"
        );
        // Nested wildcard is matched by its own base.
        assert_eq!(
            registry.resolve("x.sub.example.com").unwrap().config.id,
            "other"
        );
        assert!(registry.has_host("x.example.com"));
        assert!(registry.has_host("api.example.com"));
        assert!(registry.has_host("x.sub.example.com"));
        assert!(!registry.has_host("a.b.example.com"));
        assert!(!registry.has_host("example.com"));
        assert!(!registry.has_host("unknown.test"));
    }

    #[test]
    fn removing_wildcard_site_releases_route_and_restores_default() {
        let mut slots = BTreeMap::new();
        slots.insert(
            "wild".to_string(),
            slot_with_toml(
                "wild",
                "base_url=\"https://s.example.com\"\n[[domains]]\nhost=\"*.example.com\"\n",
            ),
        );
        slots.insert(
            "fallback".to_string(),
            slot_with_toml(
                "fallback",
                "base_url=\"https://fallback.test\"\ndefault=true\n[[domains]]\nhost=\"fallback.test\"\n",
            ),
        );
        let registry = registry_from_slots(slots);
        assert_eq!(
            registry.resolve("x.example.com").unwrap().config.id,
            "wild"
        );
        assert!(registry.has_host("x.example.com"));

        registry.remove_site_locked("wild");
        assert_eq!(
            registry.resolve("x.example.com").unwrap().config.id,
            "fallback"
        );
        assert!(!registry.has_host("x.example.com"));
    }

    #[test]
    fn wildcard_scan_duplicate_conflict_and_exact_coexist() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let write_site = |id: &str, toml: &str, body: &'static str| {
            let dir = sites.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("site.toml"), toml).unwrap();
            std::fs::write(dir.join("index.js"), body).unwrap();
        };
        write_site(
            "aaa",
            "base_url=\"https://s.example.com\"\n[[domains]]\nhost=\"*.example.com\"\n",
            "app.get(\"/\", function(){ return \"aaa\"; });",
        );
        write_site(
            "zzz",
            "base_url=\"https://s2.example.com\"\n[[domains]]\nhost=\"*.example.com\"\n",
            "app.get(\"/\", function(){ return \"zzz\"; });",
        );
        write_site(
            "exact",
            "base_url=\"https://api.example.com\"\n[[domains]]\nhost=\"api.example.com\"\n",
            "app.get(\"/\", function(){ return \"exact\"; });",
        );
        let config = test_config(root.path(), sites);
        let (registry, logs) = capture_logs(|| SiteRegistry::scan(&config).unwrap());
        assert_eq!(
            registry.resolve("x.example.com").unwrap().config.id,
            "aaa"
        );
        assert_eq!(
            registry.resolve("api.example.com").unwrap().config.id,
            "exact"
        );
        assert!(!read_lock(&registry.state).slots.contains_key("zzz"));
        assert!(logs.contains("duplicate host *.example.com") || logs.contains("duplicate or invalid host"));
        assert!(logs.contains("site_dir=zzz"));
        registry.shutdown();
    }

    #[test]
    fn cold_start_sorted_first_wins_for_conflicting_directories() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        write_disk_site(
            &sites.join("aaa"),
            "aaa",
            "shared.example.com",
            false,
            br#"app.get("/", function(){ return "aaa"; });"#,
        );
        write_disk_site(
            &sites.join("zzz"),
            "zzz",
            "shared.example.com",
            false,
            br#"app.get("/", function(){ return "zzz"; });"#,
        );
        let config = test_config(root.path(), sites);
        let (registry, logs) = capture_logs(|| SiteRegistry::scan(&config).unwrap());
        assert_eq!(
            registry.resolve("shared.example.com").unwrap().config.id,
            "aaa"
        );
        assert!(!read_lock(&registry.state).slots.contains_key("zzz"));
        assert!(logs.contains("skipping site with duplicate or invalid host"));
        assert!(logs.contains("site_dir=zzz"));
        registry.shutdown();
    }

    #[tokio::test]
    async fn rescan_keeps_existing_site_when_earlier_newcomer_conflicts() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        write_disk_site(
            &sites.join("zzz"),
            "zzz",
            "shared.example.com",
            false,
            br#"app.get("/", function(){ return "zzz"; });"#,
        );
        let config = test_config(root.path(), sites.clone());
        let registry = SiteRegistry::scan(&config).unwrap();

        write_disk_site(
            &sites.join("aaa"),
            "aaa",
            "shared.example.com",
            false,
            br#"app.get("/", function(){ return "aaa"; });"#,
        );
        let (_, logs) = capture_logs(|| registry.rescan());
        assert!(
            logs.contains("site reload failed"),
            "expected conflict ERROR log, got: {logs}"
        );
        assert!(
            logs.contains("site=aaa"),
            "expected rejected aaa log: {logs}"
        );
        assert!(
            logs.contains("duplicate host shared.example.com"),
            "expected conflict reason in logs: {logs}"
        );
        let slot = registry.resolve("shared.example.com").unwrap();
        assert_eq!(
            slot.config.id, "zzz",
            "existing working site must keep the host"
        );
        let resp = slot
            .runtime
            .as_ref()
            .unwrap()
            .handle(sample_request("shared.example.com"))
            .await
            .unwrap();
        assert_eq!(&resp.body[..], b"\"zzz\"");
        registry.shutdown();
    }

    #[tokio::test]
    async fn reload_conflict_rejects_and_retains_old_config_and_runtime() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        write_disk_site(
            &sites.join("sitea"),
            "sitea",
            "a.example.com",
            true,
            br#"app.get("/", function(){ return "a"; });"#,
        );
        write_disk_site(
            &sites.join("siteb"),
            "siteb",
            "b.example.com",
            false,
            br#"app.get("/", function(){ return "b"; });"#,
        );
        let config = test_config(root.path(), sites.clone());
        let registry = SiteRegistry::scan(&config).unwrap();
        let old_slot = registry.resolve("b.example.com").unwrap();
        let old_runtime = old_slot.runtime.clone().unwrap();
        assert_eq!(old_slot.config.id, "siteb");

        // Claim the live site's default=true.
        std::fs::write(
            sites.join("siteb/site.toml"),
            "base_url=\"https://b.example.com\"\ndefault=true\n[[domains]]\nhost=\"b.example.com\"\n",
        )
        .unwrap();
        let (_, logs) = capture_logs(|| registry.reload_site("siteb"));
        assert!(
            logs.contains("site reload failed"),
            "expected default conflict ERROR log: {logs}"
        );
        assert!(logs.contains("extra default=true"), "logs: {logs}");
        let slot = registry.resolve("b.example.com").unwrap();
        assert!(Arc::ptr_eq(&slot, &old_slot), "old slot must be retained");
        assert!(!slot.config.default);
        assert!(Arc::ptr_eq(slot.runtime.as_ref().unwrap(), &old_runtime));
        let resp = slot
            .runtime
            .as_ref()
            .unwrap()
            .handle(sample_request("b.example.com"))
            .await
            .unwrap();
        assert_eq!(&resp.body[..], b"\"b\"");

        // Claim another live site's host.
        std::fs::write(
            sites.join("siteb/site.toml"),
            "base_url=\"https://a.example.com\"\n[[domains]]\nhost=\"a.example.com\"\n",
        )
        .unwrap();
        let (_, logs) = capture_logs(|| registry.reload_site("siteb"));
        assert!(logs.contains("site reload failed"), "logs: {logs}");
        assert!(
            logs.contains("duplicate host a.example.com"),
            "logs: {logs}"
        );
        let slot = registry.resolve("b.example.com").unwrap();
        assert!(Arc::ptr_eq(&slot, &old_slot));
        assert_eq!(
            registry.resolve("a.example.com").unwrap().config.id,
            "sitea"
        );

        // A config that still declares a top-level id is rejected on reload.
        std::fs::write(
            sites.join("siteb/site.toml"),
            "id=\"sitea\"\nbase_url=\"https://b.example.com\"\n[[domains]]\nhost=\"b.example.com\"\n",
        )
        .unwrap();
        let (_, logs) = capture_logs(|| registry.reload_site("siteb"));
        assert!(logs.contains("site reload failed"), "logs: {logs}");
        assert!(logs.contains("id"), "logs: {logs}");
        let slot = registry.resolve("b.example.com").unwrap();
        assert!(Arc::ptr_eq(&slot, &old_slot));
        registry.shutdown();
    }

    #[test]
    fn apply_after_shutdown_refuses_and_shuts_down_new_runtime() {
        let root = tempfile::tempdir().unwrap();
        let config = test_config(root.path(), root.path().join("sites"));
        let old_shutdown = Arc::new(AtomicBool::new(false));
        let old_inner = Arc::new(FakeRuntime {
            body: "old",
            shutdown_called: old_shutdown.clone(),
            started: Mutex::new(None),
            gate: Mutex::new(None),
        });
        let old_lease = Arc::new(RuntimeLease::active(old_inner as Arc<dyn SiteRuntime>));
        let registry = registry_with_slot(config, Some(old_lease));
        let old_slot = registry.resolve("app.example.com").unwrap();

        let new_shutdown = Arc::new(AtomicBool::new(false));
        let new_inner = Arc::new(FakeRuntime {
            body: "new",
            shutdown_called: new_shutdown.clone(),
            started: Mutex::new(None),
            gate: Mutex::new(None),
        });
        let new_slot = Arc::new(SiteSlot {
            config: site_slot_config(),
            runtime: Some(Arc::new(RuntimeLease::active(
                new_inner as Arc<dyn SiteRuntime>,
            ))),
            error: None,
        });
        let mut entries = read_lock(&registry.state).slots.clone();
        entries.insert("app".to_string(), new_slot);
        let assignment = compute_assignment(entries);

        registry.shutdown();
        assert!(old_shutdown.load(Ordering::SeqCst));
        let outcome = registry.apply_assignment(assignment, Some("app"));
        assert!(!outcome.applied, "apply must refuse once shutdown started");
        assert!(
            new_shutdown.load(Ordering::SeqCst),
            "refused freshly built runtime must be shut down"
        );
        let current = registry.resolve("app.example.com").unwrap();
        assert!(Arc::ptr_eq(&current, &old_slot));
    }

    #[tokio::test]
    async fn runtime_spawn_failure_logs_once_per_fingerprint_and_redacts_details() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("app");
        write_disk_site(
            &dir,
            "app",
            "app.example.com",
            false,
            br#"app.get("/", function(){ return "v1"; });"#,
        );
        let config = test_config(root.path(), sites);
        let registry = SiteRegistry::scan(&config).unwrap();

        std::fs::write(
            dir.join("index.js"),
            br#"throw new Error("S3CR3T-RUNTIME");"#,
        )
        .unwrap();
        let (_, logs) = capture_logs(|| {
            registry.reload_site("app");
            registry.reload_site("app");
        });
        assert_eq!(
            logs.matches("site reload failed").count(),
            1,
            "runtime failure must log once per fingerprint end-to-end: {logs}"
        );
        assert!(
            logs.matches("ERROR").count() == 1,
            "worker must not emit duplicate spawn-failure ERROR: {logs}"
        );
        assert!(
            !logs.contains("S3CR3T"),
            "runtime failure detail leaked into logs: {logs}"
        );
        let slot = registry.resolve("app.example.com").unwrap();
        let resp = slot
            .runtime
            .as_ref()
            .unwrap()
            .handle(sample_request("app.example.com"))
            .await
            .unwrap();
        assert_eq!(&resp.body[..], b"\"v1\"");
        registry.shutdown();
    }

    #[test]
    fn initial_scan_runtime_failure_log_is_sanitized() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        write_disk_site(
            &sites.join("bad"),
            "bad",
            "bad.example.com",
            false,
            br#"throw new Error("S3CR3T-INITIAL");"#,
        );
        let config = test_config(root.path(), sites);
        let (registry, logs) = capture_logs(|| SiteRegistry::scan(&config).unwrap());
        assert!(
            logs.contains("failed to start js runtime"),
            "expected initial runtime failure log: {logs}"
        );
        assert!(
            !logs.contains("S3CR3T"),
            "initial runtime failure detail leaked into logs: {logs}"
        );
        registry.shutdown();
    }

    #[tokio::test]
    async fn wasm_site_receives_configured_databases() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("wasm-db");
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = root.path().join("host-wasm.db");
        let dsn_path = db_path.display().to_string().replace('\\', "/");
        std::fs::write(
            dir.join("site.toml"),
            format!(
                "base_url=\"https://wasm.example.com\"\n[[domains]]\nhost=\"wasm.example.com\"\n[databases.main]\ndriver=\"sqlite\"\ndsn=\"file:{dsn_path}?_pragma=busy_timeout(5000)\"\ndefault=true\n"
            ),
        )
        .unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tessera-wasm/tests/fixtures/wasi_http_guest.wasm");
        std::fs::copy(fixture, dir.join("index.wasm")).unwrap();
        let config = test_config(root.path(), sites);
        let registry = SiteRegistry::scan(&config).unwrap();
        let slot = registry.resolve("wasm.example.com").unwrap();
        let runtime = slot.runtime.as_ref().unwrap();
        let post = |uri: &str, body: &'static str| RuntimeRequest {
            method: http::Method::POST,
            uri: uri.parse().unwrap(),
            host: "wasm.example.com".into(),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::from_static(body.as_bytes()),
        };
        let open = runtime
            .handle(post("/db-open?slot=main", ""))
            .await
            .unwrap();
        assert_eq!(&open.body[..], b"ok");
        let create = runtime
            .handle(post(
                "/db-exec?slot=main",
                "CREATE TABLE items (id TEXT PRIMARY KEY, value TEXT)",
            ))
            .await
            .unwrap();
        assert_eq!(&create.body[..], b"0");
        let insert = runtime
            .handle(post(
                "/db-exec?slot=main&p=text:a&p=text:host-config",
                "INSERT INTO items (id, value) VALUES (?, ?)",
            ))
            .await
            .unwrap();
        assert_eq!(&insert.body[..], b"1");
        let query = runtime
            .handle(post(
                "/db-query?slot=main&p=text:a",
                "SELECT value FROM items WHERE id = ?",
            ))
            .await
            .unwrap();
        assert_eq!(&query.body[..], b"value=text:host-config");
        registry.shutdown();
    }

    #[tokio::test]
    async fn wasm_site_shared_kv_survives_reload_and_is_cleared_on_removal() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let dir = sites.join("wasm-kv");
        std::fs::create_dir_all(&dir).unwrap();
        let site_toml = "base_url=\"https://kv.example.com\"\n[[domains]]\nhost=\"kv.example.com\"\n[wasm]\nworkers=2\n[wasm.shared_kv]\nmax_entries=16\neviction=\"lru\"\n";
        std::fs::write(dir.join("site.toml"), site_toml).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../tessera-wasm/tests/fixtures/wasi_http_guest.wasm");
        std::fs::copy(&fixture, dir.join("index.wasm")).unwrap();

        let config = test_config(root.path(), sites);
        let registry = SiteRegistry::scan(&config).unwrap();
        let get_req = |uri: &str| RuntimeRequest {
            method: http::Method::GET,
            uri: uri.parse().unwrap(),
            host: "kv.example.com".into(),
            headers: http::HeaderMap::new(),
            body: bytes::Bytes::new(),
        };
        let runtime = registry
            .resolve("kv.example.com")
            .unwrap()
            .runtime
            .clone()
            .unwrap();
        let set = runtime
            .handle(get_req("/skv-set?key=persisted&value=value"))
            .await
            .unwrap();
        assert_eq!(&set.body[..], b"true");
        // With two workers the round-robin read may land on the other worker.
        let read = runtime
            .handle(get_req("/skv-get?key=persisted"))
            .await
            .unwrap();
        assert_eq!(&read.body[..], b"text:value");
        assert_eq!(registry.shared_kv.site_count(), 1);

        // Hot reload reuses the host-level site namespace.
        registry.reload_site("wasm-kv");
        let reloaded = registry
            .resolve("kv.example.com")
            .unwrap()
            .runtime
            .clone()
            .unwrap();
        let read = reloaded
            .handle(get_req("/skv-get?key=persisted"))
            .await
            .unwrap();
        assert_eq!(&read.body[..], b"text:value");

        // Removing the site drops its namespace; re-adding it starts empty.
        std::fs::remove_file(dir.join("site.toml")).unwrap();
        registry.reload_site("wasm-kv");
        assert!(registry.resolve("kv.example.com").is_none());
        assert_eq!(registry.shared_kv.site_count(), 0);
        std::fs::write(dir.join("site.toml"), site_toml).unwrap();
        registry.reload_site("wasm-kv");
        let readded = registry
            .resolve("kv.example.com")
            .unwrap()
            .runtime
            .clone()
            .unwrap();
        let read = readded
            .handle(get_req("/skv-get?key=persisted"))
            .await
            .unwrap();
        assert!(read.body.is_empty());
        registry.shutdown();
        assert_eq!(registry.shared_kv.site_count(), 0);
    }

    #[derive(Clone)]
    struct SharedWriter(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
