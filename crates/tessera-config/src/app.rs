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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub listen: SocketAddr,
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
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServerConfig {
    listen: Option<String>,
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

pub fn default_app_config(base_dir: &Path) -> AppConfig {
    AppConfig {
        server: ServerConfig {
            listen: DEFAULT_LISTEN
                .parse()
                .expect("valid default listen address"),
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
    }
}

pub fn parse_app_config(source: &str, base_dir: &Path) -> Result<AppConfig, ConfigError> {
    let raw: RawAppConfig = toml::from_str(source)
        .map_err(|err| ConfigError::invalid("config.toml", format!("TOML 解析失败: {err}")))?;

    let listen_raw = match raw.server.listen.as_deref() {
        Some(value) => value.trim(),
        None => DEFAULT_LISTEN,
    };
    let listen: SocketAddr = listen_raw.parse().map_err(|err| {
        ConfigError::invalid(
            "server.listen",
            format!("{listen_raw:?} 不是合法监听地址: {err}"),
        )
    })?;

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

    Ok(AppConfig {
        server: ServerConfig {
            listen,
            base_url,
            data_dir,
            trust_proxy,
        },
        sites: SitesConfig { root: sites_root },
        acme: AcmeConfig { email, directory },
    })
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
        .map_err(|err| ConfigError::invalid(field, format!("{raw:?} 不是合法 URL: {err}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(ConfigError::invalid(
            field,
            format!("URL {raw:?} 必须使用 http:// 或 https://"),
        ));
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err(ConfigError::invalid(
            field,
            format!("URL {raw:?} 缺少主机名"),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ConfigError::invalid(
            field,
            format!("URL {raw:?} 不能包含用户信息"),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ConfigError::invalid(
            field,
            format!("URL {raw:?} 不能包含查询参数或锚点"),
        ));
    }
    if let Some(host) = url.host_str() {
        let trimmed = host.trim_end_matches('.').to_ascii_lowercase();
        if trimmed.is_empty() {
            return Err(ConfigError::invalid(
                field,
                format!("URL {raw:?} 缺少主机名"),
            ));
        }
        if trimmed != host {
            url.set_host(Some(&trimmed))
                .map_err(|_| ConfigError::invalid(field, format!("URL {raw:?} 主机名无效")))?;
        }
    }
    let normalized = url.as_str().trim_end_matches('/').to_string();
    if normalized.is_empty() {
        return Err(ConfigError::invalid(field, format!("URL {raw:?} 无效")));
    }
    Ok(normalized)
}
