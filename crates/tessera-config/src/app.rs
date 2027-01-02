use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use url::Url;

use crate::error::ConfigError;

pub const DEFAULT_LISTEN: &str = "0.0.0.0:8080";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub sites: SitesConfig,
    pub acme: AcmeConfig,
    pub capabilities: CapabilitiesConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CapabilitiesConfig {
    pub sites: BTreeMap<String, SitesGrantConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitesGrantConfig {
    pub allowed_sites: Vec<String>,
    pub allow_create: bool,
    pub allow_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    pub https_listen: Option<SocketAddr>,
    pub base_url: Option<String>,
    pub data_dir: PathBuf,
    pub trust_proxy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitesConfig {
    pub root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcmeConfig {
    pub email: Option<String>,
    pub directory: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAppConfig {
    #[serde(default)]
    server: RawServerConfig,
    #[serde(default)]
    sites: RawSitesConfig,
    #[serde(default)]
    acme: RawAcmeConfig,
    #[serde(default)]
    capabilities: RawCapabilitiesConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServerConfig {
    listen: Option<String>,
    https_listen: Option<String>,
    base_url: Option<String>,
    data_dir: Option<String>,
    trust_proxy: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSitesConfig {
    root: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAcmeConfig {
    email: Option<String>,
    directory: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCapabilitiesConfig {
    #[serde(default)]
    sites: BTreeMap<String, RawSitesGrant>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSitesGrant {
    allowed_sites: Option<Vec<String>>,
    allow_create: Option<bool>,
    allow_delete: Option<bool>,
}

pub fn default_app_config(base_dir: &Path) -> AppConfig {
    AppConfig {
        server: ServerConfig {
            listen: DEFAULT_LISTEN
                .parse()
                .expect("valid default listen address"),
            https_listen: None,
            base_url: None,
            data_dir: base_dir.join("data"),
            trust_proxy: false,
        },
        sites: SitesConfig {
            root: base_dir.join("sites"),
        },
        acme: AcmeConfig {
            email: None,
            directory: None,
        },
        capabilities: CapabilitiesConfig::default(),
    }
}

pub fn parse_app_config(source: &str, base_dir: &Path) -> Result<AppConfig, ConfigError> {
    let raw: RawAppConfig = toml::from_str(source)?;

    let listen_raw = match raw.server.listen.as_deref() {
        Some(value) => value.trim(),
        None => DEFAULT_LISTEN,
    };
    let listen: SocketAddr = listen_raw
        .parse()
        .map_err(|err| ConfigError::invalid("server.listen", format!("不是合法监听地址: {err}")))?;

    let https_listen_raw = raw
        .server
        .https_listen
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let https_listen: Option<SocketAddr> = match https_listen_raw {
        Some(value) => Some(value.parse().map_err(|err| {
            ConfigError::invalid("server.https_listen", format!("不是合法监听地址: {err}"))
        })?),
        None => None,
    };
    if https_listen == Some(listen) {
        return Err(ConfigError::invalid(
            "server.https_listen",
            "不能与 server.listen 相同",
        ));
    }

    let base_url = match raw.server.base_url.as_deref() {
        Some(value) if !value.trim().is_empty() => {
            Some(normalize_http_url(value.trim(), "server.base_url")?)
        }
        _ => None,
    };

    let data_dir_raw = raw
        .server
        .data_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("data");
    let data_dir = resolve_base_path(base_dir, data_dir_raw);

    let trust_proxy = raw.server.trust_proxy.unwrap_or(false);

    let sites_root_raw = raw
        .sites
        .root
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("sites");
    let sites_root = resolve_base_path(base_dir, sites_root_raw);

    let email = raw
        .acme
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let directory = match raw.acme.directory.as_deref() {
        Some(value) if !value.trim().is_empty() => {
            Some(normalize_http_url(value.trim(), "acme.directory")?)
        }
        _ => None,
    };

    let capabilities = parse_capabilities(raw.capabilities)?;

    Ok(AppConfig {
        server: ServerConfig {
            listen,
            https_listen,
            base_url,
            data_dir,
            trust_proxy,
        },
        sites: SitesConfig { root: sites_root },
        acme: AcmeConfig { email, directory },
        capabilities,
    })
}

fn parse_capabilities(raw: RawCapabilitiesConfig) -> Result<CapabilitiesConfig, ConfigError> {
    let mut sites = BTreeMap::new();
    for (grantee, raw_grant) in raw.sites {
        let grant_field = format!("capabilities.sites.{grantee}");
        if !is_valid_site_id(&grantee) {
            return Err(ConfigError::invalid(
                grant_field,
                "能力授权站点 ID 无效（需匹配 ^[a-z0-9][a-z0-9_-]{0,31}$）",
            ));
        }

        let allowed_sites_field = format!("{grant_field}.allowed_sites");
        let raw_allowed = raw_grant.allowed_sites.ok_or_else(|| {
            ConfigError::invalid(&allowed_sites_field, "缺少必填字段 allowed_sites")
        })?;
        if raw_allowed.is_empty() {
            return Err(ConfigError::invalid(
                &allowed_sites_field,
                "allowed_sites 不能为空",
            ));
        }
        if raw_allowed.iter().any(|site| site == "*") {
            if raw_allowed.len() != 1 {
                return Err(ConfigError::invalid(
                    &allowed_sites_field,
                    "allowed_sites 包含 \"*\" 时不能再包含其他站点",
                ));
            }
        } else {
            let mut seen = BTreeSet::new();
            for site in &raw_allowed {
                if !is_valid_site_id(site) {
                    return Err(ConfigError::invalid(
                        &allowed_sites_field,
                        format!("站点 ID {site:?} 无效（需匹配 ^[a-z0-9][a-z0-9_-]{{0,31}}$）"),
                    ));
                }
                if site == &grantee {
                    return Err(ConfigError::invalid(
                        &allowed_sites_field,
                        format!("授权站点 {grantee:?} 不能管理自身"),
                    ));
                }
                if !seen.insert(site.as_str()) {
                    return Err(ConfigError::invalid(
                        &allowed_sites_field,
                        format!("allowed_sites 包含重复站点 {site:?}"),
                    ));
                }
            }
        }

        sites.insert(
            grantee,
            SitesGrantConfig {
                allowed_sites: raw_allowed,
                allow_create: raw_grant.allow_create.unwrap_or(false),
                allow_delete: raw_grant.allow_delete.unwrap_or(false),
            },
        );
    }
    Ok(CapabilitiesConfig { sites })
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

pub fn load_app_config(path: &Path) -> Result<AppConfig, ConfigError> {
    let source = std::fs::read_to_string(path).map_err(|err| ConfigError::io(path, err))?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new(""));
    parse_app_config(&source, base_dir)
}

fn resolve_base_path(base_dir: &Path, raw: &str) -> PathBuf {
    let candidate = PathBuf::from(raw);
    if candidate.is_absolute() {
        candidate
    } else {
        base_dir.join(candidate)
    }
}

/// Validate and normalize an http(s) URL for config fields: lowercase host,
/// strip trailing dots/slashes, reject query/fragment/userinfo.
pub(crate) fn normalize_http_url(raw: &str, field: &str) -> Result<String, ConfigError> {
    if raw.is_empty() {
        return Err(ConfigError::invalid(field, "URL 不能为空"));
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(ConfigError::invalid(field, "URL 不能包含空白或控制字符"));
    }
    let mut url = Url::parse(raw)
        .map_err(|err| ConfigError::invalid(field, format!("不是合法 URL: {err}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ConfigError::invalid(
            field,
            "URL 必须使用 http:// 或 https://",
        ));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ConfigError::invalid(field, "URL 缺少主机名"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ConfigError::invalid(field, "URL 不能包含用户信息"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ConfigError::invalid(field, "URL 不能包含查询参数或锚点"));
    }
    if let Some(host) = url.host_str() {
        let trimmed = host.trim_end_matches('.').to_ascii_lowercase();
        if trimmed.is_empty() {
            return Err(ConfigError::invalid(field, "URL 缺少主机名"));
        }
        if trimmed != host {
            url.set_host(Some(&trimmed))
                .map_err(|_| ConfigError::invalid(field, "URL 主机名无效"))?;
        }
    }
    let normalized = url.as_str().trim_end_matches('/').to_string();
    if normalized.is_empty() {
        return Err(ConfigError::invalid(field, "URL 无效"));
    }
    Ok(normalized)
}
