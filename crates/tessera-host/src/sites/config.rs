use cap_std::fs::Dir;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tessera_js::sites::SitesError;

use super::MAX_FILE_BYTES;
use super::policy::validate_site_id;
use super::workspace::{read_regular_file, sha256_hex};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SiteDraft {
    pub(crate) base_url: String,
    pub(crate) default: bool,
    #[serde(default)]
    pub(crate) runtime_timeout: Option<String>,
    pub(crate) domains: Vec<DomainDraft>,
    #[serde(default)]
    pub(crate) settings: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainDraft {
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) certificate: Option<String>,
}

pub(crate) fn parse_draft(value: &Value) -> Result<SiteDraft, SitesError> {
    serde_json::from_value::<SiteDraft>(value.clone())
        .map_err(|_| SitesError::new("invalid_argument", "站点草稿参数无效"))
}

pub(crate) fn revision_of_toml(config_toml: &str) -> String {
    sha256_hex(config_toml.as_bytes())
}

pub(crate) fn revision_of_config(site: &Dir) -> Result<String, SitesError> {
    let bytes = read_regular_file(site, &["site.toml"], Some(MAX_FILE_BYTES))?
        .ok_or_else(|| SitesError::new("invalid_config", "缺少 site.toml"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| SitesError::new("invalid_config", "site.toml 不是有效 UTF-8"))?;
    Ok(revision_of_toml(&text))
}

pub(crate) fn draft_to_toml(
    site_id: &str,
    draft: &SiteDraft,
    existing: Option<&str>,
) -> Result<String, SitesError> {
    validate_site_id(site_id)?;
    let mut root = match existing {
        Some(source) => match toml::from_str::<toml::Value>(source) {
            Ok(toml::Value::Table(table)) => table,
            Ok(_) => {
                return Err(SitesError::new(
                    "invalid_config",
                    "现有 site.toml 顶层必须是表",
                ));
            }
            Err(_) => {
                return Err(SitesError::new("invalid_config", "现有 site.toml 解析失败"));
            }
        },
        None => toml::Table::new(),
    };

    root.insert(
        "base_url".to_string(),
        toml::Value::String(draft.base_url.clone()),
    );
    root.insert("default".to_string(), toml::Value::Boolean(draft.default));
    match draft.runtime_timeout.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => {
            root.insert(
                "runtime_timeout".to_string(),
                toml::Value::String(value.to_string()),
            );
        }
        _ => {
            root.remove("runtime_timeout");
        }
    }

    let domains = draft
        .domains
        .iter()
        .map(|domain| {
            let mut table = toml::Table::new();
            table.insert("host".to_string(), toml::Value::String(domain.host.clone()));
            if let Some(certificate) = &domain.certificate {
                table.insert(
                    "certificate".to_string(),
                    toml::Value::String(certificate.clone()),
                );
            }
            toml::Value::Table(table)
        })
        .collect::<Vec<_>>();
    root.insert("domains".to_string(), toml::Value::Array(domains));

    if draft.settings.is_empty() {
        root.remove("settings");
    } else {
        let settings = toml::Value::try_from(Value::Object(draft.settings.clone()))
            .map_err(|_| SitesError::new("invalid_argument", "settings 包含不支持的值"))?;
        match settings {
            toml::Value::Table(table) if !table.is_empty() => {
                root.insert("settings".to_string(), toml::Value::Table(table));
            }
            _ => {
                return Err(SitesError::new("invalid_argument", "settings 必须是表"));
            }
        }
    }

    toml::to_string(&toml::Value::Table(root))
        .map_err(|_| SitesError::new("invalid_argument", "无法生成 site.toml"))
}
