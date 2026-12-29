//! Host implementation of the `tessera:shared-kv@0.1.0` WIT interface.
//!
//! A [`SharedKvHost`] owns one independent in-memory namespace per site. All
//! HTTP workers and the scheduler of a site share the same [`SiteKv`], while
//! different sites never share storage. Data lives only for the lifetime of the
//! Tessera process.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use moka::ops::compute::{CompResult, Op};
use moka::policy::{EvictionPolicy, Expiry};
use moka::sync::Cache;
use tessera_config::{SharedKvConfig, SharedKvEvictionPolicy};
use wasmtime::component::Accessor;

const MAX_TTL_MS: u64 = 10 * 365 * 24 * 60 * 60 * 1000;

mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "shared-kv-imports",
    });
}

use bindings::tessera::shared_kv::store as wit;

/// Errors returned by shared KV operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SharedKvError {
    #[error("invalid shared kv argument")]
    InvalidArgument,
    #[error("shared kv key is too large")]
    KeyTooLarge,
    #[error("shared kv value is too large")]
    ValueTooLarge,
    #[error("shared kv entry is too large")]
    EntryTooLarge,
    #[error("shared kv value has the wrong type")]
    WrongType,
    #[error("shared kv integer overflow")]
    Overflow,
}

/// Scalar values that may appear at the top level or inside lists and maps.
#[derive(Debug, Clone, PartialEq)]
pub enum SharedScalar {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
}

/// A value stored in a site's shared KV namespace.
#[derive(Debug, Clone, PartialEq)]
pub enum SharedValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
    List(Vec<SharedScalar>),
    Map(Vec<(String, SharedScalar)>),
}

/// Per-operation write controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WriteOptions {
    pub ttl_ms: Option<u64>,
    pub nx: bool,
    pub xx: bool,
    pub keep_ttl: bool,
}

/// Result of querying a key's expiration state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtlStatus {
    Missing,
    Persistent,
    Expiring(u64),
}

impl SharedScalar {
    fn validate(&self) -> Result<(), SharedKvError> {
        match self {
            Self::Float(value) if !value.is_finite() => Err(SharedKvError::InvalidArgument),
            _ => Ok(()),
        }
    }

    fn estimated_size(&self) -> u64 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::Int(_) | Self::Float(_) => 8,
            Self::Text(text) => text.len() as u64,
            Self::Bytes(bytes) => bytes.len() as u64,
        }
    }
}

impl SharedValue {
    fn validate(&self) -> Result<(), SharedKvError> {
        match self {
            Self::Float(value) if !value.is_finite() => Err(SharedKvError::InvalidArgument),
            Self::List(items) => {
                for item in items {
                    item.validate()?;
                }
                Ok(())
            }
            Self::Map(entries) => {
                for (_, item) in entries {
                    item.validate()?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn estimated_size(&self) -> u64 {
        match self {
            Self::Null => 0,
            Self::Bool(_) => 1,
            Self::Int(_) | Self::Float(_) => 8,
            Self::Text(text) => text.len() as u64,
            Self::Bytes(bytes) => bytes.len() as u64,
            Self::List(items) => items.iter().fold(0u64, |total, item| {
                total.saturating_add(item.estimated_size())
            }),
            Self::Map(entries) => entries.iter().fold(0u64, |total, (key, item)| {
                total
                    .saturating_add(key.len() as u64)
                    .saturating_add(item.estimated_size())
            }),
        }
    }
}

impl WriteOptions {
    fn validate(&self) -> Result<(), SharedKvError> {
        if self.nx && self.xx {
            return Err(SharedKvError::InvalidArgument);
        }
        if self.ttl_ms.is_some() && self.keep_ttl {
            return Err(SharedKvError::InvalidArgument);
        }
        if let Some(ttl_ms) = self.ttl_ms
            && (ttl_ms == 0 || ttl_ms > MAX_TTL_MS)
        {
            return Err(SharedKvError::InvalidArgument);
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct Item {
    value: SharedValue,
    expires_at: Option<Instant>,
}

impl Item {
    fn is_live(&self, now: Instant) -> bool {
        self.expires_at.is_none_or(|deadline| deadline > now)
    }
}

struct ItemExpiry;

impl Expiry<String, Item> for ItemExpiry {
    fn expire_after_create(
        &self,
        _key: &String,
        value: &Item,
        created_at: Instant,
    ) -> Option<Duration> {
        value
            .expires_at
            .map(|deadline| deadline.saturating_duration_since(created_at))
    }

    fn expire_after_update(
        &self,
        _key: &String,
        value: &Item,
        updated_at: Instant,
        _duration_until_expiry: Option<Duration>,
    ) -> Option<Duration> {
        value
            .expires_at
            .map(|deadline| deadline.saturating_duration_since(updated_at))
    }
}

fn entry_weight(key: &str, item: &Item) -> u64 {
    (key.len() as u64)
        .saturating_add(item.value.estimated_size())
        .max(1)
}

fn ttl_deadline(now: Instant, ttl_ms: u64) -> Result<Instant, SharedKvError> {
    if ttl_ms == 0 || ttl_ms > MAX_TTL_MS {
        return Err(SharedKvError::InvalidArgument);
    }
    now.checked_add(Duration::from_millis(ttl_ms))
        .ok_or(SharedKvError::InvalidArgument)
}

fn is_applied<T>(result: &CompResult<String, T>) -> bool {
    matches!(
        result,
        CompResult::Inserted(_) | CompResult::ReplacedWith(_)
    )
}

/// One site's shared in-memory key-value namespace.
pub struct SiteKv {
    config: SharedKvConfig,
    cache: Cache<String, Item>,
    bounded: bool,
}

impl SiteKv {
    fn new(config: SharedKvConfig) -> Self {
        let bounded = config.max_entries.is_some() || config.max_bytes.is_some();
        let mut builder = Cache::<String, Item>::builder().expire_after(ItemExpiry);
        if bounded {
            let policy = match config.eviction {
                SharedKvEvictionPolicy::Lru => EvictionPolicy::lru(),
                SharedKvEvictionPolicy::TinyLfu => EvictionPolicy::tiny_lfu(),
            };
            builder = builder.eviction_policy(policy);
            match (config.max_entries, config.max_bytes) {
                (Some(entries), None) => {
                    builder = builder
                        .max_capacity(entries.max(1))
                        .weigher(|_key: &String, _item: &Item| 1);
                }
                (None, Some(bytes)) => {
                    builder =
                        builder
                            .max_capacity(bytes.max(1))
                            .weigher(|key: &String, item: &Item| {
                                entry_weight(key, item).min(u32::MAX as u64) as u32
                            });
                }
                (Some(entries), Some(bytes)) => {
                    let entries = entries.max(1);
                    let bytes = bytes.max(1);
                    let min_weight = bytes.div_ceil(entries).min(u32::MAX as u64) as u32;
                    builder =
                        builder
                            .max_capacity(bytes)
                            .weigher(move |key: &String, item: &Item| {
                                entry_weight(key, item)
                                    .max(min_weight as u64)
                                    .min(u32::MAX as u64) as u32
                            });
                }
                (None, None) => {}
            }
        }
        Self {
            config,
            cache: builder.build(),
            bounded,
        }
    }

    pub fn config(&self) -> &SharedKvConfig {
        &self.config
    }

    fn run_maintenance(&self) {
        if self.bounded {
            self.cache.run_pending_tasks();
        }
    }

    fn validate_key(&self, key: &str) -> Result<(), SharedKvError> {
        if let Some(max) = self.config.max_key_bytes
            && key.len() as u64 > max
        {
            return Err(SharedKvError::KeyTooLarge);
        }
        Ok(())
    }

    fn validate_value(&self, key: &str, value: &SharedValue) -> Result<(), SharedKvError> {
        value.validate()?;
        self.validate_key(key)?;
        if let Some(max) = self.config.max_value_bytes
            && value.estimated_size() > max
        {
            return Err(SharedKvError::ValueTooLarge);
        }
        if let Some(max) = self.config.max_bytes {
            let weight = (key.len() as u64)
                .saturating_add(value.estimated_size())
                .max(1);
            if weight > max {
                return Err(SharedKvError::EntryTooLarge);
            }
        }
        Ok(())
    }

    fn default_deadline(&self, now: Instant) -> Option<Instant> {
        self.config.default_ttl.and_then(|ttl| now.checked_add(ttl))
    }

    fn resolve_expiry(
        &self,
        now: Instant,
        options: &WriteOptions,
        existing: Option<Option<Instant>>,
    ) -> Option<Instant> {
        if let Some(ttl_ms) = options.ttl_ms {
            // Validated by `WriteOptions::validate`.
            return ttl_deadline(now, ttl_ms).ok();
        }
        if options.keep_ttl
            && let Some(existing_expiry) = existing
        {
            return existing_expiry;
        }
        self.default_deadline(now)
    }

    pub fn get(&self, key: &str) -> Option<SharedValue> {
        let now = Instant::now();
        match self.cache.get(key) {
            Some(item) if item.is_live(now) => Some(item.value),
            Some(_) => {
                self.cache.invalidate(key);
                None
            }
            None => None,
        }
    }

    pub fn set(
        &self,
        key: String,
        value: SharedValue,
        options: WriteOptions,
    ) -> Result<bool, SharedKvError> {
        options.validate()?;
        self.validate_value(&key, &value)?;

        let result = self
            .cache
            .entry(key)
            .and_try_compute_with::<_, SharedKvError>(|maybe_entry| {
                let now = Instant::now();
                let live = maybe_entry
                    .map(|entry| entry.into_value())
                    .filter(|item| item.is_live(now));
                if (options.nx && live.is_some()) || (options.xx && live.is_none()) {
                    return Ok(Op::Nop);
                }
                let expires_at =
                    self.resolve_expiry(now, &options, live.as_ref().map(|item| item.expires_at));
                Ok(Op::Put(Item { value, expires_at }))
            })?;
        let applied = is_applied(&result);
        if applied {
            self.run_maintenance();
        }
        Ok(applied)
    }

    pub fn delete(&self, key: &str) -> bool {
        let removed = self.cache.remove(key);
        self.run_maintenance();
        removed.is_some_and(|item| item.is_live(Instant::now()))
    }

    pub fn exists(&self, key: &str) -> bool {
        self.cache.contains_key(key)
    }

    pub fn expire(&self, key: &str, ttl_ms: u64) -> Result<bool, SharedKvError> {
        let now = Instant::now();
        let deadline = ttl_deadline(now, ttl_ms)?;
        let result = self
            .cache
            .entry(key.to_string())
            .and_try_compute_with::<_, SharedKvError>(|maybe_entry| {
                let now = Instant::now();
                let Some(mut item) = maybe_entry
                    .map(|entry| entry.into_value())
                    .filter(|item| item.is_live(now))
                else {
                    return Ok(Op::Nop);
                };
                item.expires_at = Some(deadline);
                Ok(Op::Put(item))
            })?;
        let applied = is_applied(&result);
        if applied {
            self.run_maintenance();
        }
        Ok(applied)
    }

    pub fn persist(&self, key: &str) -> bool {
        let result = self
            .cache
            .entry(key.to_string())
            .and_try_compute_with::<_, SharedKvError>(|maybe_entry| {
                let now = Instant::now();
                let Some(mut item) = maybe_entry
                    .map(|entry| entry.into_value())
                    .filter(|item| item.is_live(now))
                else {
                    return Ok(Op::Nop);
                };
                if item.expires_at.is_none() {
                    return Ok(Op::Nop);
                }
                item.expires_at = None;
                Ok(Op::Put(item))
            })
            .unwrap_or_else(|_| unreachable!("persist closure is infallible"));
        let applied = is_applied(&result);
        if applied {
            self.run_maintenance();
        }
        applied
    }

    pub fn ttl(&self, key: &str) -> TtlStatus {
        let now = Instant::now();
        match self.cache.get(key) {
            Some(item) if item.is_live(now) => match item.expires_at {
                None => TtlStatus::Persistent,
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(now);
                    let millis = remaining
                        .as_nanos()
                        .div_ceil(1_000_000)
                        .min(u64::MAX as u128) as u64;
                    TtlStatus::Expiring(millis)
                }
            },
            Some(_) => {
                self.cache.invalidate(key);
                TtlStatus::Missing
            }
            None => TtlStatus::Missing,
        }
    }

    pub fn increment(&self, key: &str, delta: i64) -> Result<i64, SharedKvError> {
        self.validate_key(key)?;
        let result = self
            .cache
            .entry(key.to_string())
            .and_try_compute_with::<_, SharedKvError>(|maybe_entry| {
                let now = Instant::now();
                let live = maybe_entry
                    .map(|entry| entry.into_value())
                    .filter(|item| item.is_live(now));
                match live {
                    Some(mut item) => {
                        let SharedValue::Int(current) = item.value else {
                            return Err(SharedKvError::WrongType);
                        };
                        let next = current.checked_add(delta).ok_or(SharedKvError::Overflow)?;
                        item.value = SharedValue::Int(next);
                        Ok(Op::Put(item))
                    }
                    None => {
                        let value = SharedValue::Int(delta);
                        self.validate_value(key, &value)?;
                        let expires_at = self.default_deadline(now);
                        Ok(Op::Put(Item { value, expires_at }))
                    }
                }
            })?;
        match result {
            CompResult::Inserted(entry) | CompResult::ReplacedWith(entry) => {
                self.run_maintenance();
                match entry.into_value().value {
                    SharedValue::Int(value) => Ok(value),
                    _ => unreachable!("increment stores an integer"),
                }
            }
            _ => unreachable!("increment always writes an entry"),
        }
    }

    pub fn compare_and_swap(
        &self,
        key: &str,
        expected: Option<&SharedValue>,
        new_value: SharedValue,
        options: WriteOptions,
    ) -> Result<bool, SharedKvError> {
        options.validate()?;
        if let Some(expected) = expected {
            expected.validate()?;
        }
        self.validate_value(key, &new_value)?;

        let result = self
            .cache
            .entry(key.to_string())
            .and_try_compute_with::<_, SharedKvError>(|maybe_entry| {
                let now = Instant::now();
                let live = maybe_entry
                    .map(|entry| entry.into_value())
                    .filter(|item| item.is_live(now));
                let matches = match (expected, &live) {
                    (None, None) => true,
                    (Some(expected), Some(item)) => expected == &item.value,
                    _ => false,
                };
                if !matches {
                    return Ok(Op::Nop);
                }
                if (options.nx && live.is_some()) || (options.xx && live.is_none()) {
                    return Ok(Op::Nop);
                }
                let expires_at =
                    self.resolve_expiry(now, &options, live.as_ref().map(|item| item.expires_at));
                Ok(Op::Put(Item {
                    value: new_value,
                    expires_at,
                }))
            })?;
        let applied = is_applied(&result);
        if applied {
            self.run_maintenance();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn keys(&self) -> Vec<String> {
        let now = Instant::now();
        let mut keys: Vec<String> = self
            .cache
            .iter()
            .filter(|(_, item)| item.is_live(now))
            .map(|(key, _)| key.as_ref().clone())
            .collect();
        keys.sort();
        keys
    }

    pub fn clear(&self) {
        self.cache.invalidate_all();
        if self.bounded {
            self.cache.run_pending_tasks();
        }
    }
}

/// Host-level owner of all sites' shared KV namespaces.
pub struct SharedKvHost {
    sites: RwLock<HashMap<String, Arc<SiteKv>>>,
}

impl std::fmt::Debug for SharedKvHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let count = self
            .sites
            .read()
            .map(|sites| sites.len())
            .unwrap_or_default();
        f.debug_struct("SharedKvHost")
            .field("sites", &count)
            .finish()
    }
}

impl Default for SharedKvHost {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedKvHost {
    pub fn new() -> Self {
        Self {
            sites: RwLock::new(HashMap::new()),
        }
    }

    /// Return the namespace for `site_id`, creating it on first use.
    ///
    /// Existing namespaces are reused across hot reloads; changed limits take
    /// effect only after the site namespace is removed or the process restarts.
    pub fn site(&self, site_id: &str, config: SharedKvConfig) -> Arc<SiteKv> {
        if let Ok(sites) = self.sites.read()
            && let Some(existing) = sites.get(site_id)
        {
            warn_if_config_changed(site_id, &existing.config, &config);
            return existing.clone();
        }
        let mut sites = self.sites.write().unwrap_or_else(|err| err.into_inner());
        if let Some(existing) = sites.get(site_id) {
            warn_if_config_changed(site_id, &existing.config, &config);
            return existing.clone();
        }
        let kv = Arc::new(SiteKv::new(config));
        sites.insert(site_id.to_string(), kv.clone());
        kv
    }

    /// Remove one site's namespace and drop its data. Returns whether it existed.
    pub fn remove_site(&self, site_id: &str) -> bool {
        self.sites
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .remove(site_id)
            .is_some()
    }

    /// Remove all site namespaces.
    pub fn clear(&self) {
        self.sites
            .write()
            .unwrap_or_else(|err| err.into_inner())
            .clear();
    }

    /// Number of site namespaces currently managed by this host.
    pub fn site_count(&self) -> usize {
        self.sites
            .read()
            .map(|sites| sites.len())
            .unwrap_or_default()
    }
}

fn warn_if_config_changed(site_id: &str, current: &SharedKvConfig, requested: &SharedKvConfig) {
    if current != requested {
        tracing::warn!(
            site = %site_id,
            "shared_kv configuration changed; existing namespace keeps its original limits until site removal or process restart"
        );
    }
}

fn scalar_from_wit(value: wit::Scalar) -> Result<SharedScalar, SharedKvError> {
    match value {
        wit::Scalar::Null => Ok(SharedScalar::Null),
        wit::Scalar::Boolean(flag) => Ok(SharedScalar::Bool(flag)),
        wit::Scalar::Integer(integer) => Ok(SharedScalar::Int(integer)),
        wit::Scalar::Float(float) if float.is_finite() => Ok(SharedScalar::Float(float)),
        wit::Scalar::Float(_) => Err(SharedKvError::InvalidArgument),
        wit::Scalar::Text(text) => Ok(SharedScalar::Text(text)),
        wit::Scalar::Bytes(bytes) => Ok(SharedScalar::Bytes(bytes)),
    }
}

fn value_from_wit(value: wit::Value) -> Result<SharedValue, SharedKvError> {
    match value {
        wit::Value::Null => Ok(SharedValue::Null),
        wit::Value::Boolean(flag) => Ok(SharedValue::Bool(flag)),
        wit::Value::Integer(integer) => Ok(SharedValue::Int(integer)),
        wit::Value::Float(float) if float.is_finite() => Ok(SharedValue::Float(float)),
        wit::Value::Float(_) => Err(SharedKvError::InvalidArgument),
        wit::Value::Text(text) => Ok(SharedValue::Text(text)),
        wit::Value::Bytes(bytes) => Ok(SharedValue::Bytes(bytes)),
        wit::Value::List(items) => items
            .into_iter()
            .map(scalar_from_wit)
            .collect::<Result<Vec<_>, _>>()
            .map(SharedValue::List),
        wit::Value::Map(entries) => entries
            .into_iter()
            .map(|(key, value)| scalar_from_wit(value).map(|value| (key, value)))
            .collect::<Result<Vec<_>, _>>()
            .map(SharedValue::Map),
    }
}

fn scalar_to_wit(value: SharedScalar) -> wit::Scalar {
    match value {
        SharedScalar::Null => wit::Scalar::Null,
        SharedScalar::Bool(flag) => wit::Scalar::Boolean(flag),
        SharedScalar::Int(integer) => wit::Scalar::Integer(integer),
        SharedScalar::Float(float) => wit::Scalar::Float(float),
        SharedScalar::Text(text) => wit::Scalar::Text(text),
        SharedScalar::Bytes(bytes) => wit::Scalar::Bytes(bytes),
    }
}

fn value_to_wit(value: SharedValue) -> wit::Value {
    match value {
        SharedValue::Null => wit::Value::Null,
        SharedValue::Bool(flag) => wit::Value::Boolean(flag),
        SharedValue::Int(integer) => wit::Value::Integer(integer),
        SharedValue::Float(float) => wit::Value::Float(float),
        SharedValue::Text(text) => wit::Value::Text(text),
        SharedValue::Bytes(bytes) => wit::Value::Bytes(bytes),
        SharedValue::List(items) => {
            wit::Value::List(items.into_iter().map(scalar_to_wit).collect())
        }
        SharedValue::Map(entries) => wit::Value::Map(
            entries
                .into_iter()
                .map(|(key, value)| (key, scalar_to_wit(value)))
                .collect(),
        ),
    }
}

fn options_from_wit(options: Option<wit::WriteOptions>) -> WriteOptions {
    options
        .map(|options| WriteOptions {
            ttl_ms: options.ttl_ms,
            nx: options.nx,
            xx: options.xx,
            keep_ttl: options.keep_ttl,
        })
        .unwrap_or_default()
}

fn map_error(error: SharedKvError) -> wit::Error {
    match error {
        SharedKvError::InvalidArgument => wit::Error::InvalidArgument,
        SharedKvError::KeyTooLarge => wit::Error::KeyTooLarge,
        SharedKvError::ValueTooLarge => wit::Error::ValueTooLarge,
        SharedKvError::EntryTooLarge => wit::Error::EntryTooLarge,
        SharedKvError::WrongType => wit::Error::WrongType,
        SharedKvError::Overflow => wit::Error::Overflow,
    }
}

pub(crate) struct SharedKvView<'a> {
    site: &'a SiteKv,
}

impl<'a> SharedKvView<'a> {
    pub(crate) fn new(site: &'a SiteKv) -> Self {
        Self { site }
    }
}

impl wit::Host for SharedKvView<'_> {}

impl<T> wit::HostWithStore<T> for HasSharedKv {
    async fn get(accessor: &Accessor<T, Self>, key: String) -> Option<wit::Value> {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.get(&key).map(value_to_wit)
        })
    }

    async fn set(
        accessor: &Accessor<T, Self>,
        key: String,
        value: wit::Value,
        options: Option<wit::WriteOptions>,
    ) -> Result<bool, wit::Error> {
        accessor.with(|mut access| {
            let view = access.get();
            let value = value_from_wit(value).map_err(map_error)?;
            view.site
                .set(key, value, options_from_wit(options))
                .map_err(map_error)
        })
    }

    async fn delete(accessor: &Accessor<T, Self>, key: String) -> bool {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.delete(&key)
        })
    }

    async fn exists(accessor: &Accessor<T, Self>, key: String) -> bool {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.exists(&key)
        })
    }

    async fn expire(
        accessor: &Accessor<T, Self>,
        key: String,
        ttl_ms: u64,
    ) -> Result<bool, wit::Error> {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.expire(&key, ttl_ms).map_err(map_error)
        })
    }

    async fn persist(accessor: &Accessor<T, Self>, key: String) -> bool {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.persist(&key)
        })
    }

    async fn ttl(accessor: &Accessor<T, Self>, key: String) -> wit::TtlStatus {
        accessor.with(|mut access| {
            let view = access.get();
            match view.site.ttl(&key) {
                TtlStatus::Missing => wit::TtlStatus::Missing,
                TtlStatus::Persistent => wit::TtlStatus::Persistent,
                TtlStatus::Expiring(ms) => wit::TtlStatus::Expiring(ms),
            }
        })
    }

    async fn increment(
        accessor: &Accessor<T, Self>,
        key: String,
        delta: i64,
    ) -> Result<i64, wit::Error> {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.increment(&key, delta).map_err(map_error)
        })
    }

    async fn compare_and_swap(
        accessor: &Accessor<T, Self>,
        key: String,
        expected: Option<wit::Value>,
        new_value: wit::Value,
        options: Option<wit::WriteOptions>,
    ) -> Result<bool, wit::Error> {
        accessor.with(|mut access| {
            let view = access.get();
            let expected = expected
                .map(value_from_wit)
                .transpose()
                .map_err(map_error)?;
            let new_value = value_from_wit(new_value).map_err(map_error)?;
            view.site
                .compare_and_swap(
                    &key,
                    expected.as_ref(),
                    new_value,
                    options_from_wit(options),
                )
                .map_err(map_error)
        })
    }

    async fn keys(accessor: &Accessor<T, Self>) -> Vec<String> {
        accessor.with(|mut access| {
            let view = access.get();
            view.site.keys()
        })
    }
}
struct HasSharedKv;

impl wasmtime::component::HasData for HasSharedKv {
    type Data<'a> = SharedKvView<'a>;
}

pub(crate) fn add_to_linker<T: Send + 'static>(
    linker: &mut wasmtime::component::Linker<T>,
    view: fn(&mut T) -> SharedKvView<'_>,
) -> wasmtime::Result<()> {
    bindings::tessera::shared_kv::store::add_to_linker::<T, HasSharedKv>(linker, view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn config() -> SharedKvConfig {
        SharedKvConfig::default()
    }

    fn set_text(kv: &SiteKv, key: &str, value: &str) -> bool {
        kv.set(
            key.to_string(),
            SharedValue::Text(value.to_string()),
            WriteOptions::default(),
        )
        .unwrap()
    }

    #[test]
    fn types_roundtrip_and_basic_operations() {
        let kv = SiteKv::new(config());
        let values = vec![
            ("null", SharedValue::Null),
            ("bool", SharedValue::Bool(true)),
            ("int", SharedValue::Int(i64::MIN)),
            ("float", SharedValue::Float(-1.5)),
            ("text", SharedValue::Text("hello".into())),
            ("bytes", SharedValue::Bytes(vec![0, 1, 255])),
            (
                "list",
                SharedValue::List(vec![
                    SharedScalar::Null,
                    SharedScalar::Bool(false),
                    SharedScalar::Int(7),
                    SharedScalar::Float(2.5),
                    SharedScalar::Text("x".into()),
                    SharedScalar::Bytes(vec![9, 8]),
                ]),
            ),
            (
                "map",
                SharedValue::Map(vec![
                    ("a".into(), SharedScalar::Int(1)),
                    ("b".into(), SharedScalar::Text("two".into())),
                ]),
            ),
        ];
        for (key, value) in &values {
            assert!(
                kv.set(key.to_string(), value.clone(), WriteOptions::default())
                    .unwrap()
            );
            assert_eq!(kv.get(key).as_ref(), Some(value), "{key}");
            assert!(kv.exists(key));
        }
        assert_eq!(
            kv.keys(),
            vec![
                "bool", "bytes", "float", "int", "list", "map", "null", "text"
            ]
        );
        assert!(kv.delete("bool"));
        assert!(!kv.delete("bool"));
        assert!(!kv.exists("bool"));
        assert_eq!(kv.get("bool"), None);
        kv.clear();
        assert!(kv.keys().is_empty());
        assert_eq!(kv.get("null"), None);
    }

    #[test]
    fn options_nx_xx_keep_ttl_and_default_ttl() {
        let kv = SiteKv::new(config());
        let nx = WriteOptions {
            nx: true,
            ..Default::default()
        };
        assert!(
            kv.set("k".into(), SharedValue::Text("one".into()), nx)
                .unwrap()
        );
        assert!(
            !kv.set("k".into(), SharedValue::Text("two".into()), nx)
                .unwrap()
        );
        assert_eq!(kv.get("k"), Some(SharedValue::Text("one".into())));

        let xx = WriteOptions {
            xx: true,
            ..Default::default()
        };
        assert!(!kv.set("missing".into(), SharedValue::Null, xx).unwrap());
        assert!(
            kv.set("k".into(), SharedValue::Text("two".into()), xx)
                .unwrap()
        );
        assert_eq!(kv.get("k"), Some(SharedValue::Text("two".into())));

        let both = WriteOptions {
            nx: true,
            xx: true,
            ..Default::default()
        };
        assert_eq!(
            kv.set("k".into(), SharedValue::Null, both),
            Err(SharedKvError::InvalidArgument)
        );
        assert_eq!(
            kv.set(
                "k".into(),
                SharedValue::Null,
                WriteOptions {
                    ttl_ms: Some(0),
                    ..Default::default()
                }
            ),
            Err(SharedKvError::InvalidArgument)
        );
        assert_eq!(
            kv.set(
                "k".into(),
                SharedValue::Null,
                WriteOptions {
                    ttl_ms: Some(10),
                    keep_ttl: true,
                    ..Default::default()
                }
            ),
            Err(SharedKvError::InvalidArgument)
        );

        kv.set(
            "ttl-key".into(),
            SharedValue::Int(1),
            WriteOptions {
                ttl_ms: Some(10_000),
                ..Default::default()
            },
        )
        .unwrap();
        let before = kv.ttl("ttl-key");
        assert!(matches!(before, TtlStatus::Expiring(ms) if ms > 0 && ms <= 10_000));
        kv.set(
            "ttl-key".into(),
            SharedValue::Int(2),
            WriteOptions {
                keep_ttl: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(matches!(kv.ttl("ttl-key"), TtlStatus::Expiring(_)));
        kv.set("ttl-key".into(), SharedValue::Int(3), Default::default())
            .unwrap();
        assert_eq!(kv.ttl("ttl-key"), TtlStatus::Persistent);

        let default_kv = SiteKv::new(SharedKvConfig {
            default_ttl: Some(Duration::from_secs(10)),
            ..Default::default()
        });
        set_text(&default_kv, "a", "1");
        assert!(matches!(default_kv.ttl("a"), TtlStatus::Expiring(ms) if ms > 0 && ms <= 10_000));
        default_kv.persist("a");
        assert_eq!(default_kv.ttl("a"), TtlStatus::Persistent);
        default_kv
            .set(
                "a".into(),
                SharedValue::Text("2".into()),
                WriteOptions {
                    keep_ttl: true,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(default_kv.ttl("a"), TtlStatus::Persistent);
    }

    #[test]
    fn expiration_lifecycle() {
        let kv = SiteKv::new(config());
        assert_eq!(kv.ttl("missing"), TtlStatus::Missing);
        assert!(!kv.persist("missing"));
        assert!(!kv.expire("missing", 10).unwrap());
        kv.set(
            "k".into(),
            SharedValue::Text("value".into()),
            WriteOptions {
                ttl_ms: Some(120),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(kv.exists("k"));
        assert!(matches!(kv.ttl("k"), TtlStatus::Expiring(ms) if ms > 0 && ms <= 120));
        assert_eq!(kv.expire("k", 0), Err(SharedKvError::InvalidArgument));
        assert!(kv.expire("k", 80).unwrap());
        assert!(!kv.expire("missing", 80).unwrap());
        assert!(matches!(kv.ttl("k"), TtlStatus::Expiring(ms) if ms > 0 && ms <= 80));
        assert!(kv.persist("k"));
        assert!(!kv.persist("k"));
        assert_eq!(kv.ttl("k"), TtlStatus::Persistent);
        assert!(kv.expire("k", 40).unwrap());
        thread::sleep(Duration::from_millis(100));
        assert!(!kv.exists("k"));
        assert_eq!(kv.get("k"), None);
        assert_eq!(kv.ttl("k"), TtlStatus::Missing);
        assert!(!kv.delete("k"));
    }

    #[test]
    fn increment_is_atomic_and_validates_types() {
        let kv = Arc::new(SiteKv::new(config()));
        assert_eq!(kv.increment("counter", 3).unwrap(), 3);
        assert_eq!(kv.increment("counter", -1).unwrap(), 2);
        assert_eq!(kv.get("counter"), Some(SharedValue::Int(2)));

        set_text(&kv, "text", "x");
        assert_eq!(kv.increment("text", 1), Err(SharedKvError::WrongType));
        kv.set("max".into(), SharedValue::Int(i64::MAX), Default::default())
            .unwrap();
        assert_eq!(kv.increment("max", 1), Err(SharedKvError::Overflow));
        assert_eq!(kv.get("max"), Some(SharedValue::Int(i64::MAX)));

        let handles: Vec<_> = (0..8)
            .map(|_| {
                let kv = kv.clone();
                thread::spawn(move || {
                    for _ in 0..500 {
                        kv.increment("shared", 1).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(kv.get("shared"), Some(SharedValue::Int(4000)));
    }

    #[test]
    fn compare_and_swap_checks_expected_and_supports_ttl() {
        let kv = SiteKv::new(config());
        let absent = WriteOptions::default();
        assert!(
            !kv.compare_and_swap("k", Some(&SharedValue::Int(1)), SharedValue::Int(2), absent)
                .unwrap()
        );
        assert!(
            kv.compare_and_swap("k", None, SharedValue::Int(1), absent)
                .unwrap()
        );
        assert!(
            !kv.compare_and_swap("k", None, SharedValue::Int(2), absent)
                .unwrap()
        );
        assert!(
            !kv.compare_and_swap("k", Some(&SharedValue::Int(9)), SharedValue::Int(2), absent)
                .unwrap()
        );
        assert!(
            kv.compare_and_swap(
                "k",
                Some(&SharedValue::Int(1)),
                SharedValue::Int(2),
                WriteOptions {
                    ttl_ms: Some(10_000),
                    ..Default::default()
                }
            )
            .unwrap()
        );
        assert_eq!(kv.get("k"), Some(SharedValue::Int(2)));
        assert!(matches!(kv.ttl("k"), TtlStatus::Expiring(_)));

        let nx = WriteOptions {
            nx: true,
            ..Default::default()
        };
        assert!(
            !kv.compare_and_swap("k", Some(&SharedValue::Int(2)), SharedValue::Int(3), nx)
                .unwrap()
        );
        assert_eq!(kv.get("k"), Some(SharedValue::Int(2)));
    }

    #[test]
    fn size_limits_and_float_validation() {
        let kv = SiteKv::new(SharedKvConfig {
            max_key_bytes: Some(3),
            max_value_bytes: Some(4),
            max_bytes: Some(6),
            ..Default::default()
        });
        assert_eq!(
            kv.set("abcd".into(), SharedValue::Null, Default::default()),
            Err(SharedKvError::KeyTooLarge)
        );
        assert_eq!(
            kv.set(
                "k".into(),
                SharedValue::Text("hello".into()),
                Default::default()
            ),
            Err(SharedKvError::ValueTooLarge)
        );
        // key(1) + text(4) = 5 bytes is within all limits.
        assert!(
            kv.set(
                "k".into(),
                SharedValue::Text("1234".into()),
                Default::default()
            )
            .unwrap()
        );
        // key(3) is allowed, value(4) is allowed, but entry weight 7 > max_bytes(6).
        assert_eq!(
            kv.set(
                "kkk".into(),
                SharedValue::Text("1234".into()),
                Default::default()
            ),
            Err(SharedKvError::EntryTooLarge)
        );

        let unlimited = SiteKv::new(config());
        for bad in [
            SharedValue::Float(f64::NAN),
            SharedValue::Float(f64::INFINITY),
            SharedValue::List(vec![SharedScalar::Float(f64::NAN)]),
            SharedValue::Map(vec![("k".into(), SharedScalar::Float(f64::INFINITY))]),
        ] {
            assert_eq!(
                unlimited.set("k".into(), bad, Default::default()),
                Err(SharedKvError::InvalidArgument)
            );
        }
    }

    #[test]
    fn capacity_eviction_lru_and_weight_limit() {
        let lru = SiteKv::new(SharedKvConfig {
            max_entries: Some(2),
            eviction: SharedKvEvictionPolicy::Lru,
            ..Default::default()
        });
        set_text(&lru, "a", "1");
        set_text(&lru, "b", "2");
        assert_eq!(lru.get("a"), Some(SharedValue::Text("1".into())));
        set_text(&lru, "c", "3");
        assert_eq!(lru.keys(), vec!["a", "c"]);
        assert_eq!(lru.get("b"), None);

        let weighted = SiteKv::new(SharedKvConfig {
            max_bytes: Some(6),
            eviction: SharedKvEvictionPolicy::Lru,
            ..Default::default()
        });
        // key(1)+value(2)=3 bytes each: only two entries fit.
        set_text(&weighted, "a", "12");
        set_text(&weighted, "b", "34");
        set_text(&weighted, "c", "56");
        assert_eq!(weighted.keys(), vec!["b", "c"]);
        assert_eq!(weighted.get("a"), None);

        let both = SiteKv::new(SharedKvConfig {
            max_entries: Some(2),
            max_bytes: Some(1000),
            eviction: SharedKvEvictionPolicy::Lru,
            ..Default::default()
        });
        set_text(&both, "a", "1");
        set_text(&both, "b", "2");
        set_text(&both, "c", "3");
        assert_eq!(both.keys().len(), 2);
    }

    #[test]
    fn host_isolates_sites_reuses_namespaces_and_cleans_up() {
        let host = SharedKvHost::new();
        let kv_a = host.site("a", config());
        let kv_b = host.site("b", config());
        set_text(&kv_a, "shared", "a");
        set_text(&kv_b, "shared", "b");
        assert_eq!(kv_a.get("shared"), Some(SharedValue::Text("a".into())));
        assert_eq!(kv_b.get("shared"), Some(SharedValue::Text("b".into())));
        assert_eq!(host.site_count(), 2);

        let kv_a_again = host.site("a", config());
        assert!(Arc::ptr_eq(&kv_a, &kv_a_again));
        assert_eq!(
            kv_a_again.get("shared"),
            Some(SharedValue::Text("a".into()))
        );

        assert!(host.remove_site("a"));
        assert!(!host.remove_site("a"));
        assert_eq!(host.site_count(), 1);
        let fresh_a = host.site("a", config());
        assert_eq!(fresh_a.get("shared"), None);

        host.clear();
        assert_eq!(host.site_count(), 0);
    }
}
