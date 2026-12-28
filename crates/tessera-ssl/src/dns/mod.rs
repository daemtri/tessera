// Consumed by the ACME issuer and manager in later tasks; keep the module's
// public surface stable while it is not yet wired in.
#![allow(dead_code)]

mod aliyun;

use async_trait::async_trait;

use crate::SslError;

#[async_trait]
pub trait DnsProvider: Send + Sync {
    async fn add_txt(
        &self,
        zone: &str,
        rr: &str,
        value: &str,
        ttl: u32,
    ) -> Result<String, SslError>;
    async fn delete_record(&self, zone: &str, record_id: &str) -> Result<(), SslError>;
    async fn authoritative_servers(&self, zone: &str) -> Result<Vec<String>, SslError>;
}
