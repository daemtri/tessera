//! Compiled proxy route table.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;

use crate::config::{MatchKind, ProxyConfig, ProxyError};
use crate::path::decode_and_validate_path;
use crate::route::ProxyRoute;

pub struct ProxyTableBuilder {
    pub(crate) site_id: String,
    pub(crate) routes: Vec<Arc<ProxyRoute>>,
    patterns: HashSet<String>,
}

impl ProxyTableBuilder {
    pub fn new(site_id: impl Into<String>) -> Self {
        Self {
            site_id: site_id.into(),
            routes: Vec::new(),
            patterns: HashSet::new(),
        }
    }

    pub fn register(&mut self, pattern: &str, config: Value) -> Result<(), ProxyError> {
        let config = ProxyConfig::parse(pattern, config)?;
        if !self.patterns.insert(config.pattern.clone()) {
            return Err(ProxyError::new(format!(
                "代理 pattern {:?} 重复注册",
                config.pattern
            )));
        }
        self.routes
            .push(Arc::new(ProxyRoute::new(self.site_id.clone(), config)));
        Ok(())
    }

    pub fn finish(self) -> Arc<ProxyTable> {
        Arc::new(ProxyTable {
            site_id: self.site_id,
            routes: self.routes,
        })
    }
}

pub struct ProxyTable {
    #[allow(dead_code)]
    pub(crate) site_id: String,
    pub(crate) routes: Vec<Arc<ProxyRoute>>,
}

impl ProxyTable {
    pub fn match_request(
        &self,
        method: &http::Method,
        raw_path: &str,
    ) -> Option<Arc<ProxyRoute>> {
        let path = decode_and_validate_path(raw_path)?;
        let mut best_prefix: Option<&Arc<ProxyRoute>> = None;
        let mut first_regex: Option<&Arc<ProxyRoute>> = None;

        for route in &self.routes {
            if !method_matches(&route.config, method) {
                continue;
            }
            match route.config.match_kind {
                MatchKind::Exact => {
                    if path == route.config.pattern {
                        return Some(route.clone());
                    }
                }
                MatchKind::Prefix => {
                    if prefix_matches(&route.config.pattern, &path)
                        && best_prefix.is_none_or(|best| {
                            route.config.pattern.len() > best.config.pattern.len()
                        })
                    {
                        best_prefix = Some(route);
                    }
                }
                MatchKind::Regex => {
                    if first_regex.is_none()
                        && route
                            .config
                            .regex
                            .as_ref()
                            .is_some_and(|regex| regex.is_match(&path))
                    {
                        first_regex = Some(route);
                    }
                }
            }
        }

        best_prefix.or(first_regex).cloned()
    }

    pub fn start_health(&self, handle: &tokio::runtime::Handle) {
        for route in &self.routes {
            route.start_health(handle);
        }
    }

    pub fn stop_health(&self) {
        for route in &self.routes {
            route.stop_health();
        }
    }
}

fn method_matches(config: &ProxyConfig, method: &http::Method) -> bool {
    match &config.methods {
        Some(methods) => methods.contains(method),
        None => matches!(
            method.as_str(),
            "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
        ),
    }
}

fn prefix_matches(pattern: &str, path: &str) -> bool {
    if pattern == "/" {
        return true;
    }
    if pattern.ends_with('/') {
        return path.starts_with(pattern);
    }
    path == pattern
        || path
            .strip_prefix(pattern)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path::decode_and_validate_path;
    use http::Method;
    use serde_json::json;

    fn table() -> Arc<ProxyTable> {
        let upstream = json!({"upstreams": ["http://127.0.0.1:9001"]});
        let mut builder = ProxyTableBuilder::new("testsite");
        for (pattern, config) in [
            ("/api", upstream.clone()),
            (
                "/api/exact",
                json!({"match": "exact", "upstreams": ["http://127.0.0.1:9001"]}),
            ),
            ("/api/deep", upstream.clone()),
            ("/m", json!({"methods": ["GET"], "upstreams": ["http://127.0.0.1:9001"]})),
            (
                "/m/exact",
                json!({"match": "exact", "methods": ["POST"], "upstreams": ["http://127.0.0.1:9001"]}),
            ),
            (
                "/re/[0-9]+$",
                json!({"match": "regex", "upstreams": ["http://127.0.0.1:9001"]}),
            ),
            (
                "/re/",
                json!({"match": "regex", "upstreams": ["http://127.0.0.1:9001"]}),
            ),
        ] {
            builder.register(pattern, config).unwrap();
        }
        builder.finish()
    }

    #[test]
    fn matches_methods_priority_and_regex_order() {
        let table = table();
        let cases = [
            ("GET", "/api/x", Some("/api")),
            ("GET", "/api", Some("/api")),
            ("GET", "/api2", None),
            ("GET", "/api/exact", Some("/api/exact")),
            ("GET", "/api/exact/more", Some("/api")),
            ("GET", "/api/deep/x", Some("/api/deep")),
            ("GET", "/m", Some("/m")),
            ("GET", "/m/exact", Some("/m")),
            ("POST", "/m/exact", Some("/m/exact")),
            ("PUT", "/m/exact", None),
            ("GET", "/re/123", Some("/re/[0-9]+$")),
            ("GET", "/re/abc", Some("/re/")),
            ("DELETE", "/api/x", Some("/api")),
        ];
        for (method, path, want) in cases {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            let got = table
                .match_request(&method, path)
                .map(|route| route.pattern().to_string());
            assert_eq!(got.as_deref(), want, "{method} {path}");
        }
    }

    #[test]
    fn duplicate_pattern_rejected() {
        let mut builder = ProxyTableBuilder::new("site");
        let cfg = json!({"upstreams": ["http://127.0.0.1:9001"]});
        builder.register("/api", cfg.clone()).unwrap();
        let err = builder.register("/api", cfg).unwrap_err().to_string();
        assert!(err.contains("重复"), "{err}");
    }

    #[test]
    fn unsafe_path_never_matches() {
        let mut builder = ProxyTableBuilder::new("site");
        builder
            .register("/", json!({"upstreams": ["http://127.0.0.1:9001"]}))
            .unwrap();
        let table = builder.finish();
        for bad in ["/..", "/a/../b", "/%2e%2e/x", "/a%5cb"] {
            assert!(
                table.match_request(&Method::GET, bad).is_none(),
                "{bad} should not match"
            );
        }
        assert!(decode_and_validate_path("/%2e%2e").is_none());
    }

    #[test]
    fn default_methods_are_standard_only() {
        let mut builder = ProxyTableBuilder::new("site");
        builder
            .register("/", json!({"upstreams": ["http://127.0.0.1:9001"]}))
            .unwrap();
        let table = builder.finish();
        for method in ["TRACE", "CONNECT"] {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            assert!(table.match_request(&method, "/x").is_none());
        }
        assert_eq!(
            table
                .match_request(&Method::PATCH, "/x")
                .unwrap()
                .pattern(),
            "/"
        );

        let mut explicit = ProxyTableBuilder::new("site");
        explicit
            .register(
                "/patch-only",
                json!({"match": "exact", "methods": ["PATCH"], "upstreams": ["http://127.0.0.1:9001"]}),
            )
            .unwrap();
        let explicit = explicit.finish();
        assert_eq!(
            explicit
                .match_request(&Method::PATCH, "/patch-only")
                .unwrap()
                .pattern(),
            "/patch-only"
        );
        assert!(explicit.match_request(&Method::GET, "/patch-only").is_none());
        assert!(explicit.match_request(&Method::POST, "/patch-only").is_none());
    }
}
