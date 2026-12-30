use std::sync::Arc;

use serde_json::{Value, json};
use tessera_config::SitesGrantConfig;
use tessera_js::sites::{SitesCapability, SitesError};

use super::config::parse_draft;
use super::policy::validate_site_id;
use super::workspace::SitesWorkspace;

fn invalid_argument(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_argument", message)
}

fn forbidden(message: impl Into<String>) -> SitesError {
    SitesError::new("forbidden", message)
}

fn string_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, SitesError> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_argument(format!("缺少字符串参数 {key}")))
}

fn optional_string<'a>(params: &'a Value, key: &str) -> Result<Option<&'a str>, SitesError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(invalid_argument(format!("参数 {key} 必须是字符串"))),
    }
}

fn u64_param(params: &Value, key: &str) -> Result<u64, SitesError> {
    params
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| invalid_argument(format!("参数 {key} 必须是非负整数")))
}

fn required_param<'a>(params: &'a Value, key: &str) -> Result<&'a Value, SitesError> {
    params
        .get(key)
        .ok_or_else(|| invalid_argument(format!("缺少参数 {key}")))
}

fn target_id<'a>(params: &'a Value, key: &str) -> Result<&'a str, SitesError> {
    let id = string_param(params, key)?;
    validate_site_id(id)?;
    Ok(id)
}

/// A `sites` capability scoped to one grant from global `config.toml`.
///
/// Every call is checked against the grantee grant before reaching the confined
/// [`SitesWorkspace`]. The grantee site itself can never be targeted.
pub(crate) struct ScopedSitesCapability {
    workspace: Arc<SitesWorkspace>,
    grantee: String,
    grant: SitesGrantConfig,
}

impl ScopedSitesCapability {
    pub(crate) fn new(
        workspace: Arc<SitesWorkspace>,
        grantee: String,
        grant: SitesGrantConfig,
    ) -> Self {
        Self {
            workspace,
            grantee,
            grant,
        }
    }

    fn is_wildcard(&self) -> bool {
        matches!(self.grant.allowed_sites.as_slice(), [site] if site == "*")
    }

    fn is_allowed(&self, target: &str) -> bool {
        target != self.grantee
            && (self.is_wildcard() || self.grant.allowed_sites.iter().any(|site| site == target))
    }

    fn ensure_allowed(&self, target: &str) -> Result<(), SitesError> {
        if target == self.grantee {
            return Err(forbidden("不能管理授权站点自身"));
        }
        if self.is_allowed(target) {
            Ok(())
        } else {
            Err(forbidden("目标站点不在授权范围内"))
        }
    }

    fn ensure_create_allowed(&self) -> Result<(), SitesError> {
        if self.grant.allow_create {
            Ok(())
        } else {
            Err(forbidden("未授权新建站点"))
        }
    }

    fn ensure_delete_allowed(&self) -> Result<(), SitesError> {
        if self.grant.allow_delete {
            Ok(())
        } else {
            Err(forbidden("未授权删除站点"))
        }
    }

    fn authorized_upload<'a>(&self, params: &'a Value) -> Result<&'a str, SitesError> {
        let upload_id = string_param(params, "upload_id")?;
        let site_id = self.workspace.upload_site_id(upload_id)?;
        self.ensure_allowed(&site_id)?;
        Ok(upload_id)
    }

    fn list_sites(&self) -> Result<Value, SitesError> {
        let listed = self.workspace.list_sites()?;
        let mut sites = listed
            .get("sites")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        sites.retain(|site| {
            site.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| self.is_allowed(id))
        });
        sites.sort_by(|a, b| {
            a["id"]
                .as_str()
                .unwrap_or_default()
                .cmp(b["id"].as_str().unwrap_or_default())
        });
        Ok(json!({ "sites": sites }))
    }
}

impl SitesCapability for ScopedSitesCapability {
    fn call(&self, method: &str, params: &Value) -> Result<Value, SitesError> {
        match method {
            "sites.list" => self.list_sites(),
            "sites.get" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                self.workspace.sites_get(id)
            }
            "sites.create" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                self.ensure_create_allowed()?;
                let draft = parse_draft(required_param(params, "draft")?)?;
                self.workspace.sites_create(id, draft)
            }
            "sites.update_config" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                let draft = parse_draft(required_param(params, "draft")?)?;
                let expected_revision = string_param(params, "expected_revision")?;
                self.workspace
                    .sites_update_config(id, draft, expected_revision)
            }
            "sites.save_raw_config" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                let config_toml = string_param(params, "config_toml")?;
                let expected_revision = string_param(params, "expected_revision")?;
                self.workspace
                    .sites_save_raw_config(id, config_toml, expected_revision)
            }
            "sites.delete" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                self.ensure_delete_allowed()?;
                let confirm_id = string_param(params, "confirm_id")?;
                self.workspace.sites_delete(id, confirm_id)
            }
            "files.list" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                self.workspace.files_list(id)
            }
            "files.read" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                let path = string_param(params, "path")?;
                self.workspace.files_read(id, path)
            }
            "files.write" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                let path = string_param(params, "path")?;
                let content = string_param(params, "content")?;
                let expected_sha256 = optional_string(params, "expected_sha256")?;
                self.workspace
                    .files_write(id, path, content, expected_sha256)
            }
            "files.delete" => {
                let id = target_id(params, "id")?;
                self.ensure_allowed(id)?;
                let path = string_param(params, "path")?;
                let expected_sha256 = optional_string(params, "expected_sha256")?;
                self.workspace.files_delete(id, path, expected_sha256)
            }
            "uploads.begin" => {
                let site_id = target_id(params, "site_id")?;
                self.ensure_allowed(site_id)?;
                self.workspace.uploads_begin(site_id)
            }
            "uploads.add_file" => {
                let upload_id = self.authorized_upload(params)?;
                let path = string_param(params, "path")?;
                let size = u64_param(params, "size")?;
                self.workspace.uploads_add_file(upload_id, path, size)
            }
            "uploads.chunk" => {
                let upload_id = self.authorized_upload(params)?;
                let path = string_param(params, "path")?;
                let offset = u64_param(params, "offset")?;
                let data_base64 = string_param(params, "data_base64")?;
                self.workspace
                    .uploads_chunk(upload_id, path, offset, data_base64)
            }
            "uploads.finish_file" => {
                let upload_id = self.authorized_upload(params)?;
                let path = string_param(params, "path")?;
                self.workspace.uploads_finish_file(upload_id, path)
            }
            "uploads.delete_path" => {
                let upload_id = self.authorized_upload(params)?;
                let path = string_param(params, "path")?;
                self.workspace.uploads_delete_path(upload_id, path)
            }
            "uploads.commit" => {
                let upload_id = self.authorized_upload(params)?;
                self.workspace.uploads_commit(upload_id)
            }
            "uploads.abort" => {
                let upload_id = self.authorized_upload(params)?;
                self.workspace.uploads_abort(upload_id)
            }
            _ => Err(invalid_argument("unknown method")),
        }
    }
}
