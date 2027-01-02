use std::io::ErrorKind;
use std::path::Path;

use tessera_config::{
    SiteConfig, SiteEntryKind, detect_site_entry, load_site_config, parse_site_config,
};
use tessera_js::sites::SitesError;
use tessera_js::{JsError, check_js_syntax};
use tessera_template::{TemplateError, TemplateSet};
use tessera_wasm::{WasmError, check_wasm_component_with_schedule};

use super::policy::{
    MAX_PATH_BYTES, MAX_PATH_SEGMENTS, is_valid_segment, validate_site_file_path, validate_site_id,
};
use super::workspace::{open_root_dir, read_regular_file};
use super::{MAX_FILE_BYTES, MAX_SITE_FILES, MAX_SITE_TOTAL_BYTES};

fn invalid_path(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_path", message)
}

fn io_error(context: &str, err: std::io::Error) -> SitesError {
    SitesError::new("io_error", format!("{context}: {err}"))
}

fn validation_failed(message: impl Into<String>) -> SitesError {
    SitesError::new("validation_failed", truncate_chars(&message.into(), 200))
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    input.chars().take(max_chars).collect()
}

/// Collect whitelisted regular files in a snapshot, enforcing quota limits and
/// refusing symlinks. Returns the allowed file paths relative to `site_dir`.
pub(crate) fn collect_snapshot_files(site_dir: &Path) -> Result<Vec<String>, SitesError> {
    let mut files = Vec::new();
    let mut total_bytes: usize = 0;

    for name in ["index.js", "index.wasm"] {
        match std::fs::symlink_metadata(site_dir.join(name)) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(invalid_path("路径中不允许符号链接"));
                }
                if !meta.is_file() {
                    return Err(invalid_path("站点入口必须是普通文件"));
                }
                record_snapshot_file(name, meta.len(), &mut files, &mut total_bytes)?;
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("无法读取站点入口信息", err)),
        }
    }

    for root_name in ["lib", "templates", "public", "frontend"] {
        let root_path = site_dir.join(root_name);
        match std::fs::symlink_metadata(&root_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(invalid_path("路径中不允许符号链接"));
                }
                if !meta.is_dir() {
                    return Err(invalid_path("站点资源目录必须是普通目录"));
                }
                walk_snapshot_dir(&root_path, root_name, &mut files, &mut total_bytes)?;
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io_error("无法读取站点目录信息", err)),
        }
    }

    files.sort();
    Ok(files)
}

fn walk_snapshot_dir(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<String>,
    total_bytes: &mut usize,
) -> Result<(), SitesError> {
    let entries = std::fs::read_dir(dir).map_err(|err| io_error("无法读取站点目录", err))?;
    for entry in entries {
        let entry = entry.map_err(|err| io_error("无法读取站点目录项", err))?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|err| io_error("无法检查站点目录项", err))?;
        if file_type.is_symlink() {
            return Err(invalid_path("路径中不允许符号链接"));
        }
        let rel = format!("{prefix}/{name}");
        if file_type.is_dir() {
            let descend = matches!(prefix, "lib" | "public" | "frontend")
                || prefix.starts_with("lib/")
                || prefix.starts_with("public/")
                || prefix.starts_with("frontend/");
            let segments: Vec<&str> = rel.split('/').collect();
            if descend
                && segments.len() < MAX_PATH_SEGMENTS
                && segments.iter().all(|segment| is_valid_segment(segment))
                && rel.len() <= MAX_PATH_BYTES
            {
                walk_snapshot_dir(&path, &rel, files, total_bytes)?;
            }
            continue;
        }
        if !file_type.is_file() {
            return Err(invalid_path("不支持的站点文件类型"));
        }
        if validate_site_file_path(&rel).is_err() {
            continue;
        }
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|err| io_error("无法读取站点文件信息", err))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(invalid_path("站点文件必须是普通文件"));
        }
        record_snapshot_file(&rel, meta.len(), files, total_bytes)?;
    }
    Ok(())
}

fn record_snapshot_file(
    path: &str,
    size: u64,
    files: &mut Vec<String>,
    total_bytes: &mut usize,
) -> Result<(), SitesError> {
    if size > MAX_FILE_BYTES as u64 {
        return Err(SitesError::new("limit_exceeded", "站点文件超过大小限制"));
    }
    if files.len() + 1 > MAX_SITE_FILES {
        return Err(SitesError::new("limit_exceeded", "站点文件数量超过限制"));
    }
    let size_usize = usize::try_from(size).unwrap_or(usize::MAX);
    let new_total = total_bytes.saturating_add(size_usize);
    if new_total > MAX_SITE_TOTAL_BYTES {
        return Err(SitesError::new("limit_exceeded", "站点文件总大小超过限制"));
    }
    *total_bytes = new_total;
    files.push(path.to_string());
    Ok(())
}

/// Validate a complete private snapshot before it is committed to a real site.
pub(crate) fn validate_snapshot(
    snapshot_dir: &Path,
    site_id: &str,
    sites_root: &Path,
) -> Result<(), SitesError> {
    validate_site_id(site_id)?;

    let config_path = snapshot_dir.join("site.toml");
    match std::fs::symlink_metadata(&config_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(invalid_path("路径中不允许符号链接"));
            }
            if !meta.is_file() {
                return Err(SitesError::new(
                    "invalid_config",
                    "site.toml 必须是普通文件",
                ));
            }
            if meta.len() > MAX_FILE_BYTES as u64 {
                return Err(SitesError::new("limit_exceeded", "site.toml 超过大小限制"));
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(SitesError::new("invalid_config", "缺少 site.toml"));
        }
        Err(err) => return Err(io_error("无法读取 site.toml 信息", err)),
    }

    collect_snapshot_files(snapshot_dir)?;

    let entry = detect_site_entry(snapshot_dir).map_err(|err| {
        validation_failed(format!(
            "站点入口校验失败：{}",
            truncate_chars(&err.sanitized(), 160)
        ))
    })?;

    let loaded = load_site_config(snapshot_dir)
        .map_err(|err| SitesError::new("invalid_config", truncate_chars(&err.sanitized(), 200)))?;

    TemplateSet::load(snapshot_dir)
        .map_err(|err| validation_failed(template_error_summary(&err)))?;

    match entry {
        SiteEntryKind::Js => {
            check_js_syntax(snapshot_dir)
                .map_err(|err| validation_failed(js_error_summary(&err)))?;
        }
        SiteEntryKind::Wasm => {
            let schedule_interval = loaded
                .config
                .wasm
                .as_ref()
                .and_then(|wasm| wasm.schedule_interval);
            let wasm_path = snapshot_dir.join("index.wasm");
            check_wasm_component_with_schedule(&wasm_path, schedule_interval)
                .map_err(|err| validation_failed(wasm_error_summary(&err)))?;
        }
    }

    check_cross_site_conflicts(&loaded.config, site_id, sites_root)?;
    Ok(())
}

fn template_error_summary(error: &TemplateError) -> &'static str {
    match error {
        TemplateError::InvalidName(_) => "模板名称校验失败",
        TemplateError::NotFound(_) => "模板校验失败",
        TemplateError::Parse(_) => "模板语法校验失败",
        TemplateError::Render(_) => "模板校验失败",
        TemplateError::Io(_) => "模板目录读取失败",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_accepts_frontend_sources_and_styles() {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        let site = sites.join("demo");
        std::fs::create_dir_all(site.join("frontend")).unwrap();
        std::fs::write(
            site.join("site.toml"),
            "base_url=\"https://demo.example.com\"\n[[domains]]\nhost=\"demo.example.com\"\n",
        )
        .unwrap();
        std::fs::write(
            site.join("index.js"),
            "app.get(\"/\", function (ctx) { return ctx.page({}); });",
        )
        .unwrap();
        std::fs::write(
            site.join("frontend/index.js"),
            "import { html } from \"tessera\";\nexport default function App() { return html.h1(\"ok\"); }\n",
        )
        .unwrap();
        std::fs::write(site.join("frontend/index.css"), "h1 { color: red; }\n").unwrap();

        let files = collect_snapshot_files(&site).unwrap();
        assert!(files.contains(&"frontend/index.js".to_string()));
        assert!(files.contains(&"frontend/index.css".to_string()));
        validate_snapshot(&site, "demo", &sites).unwrap();
    }
}

fn js_error_summary(error: &JsError) -> &'static str {
    match error {
        JsError::Io(_) => "JS 文件读取失败",
        JsError::Syntax(_) => "JS 语法校验失败",
        JsError::Load(_) => "JS 加载校验失败",
        JsError::Runtime(_) => "JS 校验失败",
    }
}

fn wasm_error_summary(error: &WasmError) -> &'static str {
    match error {
        WasmError::Io(_) => "Wasm 文件读取失败",
        WasmError::Compile(_) => "Wasm 组件编译失败",
        WasmError::MissingExport(_) => "Wasm 组件缺少必需导出",
        WasmError::Load(_) => "Wasm 组件加载失败",
        WasmError::Runtime(_) => "Wasm 组件校验失败",
    }
}

fn check_cross_site_conflicts(
    candidate: &SiteConfig,
    site_id: &str,
    sites_root: &Path,
) -> Result<(), SitesError> {
    let root = open_root_dir(sites_root)?;
    let entries = root
        .entries()
        .map_err(|err| io_error("无法读取站点目录", err))?;
    let candidate_targets = certificate_target_domains(candidate);
    for entry in entries {
        let entry = entry.map_err(|err| io_error("无法读取站点目录项", err))?;
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with('.') || name == site_id || validate_site_id(name).is_err() {
            continue;
        }
        let file_type = entry
            .file_type()
            .map_err(|err| io_error("无法检查站点目录项", err))?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Ok(other_dir) = root.open_dir(name) else {
            continue;
        };
        let Some(other) = load_config_for_conflicts(name, &other_dir) else {
            continue;
        };
        if candidate.default && other.default {
            return Err(validation_failed("已有其他站点设置了 default = true"));
        }
        for domain in &candidate.domains {
            if other.domains.iter().any(|existing| {
                domain_conflict(&domain.host, &existing.host) && domain.path == existing.path
            }) {
                return Err(validation_failed("站点域名与其他站点冲突"));
            }
        }
        let other_targets = certificate_target_domains(&other);
        if certificate_domains_conflict(&candidate_targets, &other_targets) {
            return Err(validation_failed("站点证书域名与其他站点冲突"));
        }
    }
    Ok(())
}

/// Derive each certificate target's SAN domains exactly like `tessera-ssl`'s
/// `collect_targets`: bound `domain.host` values for the certificate in
/// declaration order, followed by `extra_domains`, deduplicated.
fn certificate_target_domains(config: &SiteConfig) -> Vec<Vec<String>> {
    config
        .certificates
        .iter()
        .map(|(cert_name, cert)| {
            let mut domains: Vec<String> = Vec::new();
            for domain in &config.domains {
                if domain.certificate.as_deref() == Some(cert_name.as_str())
                    && !domains.contains(&domain.host)
                {
                    domains.push(domain.host.clone());
                }
            }
            for extra in &cert.extra_domains {
                if !domains.contains(extra) {
                    domains.push(extra.clone());
                }
            }
            domains
        })
        .collect()
}

fn certificate_domains_conflict(
    candidate_targets: &[Vec<String>],
    other_targets: &[Vec<String>],
) -> bool {
    candidate_targets.iter().any(|candidate| {
        other_targets
            .iter()
            .any(|other| candidate.iter().any(|domain| other.contains(domain)))
    })
}

/// Parse an existing site's config for cross-site conflict checks without
/// requiring a valid/detectable entry file. The entry kind only affects
/// entry-specific validation, not domain/default conflict semantics.
fn load_config_for_conflicts(id: &str, site: &cap_std::fs::Dir) -> Option<SiteConfig> {
    let bytes = read_regular_file(site, &["site.toml"], Some(MAX_FILE_BYTES)).ok()??;
    let source = String::from_utf8(bytes).ok()?;
    parse_site_config(id, &source, SiteEntryKind::Js)
        .or_else(|_| parse_site_config(id, &source, SiteEntryKind::Wasm))
        .ok()
}

fn domain_conflict(a: &str, b: &str) -> bool {
    match (a.strip_prefix("*."), b.strip_prefix("*.")) {
        (Some(a_base), Some(b_base)) => a_base == b_base,
        (None, None) => a == b,
        _ => false,
    }
}
