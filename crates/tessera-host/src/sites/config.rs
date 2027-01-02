use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tessera_js::sites::SitesError;

use super::policy::validate_site_id;
use super::workspace::sha256_hex;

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
    #[serde(default)]
    pub(crate) certificates: Option<BTreeMap<String, CertificateDraft>>,
    #[serde(default)]
    pub(crate) databases: Option<BTreeMap<String, DatabaseDraft>>,
    #[serde(default)]
    pub(crate) wasm: Option<WasmDraft>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainDraft {
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) certificate: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CertificateDraft {
    #[serde(default)]
    pub(crate) challenge: Option<String>,
    #[serde(default)]
    pub(crate) zone: Option<String>,
    #[serde(default)]
    pub(crate) extra_domains: Vec<String>,
    #[serde(default)]
    pub(crate) dns: Option<DnsDraft>,
    #[serde(default)]
    pub(crate) deploy: Option<DeployDraft>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DnsDraft {
    #[serde(rename = "type", default)]
    pub(crate) dns_type: Option<String>,
    #[serde(default)]
    pub(crate) access_key_id: Option<String>,
    #[serde(default)]
    pub(crate) access_key_secret: Option<String>,
    #[serde(default)]
    pub(crate) secret_id: Option<String>,
    #[serde(default)]
    pub(crate) secret_key: Option<String>,
    #[serde(default)]
    pub(crate) endpoint: Option<String>,
    #[serde(default)]
    pub(crate) ttl: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeployDraft {
    #[serde(default)]
    pub(crate) driver: Option<String>,
    #[serde(default)]
    pub(crate) listener_id: Option<String>,
    #[serde(default)]
    pub(crate) region: Option<String>,
    #[serde(default)]
    pub(crate) default: Option<bool>,
    #[serde(default)]
    pub(crate) access_key_id: Option<String>,
    #[serde(default)]
    pub(crate) access_key_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DatabaseDraft {
    #[serde(default)]
    pub(crate) driver: Option<String>,
    #[serde(default)]
    pub(crate) dsn: Option<String>,
    #[serde(default)]
    pub(crate) read_dsns: Vec<String>,
    #[serde(default)]
    pub(crate) default: Option<bool>,
    #[serde(default)]
    pub(crate) max_open_conns: Option<u32>,
    #[serde(default)]
    pub(crate) max_idle_conns: Option<u32>,
    #[serde(default)]
    pub(crate) conn_max_lifetime: Option<String>,
    #[serde(default)]
    pub(crate) conn_max_idle_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WasmDraft {
    #[serde(default)]
    pub(crate) max_memory_bytes: Option<u64>,
    #[serde(default)]
    pub(crate) fuel: Option<u64>,
    #[serde(default)]
    pub(crate) schedule_interval: Option<String>,
    #[serde(default)]
    pub(crate) workers: Option<u32>,
    #[serde(default)]
    pub(crate) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) fs: Option<WasmFsDraft>,
    #[serde(default)]
    pub(crate) shared_kv: Option<SharedKvDraft>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WasmFsDraft {
    #[serde(default)]
    pub(crate) mounts: Vec<WasmMountDraft>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WasmMountDraft {
    #[serde(default)]
    pub(crate) guest: Option<String>,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) writable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SharedKvDraft {
    #[serde(default)]
    pub(crate) max_entries: Option<u64>,
    #[serde(default)]
    pub(crate) max_bytes: Option<u64>,
    #[serde(default)]
    pub(crate) eviction: Option<String>,
    #[serde(default)]
    pub(crate) default_ttl: Option<String>,
    #[serde(default)]
    pub(crate) max_key_bytes: Option<u64>,
    #[serde(default)]
    pub(crate) max_value_bytes: Option<u64>,
}

pub(crate) fn parse_draft(value: &Value) -> Result<SiteDraft, SitesError> {
    serde_json::from_value::<SiteDraft>(value.clone())
        .map_err(|_| SitesError::new("invalid_argument", "站点草稿参数无效"))
}

pub(crate) fn revision_of_toml(config_toml: &str) -> String {
    sha256_hex(config_toml.as_bytes())
}

fn trimmed_opt(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn insert_opt_string(table: &mut toml::Table, key: &str, value: &Option<String>) {
    if let Some(text) = trimmed_opt(value) {
        table.insert(key.to_string(), toml::Value::String(text.to_string()));
    }
}

fn certificate_to_toml(draft: &CertificateDraft) -> toml::Table {
    let mut table = toml::Table::new();
    let challenge = trimmed_opt(&draft.challenge)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "dns-01".to_string());
    if let Some(text) = trimmed_opt(&draft.challenge) {
        table.insert(
            "challenge".to_string(),
            toml::Value::String(text.to_string()),
        );
    }
    let is_dns01 = challenge == "dns-01";
    if is_dns01 {
        insert_opt_string(&mut table, "zone", &draft.zone);
    }
    let extra_domains: Vec<String> = draft
        .extra_domains
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect();
    if !extra_domains.is_empty() {
        table.insert(
            "extra_domains".to_string(),
            toml::Value::Array(extra_domains.into_iter().map(toml::Value::String).collect()),
        );
    }
    if is_dns01 && let Some(dns) = &draft.dns {
        let provider = trimmed_opt(&dns.dns_type)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mut dns_table = toml::Table::new();
        if let Some(text) = trimmed_opt(&dns.dns_type) {
            dns_table.insert("type".to_string(), toml::Value::String(text.to_string()));
        }
        match provider.as_str() {
            "aliyun" => {
                insert_opt_string(&mut dns_table, "access_key_id", &dns.access_key_id);
                insert_opt_string(&mut dns_table, "access_key_secret", &dns.access_key_secret);
            }
            "dnspod" => {
                insert_opt_string(&mut dns_table, "secret_id", &dns.secret_id);
                insert_opt_string(&mut dns_table, "secret_key", &dns.secret_key);
            }
            _ => {
                insert_opt_string(&mut dns_table, "access_key_id", &dns.access_key_id);
                insert_opt_string(&mut dns_table, "access_key_secret", &dns.access_key_secret);
                insert_opt_string(&mut dns_table, "secret_id", &dns.secret_id);
                insert_opt_string(&mut dns_table, "secret_key", &dns.secret_key);
            }
        }
        insert_opt_string(&mut dns_table, "endpoint", &dns.endpoint);
        if let Some(ttl) = dns.ttl {
            dns_table.insert("ttl".to_string(), toml::Value::Integer(i64::from(ttl)));
        }
        if !dns_table.is_empty() {
            table.insert("dns".to_string(), toml::Value::Table(dns_table));
        }
    }
    if let Some(deploy) = &draft.deploy {
        let driver = trimmed_opt(&deploy.driver)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let mut deploy_table = toml::Table::new();
        if let Some(text) = trimmed_opt(&deploy.driver) {
            deploy_table.insert("driver".to_string(), toml::Value::String(text.to_string()));
        }
        if driver == "aliyun-alb" {
            insert_opt_string(&mut deploy_table, "listener_id", &deploy.listener_id);
            insert_opt_string(&mut deploy_table, "region", &deploy.region);
            if let Some(is_default) = deploy.default {
                deploy_table.insert("default".to_string(), toml::Value::Boolean(is_default));
            }
            insert_opt_string(&mut deploy_table, "access_key_id", &deploy.access_key_id);
            insert_opt_string(
                &mut deploy_table,
                "access_key_secret",
                &deploy.access_key_secret,
            );
        }
        if !deploy_table.is_empty() {
            table.insert("deploy".to_string(), toml::Value::Table(deploy_table));
        }
    }
    table
}

fn database_to_toml(draft: &DatabaseDraft) -> toml::Table {
    let mut table = toml::Table::new();
    insert_opt_string(&mut table, "driver", &draft.driver);
    insert_opt_string(&mut table, "dsn", &draft.dsn);
    let read_dsns: Vec<String> = draft
        .read_dsns
        .iter()
        .map(|item| item.trim())
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect();
    if !read_dsns.is_empty() {
        table.insert(
            "read_dsns".to_string(),
            toml::Value::Array(read_dsns.into_iter().map(toml::Value::String).collect()),
        );
    }
    if let Some(is_default) = draft.default {
        table.insert("default".to_string(), toml::Value::Boolean(is_default));
    }
    if let Some(value) = draft.max_open_conns {
        table.insert(
            "max_open_conns".to_string(),
            toml::Value::Integer(i64::from(value)),
        );
    }
    if let Some(value) = draft.max_idle_conns {
        table.insert(
            "max_idle_conns".to_string(),
            toml::Value::Integer(i64::from(value)),
        );
    }
    insert_opt_string(&mut table, "conn_max_lifetime", &draft.conn_max_lifetime);
    insert_opt_string(&mut table, "conn_max_idle_time", &draft.conn_max_idle_time);
    table
}

fn wasm_to_toml(draft: &WasmDraft) -> toml::Table {
    let mut table = toml::Table::new();
    if let Some(value) = draft.max_memory_bytes {
        table.insert(
            "max_memory_bytes".to_string(),
            toml::Value::Integer(value.min(i64::MAX as u64) as i64),
        );
    }
    if let Some(value) = draft.fuel {
        table.insert(
            "fuel".to_string(),
            toml::Value::Integer(value.min(i64::MAX as u64) as i64),
        );
    }
    insert_opt_string(&mut table, "schedule_interval", &draft.schedule_interval);
    if let Some(value) = draft.workers {
        table.insert(
            "workers".to_string(),
            toml::Value::Integer(i64::from(value)),
        );
    }
    let env: BTreeMap<String, String> = draft
        .env
        .iter()
        .filter(|(key, _)| !key.trim().is_empty())
        .map(|(key, value)| (key.trim().to_string(), value.clone()))
        .collect();
    if !env.is_empty() {
        let mut env_table = toml::Table::new();
        for (key, value) in env {
            env_table.insert(key, toml::Value::String(value));
        }
        table.insert("env".to_string(), toml::Value::Table(env_table));
    }
    if let Some(fs) = &draft.fs {
        let mut mounts = Vec::new();
        for mount in &fs.mounts {
            let guest = trimmed_opt(&mount.guest);
            let path = trimmed_opt(&mount.path);
            if guest.is_none() && path.is_none() {
                continue;
            }
            let mut mount_table = toml::Table::new();
            if let Some(guest) = guest {
                mount_table.insert("guest".to_string(), toml::Value::String(guest.to_string()));
            }
            if let Some(path) = path {
                mount_table.insert("path".to_string(), toml::Value::String(path.to_string()));
            }
            if mount.writable {
                mount_table.insert("writable".to_string(), toml::Value::Boolean(true));
            }
            mounts.push(toml::Value::Table(mount_table));
        }
        if !mounts.is_empty() {
            let mut fs_table = toml::Table::new();
            fs_table.insert("mounts".to_string(), toml::Value::Array(mounts));
            table.insert("fs".to_string(), toml::Value::Table(fs_table));
        }
    }
    if let Some(kv) = &draft.shared_kv {
        let mut kv_table = toml::Table::new();
        if let Some(value) = kv.max_entries {
            kv_table.insert(
                "max_entries".to_string(),
                toml::Value::Integer(value.min(i64::MAX as u64) as i64),
            );
        }
        if let Some(value) = kv.max_bytes {
            kv_table.insert(
                "max_bytes".to_string(),
                toml::Value::Integer(value.min(i64::MAX as u64) as i64),
            );
        }
        insert_opt_string(&mut kv_table, "eviction", &kv.eviction);
        insert_opt_string(&mut kv_table, "default_ttl", &kv.default_ttl);
        if let Some(value) = kv.max_key_bytes {
            kv_table.insert(
                "max_key_bytes".to_string(),
                toml::Value::Integer(value.min(i64::MAX as u64) as i64),
            );
        }
        if let Some(value) = kv.max_value_bytes {
            kv_table.insert(
                "max_value_bytes".to_string(),
                toml::Value::Integer(value.min(i64::MAX as u64) as i64),
            );
        }
        table.insert("shared_kv".to_string(), toml::Value::Table(kv_table));
    }
    table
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
            if let Some(path) = &domain.path
                && path != "/"
            {
                table.insert("path".to_string(), toml::Value::String(path.clone()));
            }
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

    if let Some(certificates) = &draft.certificates {
        if certificates.is_empty() {
            root.remove("certificates");
        } else {
            let mut table = toml::Table::new();
            for (name, certificate) in certificates {
                table.insert(
                    name.clone(),
                    toml::Value::Table(certificate_to_toml(certificate)),
                );
            }
            root.insert("certificates".to_string(), toml::Value::Table(table));
        }
    }

    if let Some(databases) = &draft.databases {
        if databases.is_empty() {
            root.remove("databases");
        } else {
            let mut table = toml::Table::new();
            for (name, database) in databases {
                table.insert(name.clone(), toml::Value::Table(database_to_toml(database)));
            }
            root.insert("databases".to_string(), toml::Value::Table(table));
        }
    }

    if let Some(wasm) = &draft.wasm {
        let table = wasm_to_toml(wasm);
        if table.is_empty() {
            root.remove("wasm");
        } else {
            root.insert("wasm".to_string(), toml::Value::Table(table));
        }
    }

    toml::to_string(&toml::Value::Table(root))
        .map_err(|_| SitesError::new("invalid_argument", "无法生成 site.toml"))
}
