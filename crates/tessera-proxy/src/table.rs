//! Compiled proxy route table.

use std::collections::HashSet;
use std::sync::Arc;

use serde_json::Value;

use crate::config::{ProxyConfig, ProxyError};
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
    pub(crate) site_id: String,
    pub(crate) routes: Vec<Arc<ProxyRoute>>,
}

impl ProxyTable {
    pub fn match_request(
        &self,
        _method: &http::Method,
        _raw_path: &str,
    ) -> Option<Arc<ProxyRoute>> {
        None
    }

    pub fn start_health(&self, _handle: &tokio::runtime::Handle) {}

    pub fn stop_health(&self) {}
}
