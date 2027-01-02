use tessera_js::sites::SitesError;

pub(crate) const MAX_PATH_SEGMENTS: usize = 8;
pub(crate) const MAX_PATH_BYTES: usize = 256;
const MAX_SITE_ID_BYTES: usize = 32;
const MAX_SEGMENT_BYTES: usize = 128;

fn invalid_path(message: impl Into<String>) -> SitesError {
    SitesError::new("invalid_path", message)
}

pub(crate) fn validate_site_id(id: &str) -> Result<(), SitesError> {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SITE_ID_BYTES {
        return Err(SitesError::new("invalid_argument", "站点 ID 长度无效"));
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(SitesError::new("invalid_argument", "站点 ID 首字符无效"));
    }
    if !bytes.iter().all(|byte| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-' || *byte == b'_'
    }) {
        return Err(SitesError::new("invalid_argument", "站点 ID 含非法字符"));
    }
    Ok(())
}

pub(crate) fn is_valid_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SEGMENT_BYTES {
        return false;
    }
    if segment == "." || segment == ".." {
        return false;
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    if !bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return false;
    }
    !is_reserved_windows_name(segment)
}

fn is_reserved_windows_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4
            && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && matches!(upper.as_bytes()[3], b'1'..=b'9'))
}

pub(crate) fn validate_site_file_path(path: &str) -> Result<String, SitesError> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err(invalid_path("路径长度无效"));
    }
    if path.chars().any(|ch| ch.is_control()) || path.contains('\\') {
        return Err(invalid_path("路径包含非法字符"));
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(invalid_path("路径不能以斜杠开头或结尾"));
    }
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() > MAX_PATH_SEGMENTS {
        return Err(invalid_path("路径层级超过限制"));
    }
    if segments
        .iter()
        .any(|segment| segment.is_empty() || !is_valid_segment(segment))
    {
        return Err(invalid_path("路径段无效"));
    }
    match segments[0] {
        "index.js" | "index.wasm" => {
            if segments.len() != 1 {
                return Err(invalid_path("入口文件只能位于站点根目录"));
            }
        }
        "lib" => {
            if segments.len() < 2 {
                return Err(invalid_path("lib 路径必须包含文件名"));
            }
            let last = segments[segments.len() - 1];
            if !last.ends_with(".js") || last.len() <= ".js".len() {
                return Err(invalid_path("lib 路径只允许 .js 文件"));
            }
        }
        "templates" => {
            if segments.len() != 2 {
                return Err(invalid_path("templates 路径只允许单层 .html 文件"));
            }
            let last = segments[1];
            if !last.ends_with(".html") || last.len() <= ".html".len() {
                return Err(invalid_path("templates 路径只允许 .html 文件"));
            }
        }
        "public" => {
            if segments.len() < 2 {
                return Err(invalid_path("public 路径必须包含文件名"));
            }
        }
        "frontend" => {
            if segments.len() < 2 {
                return Err(invalid_path("frontend 路径必须包含文件名"));
            }
            let last = segments[segments.len() - 1];
            let is_css = last == "index.css" && segments.len() == 2;
            if (!last.ends_with(".js") || last.len() <= ".js".len()) && !is_css {
                return Err(invalid_path("frontend 路径只允许 .js 文件或 index.css"));
            }
        }
        _ => return Err(invalid_path("路径不在允许的站点文件白名单内")),
    }
    Ok(path.to_string())
}

pub(crate) fn is_editable_file(path: &str) -> bool {
    let Some(file_name) = path.rsplit('/').next() else {
        return false;
    };
    let Some((_, extension)) = file_name.rsplit_once('.') else {
        return false;
    };
    let extension = extension.to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "js" | "css"
            | "html"
            | "htm"
            | "txt"
            | "json"
            | "svg"
            | "xml"
            | "md"
            | "yaml"
            | "yml"
            | "toml"
    ) {
        return false;
    }
    match path.split('/').next().unwrap_or("") {
        "index.js" => path == "index.js",
        "lib" => extension == "js",
        "templates" => extension == "html" || extension == "htm",
        "public" => path.split('/').count() >= 2,
        "frontend" => extension == "js" || path == "frontend/index.css",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_policy_accepts_only_whitelisted_site_files() {
        for ok in [
            "index.js",
            "index.wasm",
            "lib/a.js",
            "lib/nested/b.js",
            "templates/home.html",
            "public/app.css",
            "public/a/b/c.bin",
            "frontend/index.js",
            "frontend/index.css",
            "frontend/lib/util.js",
        ] {
            assert!(validate_site_file_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "site.toml",
            "config.toml",
            "../index.js",
            "/index.js",
            "lib\\a.js",
            "lib/a.txt",
            "templates/a/b.html",
            "templates/x.txt",
            "public/.env",
            "public/CON",
            "public/a.",
            "public/a ",
            "lib//a.js",
            "lib/./a.js",
            "public/a\0b",
            "index.js/x",
            "other.txt",
            "public/1/2/3/4/5/6/7/8/9",
            "frontend/style.css",
            "frontend/.env",
            "frontend/a.txt",
        ] {
            assert!(validate_site_file_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn site_id_policy_matches_contract() {
        for ok in ["a", "a1", "0", "site-1_x"] {
            assert!(validate_site_id(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "A",
            "-a",
            "_a",
            "a.b",
            "a/b",
            "a b",
            "站点",
            "abcdefghijklmnopqrstuvwxyz1234567",
        ] {
            assert!(validate_site_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn editable_files_are_limited_by_extension_and_root() {
        for ok in [
            "index.js",
            "lib/a.js",
            "lib/nested/b.js",
            "templates/home.html",
            "public/app.css",
            "public/a/b.txt",
            "frontend/index.js",
            "frontend/index.css",
            "frontend/components/card.js",
        ] {
            assert!(is_editable_file(ok), "{ok}");
        }
        for bad in [
            "index.wasm",
            "lib/a.css",
            "public/logo.bin",
            "public/noext",
            "frontend/other.css",
            "frontend/noext",
        ] {
            assert!(!is_editable_file(bad), "{bad}");
        }
    }
}
