//! Host-provided `sites` capability interface.
//!
//! The host injects an implementation through `JsConfig.sites` only for sites
//! that are explicitly granted the capability. The JS `sites` built-in module
//! forwards calls to this trait during active operations.

use std::fmt;

/// Error returned by a [`SitesCapability`] implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitesError {
    pub code: String,
    pub message: String,
}

impl SitesError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for SitesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SitesError {}

/// Host capability backing the JS `sites` built-in module.
pub trait SitesCapability: Send + Sync {
    fn call(
        &self,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, SitesError>;
}
