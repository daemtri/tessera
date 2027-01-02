use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value};
use url::Url;

use crate::app::normalize_http_url;
use crate::duration::parse_duration_unbounded;
use crate::error::ConfigError;
use crate::parse_duration;
use crate::settings::toml_to_json;

const DEFAULT_RUNTIME_TIMEOUT: &str = "2s";
const DEFAULT_MAX_MEMORY_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_DNS_TTL: u32 = 600;
const DEFAULT_ALB_REGION: &str = "cn-hangzhou";
const MAX_CERT_DOMAINS: usize = 100;
const MAX_DOMAIN_LENGTH: usize = 253;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteEntryKind {
    Js,
    Wasm,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSite {
    pub dir: PathBuf,
    pub config: SiteConfig,
    pub entry: SiteEntryKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SiteConfig {
    pub id: String,
    pub base_url: String,
    pub default: bool,
    pub runtime_timeout: Duration,
    pub settings: Map<String, Value>,
    pub domains: Vec<DomainConfig>,
    pub certificates: BTreeMap<String, CertificateConfig>,
    pub databases: BTreeMap<String, DatabaseConfig>,
    pub wasm: Option<WasmConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainConfig {
    pub host: String,
    pub path: String,
    pub certificate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateChallenge {
    Dns01 { zone: String, dns: DnsConfig },
    Http01,
    TlsAlpn01,
}

impl CertificateChallenge {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Dns01 { .. } => "dns-01",
            Self::Http01 => "http-01",
            Self::TlsAlpn01 => "tls-alpn-01",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertificateConfig {
    pub challenge: CertificateChallenge,
    pub extra_domains: Vec<String>,
    pub deploy: DeployConfig,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DnsConfig {
    pub provider: String,
    pub access_key_id: String,
    pub access_key_secret: String,
    pub secret_id: String,
    pub secret_key: String,
    pub endpoint: Option<String>,
    pub ttl: u32,
}

impl std::fmt::Debug for DnsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DnsConfig")
            .field("provider", &self.provider)
            .field("access_key_id", &"<redacted>")
            .field("access_key_secret", &"<redacted>")
            .field("secret_id", &"<redacted>")
            .field("secret_key", &"<redacted>")
            .field("endpoint", &self.endpoint)
            .field("ttl", &self.ttl)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum DeployConfig {
    AliyunAlb {
        listener_id: String,
        region: String,
        default: bool,
        access_key_id: String,
        access_key_secret: String,
    },
    Local,
}

impl std::fmt::Debug for DeployConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AliyunAlb {
                listener_id,
                region,
                default,
                ..
            } => f
                .debug_struct("AliyunAlb")
                .field("listener_id", listener_id)
                .field("region", region)
                .field("default", default)
                .field("access_key_id", &"<redacted>")
                .field("access_key_secret", &"<redacted>")
                .finish(),
            Self::Local => f.write_str("Local"),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub driver: String,
    pub dsn: String,
    pub read_dsns: Vec<String>,
    pub default: bool,
    pub max_open_conns: u32,
    pub max_idle_conns: u32,
    pub conn_max_lifetime: Duration,
    pub conn_max_idle_time: Duration,
}

impl std::fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("driver", &self.driver)
            .field("dsn", &"<redacted>")
            .field("read_dsns", &"<redacted>")
            .field("default", &self.default)
            .field("max_open_conns", &self.max_open_conns)
            .field("max_idle_conns", &self.max_idle_conns)
            .field("conn_max_lifetime", &self.conn_max_lifetime)
            .field("conn_max_idle_time", &self.conn_max_idle_time)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmConfig {
    pub max_memory_bytes: u64,
    pub fuel: Option<u64>,
    pub env: BTreeMap<String, String>,
    pub mounts: Vec<WasmMount>,
    pub schedule_interval: Option<Duration>,
    pub workers: usize,
    pub shared_kv: Option<SharedKvConfig>,
}

impl Default for WasmConfig {
    fn default() -> Self {
        Self {
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            fuel: None,
            env: BTreeMap::new(),
            mounts: Vec::new(),
            schedule_interval: None,
            workers: 1,
            shared_kv: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SharedKvEvictionPolicy {
    #[default]
    TinyLfu,
    Lru,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SharedKvConfig {
    pub max_entries: Option<u64>,
    pub max_bytes: Option<u64>,
    pub eviction: SharedKvEvictionPolicy,
    pub default_ttl: Option<Duration>,
    pub max_key_bytes: Option<u64>,
    pub max_value_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmMount {
    pub guest: String,
    pub source: WasmMountSource,
    pub path: PathBuf,
    pub writable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmMountSource {
    Site,
    Data,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSiteConfig {
    base_url: Option<String>,
    default: Option<bool>,
    runtime_timeout: Option<String>,
    settings: Option<toml::Value>,
    #[serde(default)]
    domains: Vec<RawDomain>,
    certificates: Option<BTreeMap<String, RawCertificate>>,
    databases: Option<BTreeMap<String, RawDatabase>>,
    wasm: Option<RawWasm>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDomain {
    host: Option<String>,
    path: Option<String>,
    certificate: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCertificate {
    challenge: Option<String>,
    zone: Option<String>,
    extra_domains: Option<Vec<String>>,
    dns: Option<RawDns>,
    deploy: Option<RawDeploy>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDns {
    #[serde(rename = "type")]
    dns_type: Option<String>,
    access_key_id: Option<String>,
    access_key_secret: Option<String>,
    secret_id: Option<String>,
    secret_key: Option<String>,
    endpoint: Option<String>,
    ttl: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDeploy {
    driver: Option<String>,
    listener_id: Option<String>,
    region: Option<String>,
    default: Option<bool>,
    access_key_id: Option<String>,
    access_key_secret: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDatabase {
    driver: Option<String>,
    dsn: Option<String>,
    read_dsns: Option<Vec<String>>,
    default: Option<bool>,
    max_open_conns: Option<i64>,
    max_idle_conns: Option<i64>,
    conn_max_lifetime: Option<String>,
    conn_max_idle_time: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWasm {
    max_memory_bytes: Option<i64>,
    fuel: Option<i64>,
    schedule_interval: Option<String>,
    workers: Option<i64>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    fs: Option<RawWasmFs>,
    shared_kv: Option<RawSharedKv>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSharedKv {
    max_entries: Option<i64>,
    max_bytes: Option<i64>,
    eviction: Option<String>,
    default_ttl: Option<String>,
    max_key_bytes: Option<i64>,
    max_value_bytes: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWasmFs {
    #[serde(default)]
    mounts: Vec<RawWasmMount>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWasmMount {
    guest: Option<String>,
    path: Option<String>,
    #[serde(default)]
    writable: bool,
}

pub fn detect_site_entry(site_dir: &Path) -> Result<SiteEntryKind, ConfigError> {
    let has_js = site_dir.join("index.js").is_file();
    let has_wasm = site_dir.join("index.wasm").is_file();
    match (has_js, has_wasm) {
        (true, false) => Ok(SiteEntryKind::Js),
        (false, true) => Ok(SiteEntryKind::Wasm),
        (true, true) => Err(ConfigError::invalid(
            "entry",
            "index.js 与 index.wasm 不能同时存在，站点入口必须互斥",
        )),
        (false, false) => Err(ConfigError::invalid(
            "entry",
            "缺少站点入口文件：必须存在 index.js 或 index.wasm 之一",
        )),
    }
}

pub fn load_site_config(site_dir: &Path) -> Result<LoadedSite, ConfigError> {
    let dir_name = site_dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| ConfigError::invalid("site_dir", "站点目录名无效"))?;
    let entry = detect_site_entry(site_dir)?;
    let toml_path = site_dir.join("site.toml");
    let source =
        std::fs::read_to_string(&toml_path).map_err(|err| ConfigError::io(&toml_path, err))?;
    let config = parse_site_config(dir_name, &source, entry)?;
    Ok(LoadedSite {
        dir: site_dir.to_path_buf(),
        config,
        entry,
    })
}

pub fn parse_site_config(
    dir_name: &str,
    source: &str,
    entry: SiteEntryKind,
) -> Result<SiteConfig, ConfigError> {
    let raw_value: toml::Value = toml::from_str(source)?;
    if let Some(root) = raw_value.as_table() {
        if root.contains_key("site") {
            return Err(ConfigError::invalid(
                "site",
                "[site] 旧嵌套格式已移除；请使用扁平格式：顶层 base_url/[[domains]]/[settings]/[databases]/[wasm]（站点 ID 自动取目录名）",
            ));
        }
        if root.contains_key("database") {
            return Err(ConfigError::invalid(
                "database",
                "[database] 已移除；请使用 [databases.<name>] 配置数据库连接",
            ));
        }
        if root.contains_key("id") {
            return Err(ConfigError::invalid(
                "id",
                "id 字段已移除；站点 ID 直接使用站点目录名，请删除 site.toml 中的 id 配置",
            ));
        }
    }
    let raw: RawSiteConfig = toml::from_str(source)?;

    let id = dir_name.to_string();
    if !is_valid_site_id(&id) {
        return Err(ConfigError::invalid(
            "id",
            "站点目录名无效（需匹配 ^[a-z0-9][a-z0-9_-]{0,31}$）",
        ));
    }

    let base_url_raw = raw
        .base_url
        .ok_or_else(|| ConfigError::invalid("base_url", "缺少必填字段 base_url"))?;
    let base_url = normalize_http_url(base_url_raw.trim(), "base_url")?;
    let parsed_base = Url::parse(&base_url)
        .map_err(|_| ConfigError::invalid("base_url", "base_url 不是合法 URL"))?;
    let base_host = parsed_base
        .host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    let base_path = {
        let path = parsed_base.path().trim_end_matches('/');
        if path.is_empty() {
            "/".to_string()
        } else {
            path.to_string()
        }
    };

    let default = raw.default.unwrap_or(false);
    let runtime_timeout = match raw.runtime_timeout.as_deref() {
        Some(value) => parse_duration(value).map_err(|err| {
            ConfigError::invalid(
                "runtime_timeout",
                format!("无效（需为 10ms–10m 的时长）: {err}"),
            )
        })?,
        None => {
            parse_duration(DEFAULT_RUNTIME_TIMEOUT).expect("default runtime timeout must be valid")
        }
    };

    let settings = parse_settings(raw.settings)?;

    if raw.domains.is_empty() {
        return Err(ConfigError::invalid(
            "domains",
            "至少需要一个 [[domains]] 配置",
        ));
    }
    let mut domains = Vec::with_capacity(raw.domains.len());
    let mut seen_domains: BTreeSet<(String, String)> = BTreeSet::new();
    for (index, raw_domain) in raw.domains.iter().enumerate() {
        let host_field = format!("domains[{index}].host");
        let host_raw = raw_domain
            .host
            .as_deref()
            .ok_or_else(|| ConfigError::invalid(&host_field, "缺少必填字段 host"))?;
        let host = normalize_domain(host_raw, &host_field, true)?;
        let path = normalize_mount_path(
            raw_domain.path.as_deref(),
            &format!("domains[{index}].path"),
        )?;
        if !seen_domains.insert((host.clone(), path.clone())) {
            return Err(ConfigError::invalid(
                host_field,
                format!("域名 {host:?} 与路径 {path:?} 在 domains 中重复"),
            ));
        }
        let certificate = match raw_domain.certificate.as_deref() {
            None => None,
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    return Err(ConfigError::invalid(
                        format!("domains[{index}].certificate"),
                        "证书记录名不能为空",
                    ));
                }
                Some(trimmed.to_string())
            }
        };
        domains.push(DomainConfig {
            host,
            path,
            certificate,
        });
    }
    if !domains
        .iter()
        .any(|domain| domain_covers_host(&domain.host, &base_host) && domain.path == base_path)
    {
        return Err(ConfigError::invalid(
            "base_url",
            "base_url 的主机或路径不在 domains 中",
        ));
    }

    let raw_certificates = raw.certificates.unwrap_or_default();
    for (index, domain) in domains.iter().enumerate() {
        if let Some(cert_name) = &domain.certificate
            && !raw_certificates.contains_key(cert_name)
        {
            return Err(ConfigError::invalid(
                format!("domains[{index}].certificate"),
                format!("引用了未定义的证书分组 {cert_name:?}"),
            ));
        }
    }

    let certificates = parse_certificates(&raw_certificates, &domains)?;
    let databases = parse_databases(raw.databases)?;
    let wasm = match entry {
        SiteEntryKind::Js => {
            if raw.wasm.is_some() {
                return Err(ConfigError::invalid(
                    "wasm",
                    "[wasm]/[wasm.env]/[wasm.fs] 仅允许出现在 Wasm 站点",
                ));
            }
            None
        }
        SiteEntryKind::Wasm => Some(parse_wasm(raw.wasm.unwrap_or_default())?),
    };

    Ok(SiteConfig {
        id,
        base_url,
        default,
        runtime_timeout,
        settings,
        domains,
        certificates,
        databases,
        wasm,
    })
}

fn parse_settings(raw: Option<toml::Value>) -> Result<Map<String, Value>, ConfigError> {
    match raw {
        None => Ok(Map::new()),
        Some(toml::Value::Table(table)) => {
            match toml_to_json(&toml::Value::Table(table), "settings")? {
                Value::Object(map) => Ok(map),
                _ => Err(ConfigError::invalid("settings", "settings 必须是表")),
            }
        }
        Some(_) => Err(ConfigError::invalid("settings", "settings 必须是表")),
    }
}

fn parse_certificates(
    raw_certs: &BTreeMap<String, RawCertificate>,
    domains: &[DomainConfig],
) -> Result<BTreeMap<String, CertificateConfig>, ConfigError> {
    let mut bound: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for domain in domains {
        if let Some(name) = &domain.certificate {
            bound
                .entry(name.clone())
                .or_default()
                .push(domain.host.clone());
        }
    }

    let mut out = BTreeMap::new();
    let mut seen_cert_domains: BTreeMap<String, String> = BTreeMap::new();
    let mut defaults_by_listener: BTreeMap<String, u32> = BTreeMap::new();

    for (name, raw) in raw_certs {
        let cert_field = format!("certificates.{name}");
        if !is_valid_cert_name(name) {
            return Err(ConfigError::invalid(
                &cert_field,
                format!("证书名称 {name:?} 无效（需匹配 ^[a-z][a-z0-9_-]{{0,31}}$）"),
            ));
        }
        let bound_hosts = bound.get(name).cloned().unwrap_or_default();
        if bound_hosts.is_empty() {
            return Err(ConfigError::invalid(
                &cert_field,
                "每个证书至少需要绑定一个 [[domains]] 域名",
            ));
        }

        let challenge_method = match raw.challenge.as_deref() {
            None => "dns-01",
            Some(value) => match value.trim().to_ascii_lowercase().as_str() {
                "dns-01" => "dns-01",
                "http-01" => "http-01",
                "tls-alpn-01" => "tls-alpn-01",
                _ => {
                    return Err(ConfigError::invalid(
                        format!("{cert_field}.challenge"),
                        "challenge 无效（支持 dns-01、http-01、tls-alpn-01）",
                    ));
                }
            },
        };
        let is_dns01 = challenge_method == "dns-01";
        let challenge_label = match challenge_method {
            "http-01" => "HTTP-01",
            "tls-alpn-01" => "TLS-ALPN-01",
            _ => "DNS-01",
        };
        if !is_dns01 {
            if raw.zone.is_some() {
                return Err(ConfigError::invalid(
                    format!("{cert_field}.zone"),
                    format!("{challenge_label} 不需要 zone"),
                ));
            }
            if raw.dns.is_some() {
                return Err(ConfigError::invalid(
                    format!("{cert_field}.dns"),
                    format!("{challenge_label} 不需要 dns 配置"),
                ));
            }
        }

        let zone = if !is_dns01 {
            None
        } else {
            let zone_raw = raw.zone.as_deref().ok_or_else(|| {
                ConfigError::invalid(format!("{cert_field}.zone"), "缺少必填字段 zone")
            })?;
            Some(normalize_domain(
                zone_raw,
                &format!("{cert_field}.zone"),
                false,
            )?)
        };

        let mut extra_domains = Vec::new();
        if let Some(raw_extras) = &raw.extra_domains {
            if raw_extras.is_empty() {
                return Err(ConfigError::invalid(
                    format!("{cert_field}.extra_domains"),
                    "extra_domains 不能为空数组",
                ));
            }
            for (index, raw_extra) in raw_extras.iter().enumerate() {
                let field = format!("{cert_field}.extra_domains[{index}]");
                let extra = normalize_domain(raw_extra, &field, true)?;
                if let Some(zone) = &zone
                    && !domain_in_zone(&extra, zone)
                {
                    return Err(ConfigError::invalid(
                        field,
                        format!("域名 {extra:?} 不在 zone {zone:?} 内"),
                    ));
                }
                if !extra_domains.contains(&extra) {
                    extra_domains.push(extra);
                }
            }
        }

        // SAN = bound domains (in declaration order) + extra_domains, deduped.
        let mut sans: Vec<String> = Vec::new();
        for host in bound_hosts.iter().chain(extra_domains.iter()) {
            if let Some(zone) = &zone
                && !domain_in_zone(host, zone)
            {
                return Err(ConfigError::invalid(
                    &cert_field,
                    format!("域名 {host:?} 不在 zone {zone:?} 内"),
                ));
            }
            if !is_dns01 && host.starts_with("*.") {
                return Err(ConfigError::invalid(
                    &cert_field,
                    format!("{challenge_label} 不支持通配符域名 {host}"),
                ));
            }
            if let Some(prev) = seen_cert_domains.get(host) {
                if prev != name {
                    return Err(ConfigError::invalid(
                        &cert_field,
                        format!("域名 {host:?} 已属于证书 {prev:?}，同一域名不能属于多个证书"),
                    ));
                }
            } else {
                seen_cert_domains.insert(host.clone(), name.clone());
            }
            if !sans.contains(host) {
                sans.push(host.clone());
            }
        }
        if sans.is_empty() || sans.len() > MAX_CERT_DOMAINS {
            return Err(ConfigError::invalid(
                &cert_field,
                format!("证书 SAN 域名数量必须在 1–{MAX_CERT_DOMAINS} 之间"),
            ));
        }

        let challenge = if let Some(zone) = zone {
            let raw_dns = raw.dns.as_ref().ok_or_else(|| {
                ConfigError::invalid(format!("{cert_field}.dns"), "缺少 dns 配置")
            })?;
            let dns = parse_dns(&format!("{cert_field}.dns"), raw_dns)?;
            CertificateChallenge::Dns01 { zone, dns }
        } else if challenge_method == "http-01" {
            CertificateChallenge::Http01
        } else {
            CertificateChallenge::TlsAlpn01
        };

        let raw_deploy = raw.deploy.as_ref().ok_or_else(|| {
            ConfigError::invalid(format!("{cert_field}.deploy"), "缺少 deploy 配置")
        })?;
        let deploy = parse_deploy(
            &format!("{cert_field}.deploy"),
            raw_deploy,
            &mut defaults_by_listener,
        )?;

        out.insert(
            name.clone(),
            CertificateConfig {
                challenge,
                extra_domains,
                deploy,
            },
        );
    }
    Ok(out)
}

fn parse_dns(field: &str, raw: &RawDns) -> Result<DnsConfig, ConfigError> {
    let provider_raw = raw
        .dns_type
        .as_deref()
        .ok_or_else(|| ConfigError::invalid(format!("{field}.type"), "缺少必填字段 type"))?;
    let provider = provider_raw.trim().to_ascii_lowercase();
    match provider.as_str() {
        "aliyun" => {
            if raw.secret_id.is_some() || raw.secret_key.is_some() {
                return Err(ConfigError::invalid(
                    format!("{field}.type"),
                    "aliyun DNS provider 不支持 dnspod 字段 secret_id/secret_key",
                ));
            }
        }
        "dnspod" => {
            if raw.access_key_id.is_some() || raw.access_key_secret.is_some() {
                return Err(ConfigError::invalid(
                    format!("{field}.type"),
                    "dnspod DNS provider 不支持 aliyun 字段 access_key_id/access_key_secret",
                ));
            }
        }
        _ => {
            return Err(ConfigError::invalid(
                format!("{field}.type"),
                "provider 无效（支持 aliyun、dnspod）",
            ));
        }
    }

    let access_key_id = parse_optional_secret(
        raw.access_key_id.as_deref(),
        &format!("{field}.access_key_id"),
    )?;
    let access_key_secret = parse_optional_secret(
        raw.access_key_secret.as_deref(),
        &format!("{field}.access_key_secret"),
    )?;
    let secret_id = parse_optional_secret(raw.secret_id.as_deref(), &format!("{field}.secret_id"))?;
    let secret_key =
        parse_optional_secret(raw.secret_key.as_deref(), &format!("{field}.secret_key"))?;

    let endpoint = match raw.endpoint.as_deref() {
        None => None,
        Some(raw_endpoint) => {
            let trimmed = raw_endpoint.trim();
            if trimmed.is_empty() {
                return Err(ConfigError::invalid(
                    format!("{field}.endpoint"),
                    "endpoint 不能为空",
                ));
            }
            Some(normalize_http_url(trimmed, &format!("{field}.endpoint"))?)
        }
    };

    let ttl = match raw.ttl {
        None => DEFAULT_DNS_TTL,
        Some(ttl) if (60..=86_400).contains(&ttl) => ttl as u32,
        Some(ttl) => {
            return Err(ConfigError::invalid(
                format!("{field}.ttl"),
                format!("ttl {ttl} 必须在 60–86400 之间"),
            ));
        }
    };

    Ok(DnsConfig {
        provider,
        access_key_id,
        access_key_secret,
        secret_id,
        secret_key,
        endpoint,
        ttl,
    })
}

fn parse_deploy(
    field: &str,
    raw: &RawDeploy,
    defaults_by_listener: &mut BTreeMap<String, u32>,
) -> Result<DeployConfig, ConfigError> {
    let driver_raw = raw
        .driver
        .as_deref()
        .ok_or_else(|| ConfigError::invalid(format!("{field}.driver"), "缺少必填字段 driver"))?;
    let driver = driver_raw.trim().to_ascii_lowercase();
    match driver.as_str() {
        "local" => {
            if raw.listener_id.is_some()
                || raw.region.is_some()
                || raw.default.is_some()
                || raw.access_key_id.is_some()
                || raw.access_key_secret.is_some()
            {
                return Err(ConfigError::invalid(field, "local 部署仅允许配置 driver"));
            }
            Ok(DeployConfig::Local)
        }
        "aliyun-alb" => {
            let listener_id = raw
                .listener_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ConfigError::invalid(
                        format!("{field}.listener_id"),
                        "aliyun-alb 必须配置非空 listener_id",
                    )
                })?
                .to_string();
            let region = raw
                .region
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_ALB_REGION)
                .to_string();
            let default = raw.default.unwrap_or(false);
            if default {
                let count = defaults_by_listener.entry(listener_id.clone()).or_insert(0);
                *count += 1;
                if *count > 1 {
                    return Err(ConfigError::invalid(
                        format!("{field}.default"),
                        format!("ALB 监听 {listener_id:?} 在同一站点最多只能有一个 default = true"),
                    ));
                }
            }
            let access_key_id = parse_optional_secret(
                raw.access_key_id.as_deref(),
                &format!("{field}.access_key_id"),
            )?;
            let access_key_secret = parse_optional_secret(
                raw.access_key_secret.as_deref(),
                &format!("{field}.access_key_secret"),
            )?;
            Ok(DeployConfig::AliyunAlb {
                listener_id,
                region,
                default,
                access_key_id,
                access_key_secret,
            })
        }
        _ => Err(ConfigError::invalid(
            format!("{field}.driver"),
            "driver 无效（支持 aliyun-alb、local）",
        )),
    }
}

fn parse_databases(
    raw_databases: Option<BTreeMap<String, RawDatabase>>,
) -> Result<BTreeMap<String, DatabaseConfig>, ConfigError> {
    let Some(raw_databases) = raw_databases else {
        return Ok(BTreeMap::new());
    };
    if raw_databases.is_empty() {
        return Err(ConfigError::invalid("databases", "[databases] 不能为空"));
    }

    let mut entries: Vec<(String, DatabaseConfig, bool)> = Vec::with_capacity(raw_databases.len());
    let mut default_count = 0usize;
    for (name, raw) in &raw_databases {
        let field = format!("databases.{name}");
        if !is_valid_database_name(name) || is_reserved_database_name(name) {
            return Err(ConfigError::invalid(
                &field,
                format!("数据库连接名 {name:?} 无效或为保留名"),
            ));
        }
        let driver_raw = raw.driver.as_deref().ok_or_else(|| {
            ConfigError::invalid(format!("{field}.driver"), "缺少必填字段 driver")
        })?;
        let driver = driver_raw.trim().to_ascii_lowercase();
        if !matches!(driver.as_str(), "mysql" | "postgres" | "sqlite") {
            return Err(ConfigError::invalid(
                format!("{field}.driver"),
                "driver 无效（支持 mysql、postgres、sqlite）",
            ));
        }

        let dsn_raw = raw
            .dsn
            .as_deref()
            .ok_or_else(|| ConfigError::invalid(format!("{field}.dsn"), "缺少必填字段 dsn"))?;
        let dsn = validate_secret_text(dsn_raw, &format!("{field}.dsn"))?;
        if dsn.is_empty() {
            return Err(ConfigError::invalid(format!("{field}.dsn"), "dsn 不能为空"));
        }

        let mut read_dsns = Vec::new();
        if let Some(raw_read_dsns) = &raw.read_dsns {
            if raw_read_dsns.is_empty() {
                return Err(ConfigError::invalid(
                    format!("{field}.read_dsns"),
                    "read_dsns 不能为空数组",
                ));
            }
            let mut seen = HashSet::new();
            for (index, raw_dsn) in raw_read_dsns.iter().enumerate() {
                let dsn_field = format!("{field}.read_dsns[{index}]");
                let read_dsn = validate_secret_text(raw_dsn, &dsn_field)?;
                if read_dsn.is_empty() {
                    return Err(ConfigError::invalid(dsn_field, "DSN 不能为空"));
                }
                if !seen.insert(read_dsn.clone()) {
                    return Err(ConfigError::invalid(dsn_field, "read_dsns 包含重复 DSN"));
                }
                read_dsns.push(read_dsn);
            }
        }

        let max_open_raw = raw.max_open_conns.unwrap_or(10);
        if max_open_raw <= 0 {
            return Err(ConfigError::invalid(
                format!("{field}.max_open_conns"),
                "max_open_conns 必须为正整数",
            ));
        }
        let max_open_conns = u32::try_from(max_open_raw).map_err(|_| {
            ConfigError::invalid(format!("{field}.max_open_conns"), "max_open_conns 过大")
        })?;

        let max_idle_raw = raw.max_idle_conns.unwrap_or(5);
        if max_idle_raw < 0 {
            return Err(ConfigError::invalid(
                format!("{field}.max_idle_conns"),
                "max_idle_conns 不能为负数",
            ));
        }
        if max_idle_raw > max_open_raw {
            return Err(ConfigError::invalid(
                format!("{field}.max_idle_conns"),
                "max_idle_conns 不能大于 max_open_conns",
            ));
        }
        let max_idle_conns = u32::try_from(max_idle_raw).map_err(|_| {
            ConfigError::invalid(format!("{field}.max_idle_conns"), "max_idle_conns 过大")
        })?;

        let conn_max_lifetime = match raw.conn_max_lifetime.as_deref() {
            Some(value) => parse_db_duration(value, &format!("{field}.conn_max_lifetime"))?,
            None => Duration::from_secs(30 * 60),
        };
        let conn_max_idle_time = match raw.conn_max_idle_time.as_deref() {
            Some(value) => parse_db_duration(value, &format!("{field}.conn_max_idle_time"))?,
            None => Duration::from_secs(5 * 60),
        };

        let default = raw.default.unwrap_or(false);
        if default {
            default_count += 1;
        }
        entries.push((
            name.clone(),
            DatabaseConfig {
                driver,
                dsn,
                read_dsns,
                default,
                max_open_conns,
                max_idle_conns,
                conn_max_lifetime,
                conn_max_idle_time,
            },
            raw.default.is_some(),
        ));
    }

    if default_count > 1 {
        return Err(ConfigError::invalid(
            "databases",
            "[databases] 最多只能有一个 default = true",
        ));
    }
    if entries.len() == 1 && default_count == 0 && !entries[0].2 {
        entries[0].1.default = true;
    }

    Ok(entries
        .into_iter()
        .map(|(name, config, _)| (name, config))
        .collect())
}

fn parse_wasm(raw: RawWasm) -> Result<WasmConfig, ConfigError> {
    let max_memory_bytes = match raw.max_memory_bytes {
        None => DEFAULT_MAX_MEMORY_BYTES,
        Some(value) if value > 0 => u64::try_from(value)
            .map_err(|_| ConfigError::invalid("wasm.max_memory_bytes", "max_memory_bytes 过大"))?,
        Some(value) => {
            return Err(ConfigError::invalid(
                "wasm.max_memory_bytes",
                format!("max_memory_bytes {value} 必须为正整数"),
            ));
        }
    };
    let fuel = match raw.fuel {
        None => None,
        Some(value) if value > 0 => {
            Some(u64::try_from(value).map_err(|_| ConfigError::invalid("wasm.fuel", "fuel 过大"))?)
        }
        Some(value) => {
            return Err(ConfigError::invalid(
                "wasm.fuel",
                format!("fuel {value} 必须为正整数"),
            ));
        }
    };
    let schedule_interval = match raw.schedule_interval {
        None => None,
        Some(value) => {
            let duration = parse_duration_unbounded(&value)
                .map_err(|err| ConfigError::invalid("wasm.schedule_interval", err.to_string()))?;
            if duration < Duration::from_millis(100) || duration > Duration::from_secs(3600) {
                return Err(ConfigError::invalid(
                    "wasm.schedule_interval",
                    "时长必须在 100ms–1h 之间",
                ));
            }
            Some(duration)
        }
    };

    let workers = match raw.workers {
        None => 1,
        Some(value) if (1..=32).contains(&value) => value as usize,
        Some(_) => {
            return Err(ConfigError::invalid(
                "wasm.workers",
                "workers 取值必须为 1–32 的整数",
            ));
        }
    };

    let mut env = BTreeMap::new();
    for (key, value) in raw.env {
        let field = format!("wasm.env.{key}");
        if key.is_empty() {
            return Err(ConfigError::invalid("wasm.env", "环境变量名不能为空"));
        }
        if key.contains('=') || key.contains('\0') || key.chars().any(|c| c.is_control()) {
            return Err(ConfigError::invalid(field, "环境变量名包含非法字符"));
        }
        if value.contains('\0') {
            return Err(ConfigError::invalid(field, "环境变量值包含 NUL 字符"));
        }
        env.insert(key, value);
    }

    let raw_mounts = raw.fs.map(|fs| fs.mounts).unwrap_or_default();
    let mut mounts = Vec::with_capacity(raw_mounts.len());
    let mut seen_guests: HashSet<String> = HashSet::new();
    for (index, raw_mount) in raw_mounts.into_iter().enumerate() {
        let field = format!("wasm.fs.mounts[{index}]");
        let guest_raw = raw_mount
            .guest
            .as_deref()
            .ok_or_else(|| ConfigError::invalid(format!("{field}.guest"), "缺少必填字段 guest"))?;
        let guest = normalize_guest_path(guest_raw, &format!("{field}.guest"))?;
        if !seen_guests.insert(guest.clone()) {
            return Err(ConfigError::invalid(
                format!("{field}.guest"),
                format!("guest 路径 {guest:?} 重复"),
            ));
        }
        let path_raw = raw_mount
            .path
            .as_deref()
            .ok_or_else(|| ConfigError::invalid(format!("{field}.path"), "缺少必填字段 path"))?;
        let (source, relative) = parse_mount_path(path_raw, &format!("{field}.path"))?;
        if source == WasmMountSource::Site && raw_mount.writable {
            return Err(ConfigError::invalid(
                format!("{field}.writable"),
                "site: 挂载为只读，不能设置 writable = true",
            ));
        }
        mounts.push(WasmMount {
            guest,
            source,
            path: PathBuf::from(relative),
            writable: raw_mount.writable,
        });
    }

    let shared_kv = parse_shared_kv(raw.shared_kv)?;

    Ok(WasmConfig {
        max_memory_bytes,
        fuel,
        env,
        mounts,
        schedule_interval,
        workers,
        shared_kv,
    })
}

fn parse_shared_kv(raw: Option<RawSharedKv>) -> Result<Option<SharedKvConfig>, ConfigError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    const MAX_DEFAULT_TTL: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

    let positive = |value: i64, field: &str| -> Result<u64, ConfigError> {
        if value > 0 {
            Ok(value as u64)
        } else {
            Err(ConfigError::invalid(field, format!("{field} 必须为正整数")))
        }
    };

    let max_entries = raw
        .max_entries
        .map(|value| positive(value, "wasm.shared_kv.max_entries"))
        .transpose()?;
    let max_bytes = raw
        .max_bytes
        .map(|value| positive(value, "wasm.shared_kv.max_bytes"))
        .transpose()?;
    let max_key_bytes = raw
        .max_key_bytes
        .map(|value| positive(value, "wasm.shared_kv.max_key_bytes"))
        .transpose()?;
    let max_value_bytes = raw
        .max_value_bytes
        .map(|value| positive(value, "wasm.shared_kv.max_value_bytes"))
        .transpose()?;

    let eviction = match raw.eviction.as_deref() {
        None => SharedKvEvictionPolicy::default(),
        Some(value) => match value.trim().to_ascii_lowercase().as_str() {
            "lru" => SharedKvEvictionPolicy::Lru,
            "tiny-lfu" => SharedKvEvictionPolicy::TinyLfu,
            _ => {
                return Err(ConfigError::invalid(
                    "wasm.shared_kv.eviction",
                    "eviction 无效（支持 lru、tiny-lfu）",
                ));
            }
        },
    };

    let default_ttl = match raw.default_ttl.as_deref() {
        None => None,
        Some(value) => {
            let duration = parse_duration_unbounded(value).map_err(|err| {
                ConfigError::invalid("wasm.shared_kv.default_ttl", err.to_string())
            })?;
            if duration.is_zero() || duration > MAX_DEFAULT_TTL {
                return Err(ConfigError::invalid(
                    "wasm.shared_kv.default_ttl",
                    "default_ttl 必须大于 0 且不超过 10 年",
                ));
            }
            Some(duration)
        }
    };

    if let (Some(entries), Some(bytes)) = (max_entries, max_bytes)
        && bytes.div_ceil(entries) > u32::MAX as u64
    {
        return Err(ConfigError::invalid(
            "wasm.shared_kv.max_bytes",
            "max_bytes 相对 max_entries 过大，无法同时作为权重上限生效",
        ));
    }

    Ok(Some(SharedKvConfig {
        max_entries,
        max_bytes,
        eviction,
        default_ttl,
        max_key_bytes,
        max_value_bytes,
    }))
}

fn normalize_mount_path(raw: Option<&str>, field: &str) -> Result<String, ConfigError> {
    let Some(raw) = raw else {
        return Ok("/".to_string());
    };
    let trimmed = raw.trim();
    if !trimmed.starts_with('/') {
        return Err(ConfigError::invalid(field, "挂载路径必须以 / 开头"));
    }
    if trimmed.len() > 1 && trimmed.ends_with('/') {
        return Err(ConfigError::invalid(field, "挂载路径不能以 / 结尾"));
    }
    if trimmed == "/" {
        return Ok("/".to_string());
    }
    for segment in trimmed.split('/').skip(1) {
        if segment.is_empty() {
            return Err(ConfigError::invalid(field, "挂载路径不能包含空路径段"));
        }
        if segment == "." || segment == ".." {
            return Err(ConfigError::invalid(
                field,
                "挂载路径不能包含 . 或 .. 路径段",
            ));
        }
        if segment
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '*' | '\\'))
        {
            return Err(ConfigError::invalid(field, "挂载路径包含非法字符"));
        }
    }
    Ok(trimmed.to_string())
}

fn parse_mount_path(raw: &str, field: &str) -> Result<(WasmMountSource, String), ConfigError> {
    let (source, relative) = if let Some(rest) = raw.strip_prefix("site:") {
        (WasmMountSource::Site, rest)
    } else if let Some(rest) = raw.strip_prefix("data:") {
        (WasmMountSource::Data, rest)
    } else {
        return Err(ConfigError::invalid(field, "必须使用 site: 或 data: 前缀"));
    };
    if relative.is_empty() {
        return Err(ConfigError::invalid(field, "挂载相对路径不能为空"));
    }
    if relative.starts_with('/') || relative.contains('\\') || relative.contains(':') {
        return Err(ConfigError::invalid(
            field,
            "必须是相对路径且不能包含反斜杠或盘符",
        ));
    }
    if relative.chars().any(|c| c.is_control()) {
        return Err(ConfigError::invalid(field, "路径包含控制字符"));
    }
    for segment in relative.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ConfigError::invalid(field, "路径不能包含空路径段、. 或 .."));
        }
    }
    Ok((source, relative.to_string()))
}

fn normalize_guest_path(raw: &str, field: &str) -> Result<String, ConfigError> {
    if raw.is_empty() {
        return Err(ConfigError::invalid(field, "guest 路径不能为空"));
    }
    if !raw.starts_with('/') {
        return Err(ConfigError::invalid(field, "guest 路径必须以 / 开头"));
    }
    if raw.contains("..") || raw.contains('\\') || raw.contains('\0') {
        return Err(ConfigError::invalid(
            field,
            "guest 路径不能包含 ..、反斜杠或 NUL",
        ));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(ConfigError::invalid(field, "guest 路径包含控制字符"));
    }
    let segments: Vec<&str> = raw.split('/').skip(1).collect();
    if segments.is_empty() || segments.iter().any(|s| s.is_empty() || *s == ".") {
        return Err(ConfigError::invalid(
            field,
            "guest 路径无效（不能为根路径、含空段或 .）",
        ));
    }
    Ok(raw.to_string())
}

fn parse_optional_secret(raw: Option<&str>, field: &str) -> Result<String, ConfigError> {
    match raw {
        None => Ok(String::new()),
        Some(value) => validate_secret_text(value, field),
    }
}

fn validate_secret_text(raw: &str, field: &str) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(ConfigError::invalid(field, "值不能包含控制字符"));
    }
    Ok(trimmed.to_string())
}

fn parse_db_duration(raw: &str, field: &str) -> Result<Duration, ConfigError> {
    parse_duration_unbounded(raw).map_err(|err| ConfigError::invalid(field, err.to_string()))
}

fn normalize_domain(raw: &str, field: &str, allow_wildcard: bool) -> Result<String, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::invalid(field, "域名不能为空"));
    }
    let lowered = trimmed.to_ascii_lowercase();
    let lowered = lowered.trim_end_matches('.').to_string();
    if lowered.is_empty() {
        return Err(ConfigError::invalid(field, "域名无效"));
    }
    if lowered.len() > MAX_DOMAIN_LENGTH {
        return Err(ConfigError::invalid(
            field,
            format!("域名超过 {MAX_DOMAIN_LENGTH} 字符"),
        ));
    }
    if lowered.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '/' | '\\' | ':' | '?' | '#' | '@' | '[' | ']')
    }) {
        return Err(ConfigError::invalid(field, "域名包含非法字符"));
    }

    let (wildcard, base) = if let Some(rest) = lowered.strip_prefix("*.") {
        if !allow_wildcard {
            return Err(ConfigError::invalid(field, "域名不支持通配符"));
        }
        (true, rest.to_string())
    } else {
        if lowered.contains('*') {
            return Err(ConfigError::invalid(
                field,
                "域名无效：通配符只能位于最左标签",
            ));
        }
        (false, lowered)
    };
    if base.is_empty() || base.contains('*') {
        return Err(ConfigError::invalid(field, "域名无效"));
    }
    if base.parse::<std::net::IpAddr>().is_ok() {
        return Err(ConfigError::invalid(field, "域名不能是 IP 地址"));
    }
    let labels: Vec<&str> = base.split('.').collect();
    if labels.len() < 2 {
        return Err(ConfigError::invalid(field, "域名无效"));
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return Err(ConfigError::invalid(field, "域名无效"));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(ConfigError::invalid(field, "域名无效"));
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(ConfigError::invalid(field, "域名无效"));
        }
    }
    Ok(if wildcard { format!("*.{base}") } else { base })
}

fn domain_covers_host(domain: &str, host: &str) -> bool {
    if let Some(base) = domain.strip_prefix("*.") {
        return host
            .strip_suffix(base)
            .and_then(|prefix| prefix.strip_suffix('.'))
            .is_some_and(|label| !label.is_empty() && !label.contains('.'));
    }
    domain == host
}

fn domain_in_zone(domain: &str, zone: &str) -> bool {
    let base = domain.strip_prefix("*.").unwrap_or(domain);
    base == zone || base.ends_with(&format!(".{zone}"))
}

fn is_valid_site_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn is_valid_cert_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

fn is_valid_database_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 32 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

fn is_reserved_database_name(name: &str) -> bool {
    matches!(
        name,
        "table"
            | "raw"
            | "exec"
            | "transaction"
            | "read"
            | "write"
            | "connection"
            | "name"
            | "length"
            | "prototype"
            | "constructor"
            | "call"
            | "apply"
            | "bind"
            | "arguments"
            | "caller"
            | "toString"
            | "valueOf"
            | "hasOwnProperty"
            | "__proto__"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_debug_is_redacted() {
        let cfg = DatabaseConfig {
            driver: "postgres".into(),
            dsn: "postgres://user:SECRET_PASSWORD@db/app".into(),
            read_dsns: vec!["mysql://user:READSECRET_PASSWORD@db/app".into()],
            default: true,
            max_open_conns: 10,
            max_idle_conns: 5,
            conn_max_lifetime: Duration::from_secs(1800),
            conn_max_idle_time: Duration::from_secs(300),
        };
        let debug = format!("{cfg:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(!debug.contains("SECRET_PASSWORD"), "{debug}");
        assert!(!debug.contains("READSECRET_PASSWORD"), "{debug}");
    }
}
