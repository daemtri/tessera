// Consumed by the ACME issuer and manager in later tasks; keep the module's
// public surface stable while it is not yet wired in.
#![allow(dead_code)]

pub(crate) mod aliyun;
pub(crate) mod dnspod;
pub(crate) mod txt;

use std::sync::Arc;

use async_trait::async_trait;

use crate::{SslError, SslTarget};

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

pub(crate) trait DnsProviderFactory: Send + Sync {
    fn create(&self, target: &SslTarget) -> Result<Arc<dyn DnsProvider>, SslError>;
}

pub(crate) struct DefaultDnsProviderFactory;

impl DnsProviderFactory for DefaultDnsProviderFactory {
    fn create(&self, target: &SslTarget) -> Result<Arc<dyn DnsProvider>, SslError> {
        let tessera_config::CertificateChallenge::Dns01 { dns, .. } = &target.challenge else {
            return Err(SslError::Dns(
                "dns provider requested for http-01 target".to_string(),
            ));
        };
        match dns.provider.trim().to_ascii_lowercase().as_str() {
            "aliyun" => Ok(Arc::new(aliyun::AliyunDnsProvider::from_target(target)?)),
            "dnspod" => Ok(Arc::new(dnspod::DnspodProvider::from_target(target)?)),
            other => Err(SslError::Dns(format!("unsupported DNS provider: {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use tessera_config::{CertificateChallenge, DeployConfig, DnsConfig};

    use super::*;

    fn make_target(
        provider: &str,
        access_key_id: &str,
        access_key_secret: &str,
        secret_id: &str,
        secret_key: &str,
    ) -> SslTarget {
        SslTarget {
            id: "site/cert".to_string(),
            site_id: "site".to_string(),
            name: "cert".to_string(),
            domains: vec!["example.com".to_string()],
            challenge: CertificateChallenge::Dns01 {
                zone: "example.com".to_string(),
                dns: DnsConfig {
                    provider: provider.to_string(),
                    access_key_id: access_key_id.to_string(),
                    access_key_secret: access_key_secret.to_string(),
                    secret_id: secret_id.to_string(),
                    secret_key: secret_key.to_string(),
                    endpoint: None,
                    ttl: 0,
                },
            },
            deploy: DeployConfig::Local,
        }
    }

    #[test]
    fn default_factory_rejects_http01_target() {
        let target = SslTarget {
            id: "site/cert".to_string(),
            site_id: "site".to_string(),
            name: "cert".to_string(),
            domains: vec!["example.com".to_string()],
            challenge: CertificateChallenge::Http01,
            deploy: DeployConfig::Local,
        };
        let err = DefaultDnsProviderFactory
            .create(&target)
            .err()
            .expect("http-01 target must not build a DNS provider");
        match err {
            SslError::Dns(message) => assert!(message.contains("http-01")),
            other => panic!("unexpected error variant: {other}"),
        }
    }

    #[test]
    fn default_factory_rejects_unknown_provider() {
        let target = make_target("unknown", "ak", "sk", "id", "key");
        let err = DefaultDnsProviderFactory
            .create(&target)
            .err()
            .expect("unknown provider must fail");
        match err {
            SslError::Dns(message) => assert!(message.contains("unknown")),
            other => panic!("unexpected error variant: {other}"),
        }
    }

    #[test]
    fn default_factory_reports_missing_credentials_for_builtin_providers() {
        let aliyun = make_target("aliyun", "", "", "", "");
        let err = DefaultDnsProviderFactory
            .create(&aliyun)
            .err()
            .expect("missing Aliyun credentials must fail");
        assert!(matches!(&err, SslError::Dns(_)));
        assert!(err.to_string().contains("access_key_id"));

        let dnspod = make_target("dnspod", "", "", "", "");
        let err = DefaultDnsProviderFactory
            .create(&dnspod)
            .err()
            .expect("missing DNSPod credentials must fail");
        assert!(matches!(&err, SslError::Dns(_)));
        assert!(err.to_string().contains("secret_id"));
    }

    #[test]
    fn default_factory_builds_builtin_providers() {
        let aliyun = make_target("aliyun", "ak", "sk", "", "");
        let provider: Arc<dyn DnsProvider> = DefaultDnsProviderFactory
            .create(&aliyun)
            .expect("Aliyun provider should construct");
        drop(provider);

        let dnspod = make_target("dnspod", "", "", "id", "key");
        let provider: Arc<dyn DnsProvider> = DefaultDnsProviderFactory
            .create(&dnspod)
            .expect("DNSPod provider should construct");
        drop(provider);
    }
}
