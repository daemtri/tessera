// Consumed by the SSL manager in a later task; keep the module's crate-visible
// surface stable while it is not yet wired in.
#![allow(dead_code)]

pub(crate) mod aliyun_alb;
pub(crate) mod local;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tessera_config::DeployConfig;
use time::OffsetDateTime;

use crate::{SslError, SslTarget};

/// A freshly issued certificate and its private key.
///
/// Deliberately does not implement `Debug` because it contains private key
/// material.
pub struct IssuedCertificate {
    pub cert_pem: String,
    pub key_pem: String,
    pub not_after: OffsetDateTime,
    pub issued_at: OffsetDateTime,
}

#[async_trait]
pub trait CertificateDeployer: Send + Sync {
    async fn provision(
        &self,
        target: &SslTarget,
        issued: &IssuedCertificate,
    ) -> Result<String, SslError>;
    async fn validate(&self, target: &SslTarget, cert_id: &str) -> Result<(), SslError>;
    async fn sync(
        &self,
        target: &SslTarget,
        cert_id: &str,
        previous_id: Option<&str>,
        other_cert_ids: &BTreeSet<String>,
    ) -> Result<(), SslError>;
}

pub trait DeployerFactory: Send + Sync {
    fn create(&self, target: &SslTarget) -> Result<Arc<dyn CertificateDeployer>, SslError>;
}

pub struct DefaultDeployerFactory {
    pub data_dir: PathBuf,
}

impl DeployerFactory for DefaultDeployerFactory {
    fn create(&self, target: &SslTarget) -> Result<Arc<dyn CertificateDeployer>, SslError> {
        match &target.deploy {
            DeployConfig::AliyunAlb { .. } => Ok(Arc::new(
                aliyun_alb::AliyunAlbDeployer::from_target(target)?,
            )),
            DeployConfig::Local => Ok(Arc::new(local::LocalDeployer::new(self.data_dir.clone()))),
        }
    }
}
