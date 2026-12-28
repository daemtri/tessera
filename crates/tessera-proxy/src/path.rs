//! Request path decoding, safety checks, and rewrite rules.

use std::collections::BTreeMap;

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};

use crate::config::{QueryRules, RewriteConfig};

const PATH_ENCODE_SET: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'<')
    .add(b'>')
    .add(b'`')
    .add(b'#')
    .add(b'?')
    .add(b'{')
    .add(b'}')
    .add(b'%')
    .add(b'\\')
    .add(b'^')
    .add(b'|')
    .add(b'[')
    .add(b']');

pub(crate) fn encode_path(path: &str) -> String {
    utf8_percent_encode(path, PATH_ENCODE_SET).to_string()
}

fn has_valid_percent_encoding(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    true
}

pub(crate) fn decode_and_validate_path(raw_path: &str) -> Option<String> {
    if !has_valid_percent_encoding(raw_path) {
        return None;
    }
    let decoded = percent_decode_str(raw_path).decode_utf8().ok()?;
    let path = if decoded.is_empty() {
        "/".to_string()
    } else {
        decoded.into_owned()
    };
    if path.contains('\\') || path.contains('\0') {
        return None;
    }
    if path.split('/').any(|segment| segment == "..") {
        return None;
    }
    Some(path)
}

fn strip_prefix(path: &str, prefix: &str) -> String {
    if prefix.is_empty() || prefix == "/" {
        return path.to_string();
    }
    if prefix.ends_with('/') {
        if let Some(rest) = path.strip_prefix(prefix) {
            return if rest.is_empty() {
                "/".to_string()
            } else {
                format!("/{rest}")
            };
        }
        return path.to_string();
    }
    if path == prefix {
        return "/".to_string();
    }
    if let Some(rest) = path.strip_prefix(prefix)
        && let Some(rest) = rest.strip_prefix('/')
    {
        return format!("/{rest}");
    }
    path.to_string()
}

pub(crate) fn join_path(base: &str, path: &str) -> String {
    if base.is_empty() || base == "/" {
        return if path.is_empty() {
            "/".to_string()
        } else {
            path.to_string()
        };
    }
    if path.is_empty() || path == "/" {
        return base.to_string();
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

pub(crate) fn rewrite_path(
    path: &str,
    rewrite: &RewriteConfig,
    upstream_base_path: &str,
) -> String {
    let mut path = if path.is_empty() {
        "/".to_string()
    } else {
        path.to_string()
    };
    if !rewrite.strip_prefix.is_empty() {
        path = strip_prefix(&path, &rewrite.strip_prefix);
    }
    if let Some(regex) = &rewrite.path_regex {
        path = regex
            .replace_all(&path, rewrite.replacement.as_str())
            .into_owned();
    }
    if !rewrite.add_prefix.is_empty() {
        path = join_path(&rewrite.add_prefix, &path);
    }
    path = join_path(upstream_base_path, &path);
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    path
}

pub(crate) fn rewrite_query(raw_query: Option<&str>, rules: &QueryRules) -> String {
    let mut query: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (key, value) in url::form_urlencoded::parse(raw_query.unwrap_or("").as_bytes()) {
        query
            .entry(key.into_owned())
            .or_default()
            .push(value.into_owned());
    }
    for key in &rules.remove {
        query.remove(key);
    }
    for (key, values) in &rules.set {
        let entry = query.entry(key.clone()).or_default();
        entry.clear();
        entry.extend(values.iter().cloned());
    }
    for (key, values) in &rules.add {
        query
            .entry(key.clone())
            .or_default()
            .extend(values.iter().cloned());
    }
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, values) in &query {
        for value in values {
            serializer.append_pair(key, value);
        }
    }
    serializer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{QueryRules, RewriteConfig};
    use regex::Regex;

    #[test]
    fn decode_rejects_unsafe_and_invalid_paths() {
        for bad in [
            "/api/%2e%2e/admin",
            "/api/..%5cadmin",
            "/api/%2e%2e%2fadmin",
            "/api/%00",
            "/api/%ZZ",
            "/api/%FF",
        ] {
            assert_eq!(decode_and_validate_path(bad), None, "path {bad}");
        }
        assert_eq!(
            decode_and_validate_path("/api/hello%20world").as_deref(),
            Some("/api/hello world")
        );
        assert_eq!(decode_and_validate_path("").as_deref(), Some("/"));
    }

    #[test]
    fn rewrite_path_order_and_prefix_boundaries() {
        let mut rewrite = RewriteConfig {
            strip_prefix: "/api".to_string(),
            ..RewriteConfig::default()
        };
        assert_eq!(rewrite_path("/api/v1/items", &rewrite, ""), "/v1/items");
        assert_eq!(rewrite_path("/api", &rewrite, ""), "/");
        assert_eq!(rewrite_path("/api2", &rewrite, ""), "/api2");

        rewrite.path_regex = Some(Regex::new("^/v1/(.*)$").unwrap());
        rewrite.replacement = "/$1".to_string();
        rewrite.add_prefix = "/pre".to_string();
        assert_eq!(
            rewrite_path("/api/v1/items", &rewrite, "/base"),
            "/base/pre/items"
        );
        assert_eq!(
            rewrite_path("/api/v1/items", &rewrite, "/"),
            "/pre/items"
        );

        let trailing = RewriteConfig {
            strip_prefix: "/api/".to_string(),
            ..RewriteConfig::default()
        };
        assert_eq!(rewrite_path("/api/v1", &trailing, ""), "/v1");
        assert_eq!(rewrite_path("/api/", &trailing, ""), "/");
        assert_eq!(rewrite_path("/api", &trailing, ""), "/api");
    }

    #[test]
    fn rewrite_query_remove_set_add_and_keep_untouched() {
        let rules = QueryRules {
            remove: vec!["debug".to_string()],
            set: vec![("keep".to_string(), vec!["new".to_string()])],
            add: vec![
                ("multi".to_string(), vec!["b".to_string()]),
                ("extra".to_string(), vec!["e".to_string()]),
            ],
        };
        assert_eq!(
            rewrite_query(
                Some("debug=1&keep=old&multi=a&other=z"),
                &rules
            ),
            "extra=e&keep=new&multi=a&multi=b&other=z"
        );
    }
}
