use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use tessera_config::{AppConfig, CertificateChallenge, DeployConfig, load_site_config};

/// A single certificate target derived from site configuration.
///
/// Deliberately does not implement `Debug` because it contains DNS and deploy
/// credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct SslTarget {
    pub id: String,
    pub site_id: String,
    pub name: String,
    pub domains: Vec<String>,
    pub challenge: CertificateChallenge,
    pub deploy: DeployConfig,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SslTargetsError {
    #[error("failed to read sites root {path}: {message}")]
    SitesRoot { path: PathBuf, message: String },
    #[error(
        "ALB listener {listener_id} must have exactly one default certificate (found {defaults})"
    )]
    InvalidListenerDefaults {
        listener_id: String,
        defaults: usize,
    },
    #[error(
        "tls-alpn-01 certificate challenge for {certificate} requires server.https_listen"
    )]
    TlsAlpnListenerMissing { certificate: String },
    #[error(
        "certificate domain {domain} is claimed by multiple certificate targets: {first} and {second}"
    )]
    DuplicateCertificateDomain {
        domain: String,
        first: String,
        second: String,
    },
}

pub fn collect_targets(app: &AppConfig) -> Result<Vec<SslTarget>, SslTargetsError> {
    let mut target_dirs: Vec<(String, PathBuf)> = Vec::new();
    let entries = fs::read_dir(&app.sites.root).map_err(|err| SslTargetsError::SitesRoot {
        path: app.sites.root.clone(),
        message: err.to_string(),
    })?;
    for entry in entries {
        let entry = entry.map_err(|err| SslTargetsError::SitesRoot {
            path: app.sites.root.clone(),
            message: err.to_string(),
        })?;
        let file_type = entry
            .file_type()
            .map_err(|err| SslTargetsError::SitesRoot {
                path: app.sites.root.clone(),
                message: err.to_string(),
            })?;
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        target_dirs.push((name, entry.path()));
    }
    target_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let mut targets = Vec::new();
    let mut seen_domains: BTreeMap<String, String> = BTreeMap::new();
    for (name, dir) in target_dirs {
        let site = match load_site_config(&dir) {
            Ok(site) => site,
            Err(err) => {
                tracing::warn!(
                    site = %name,
                    error = %err.sanitized(),
                    "skipping invalid site for SSL targets"
                );
                continue;
            }
        };

        for (cert_name, cert) in &site.config.certificates {
            let mut domains: Vec<String> = Vec::new();
            for domain in &site.config.domains {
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
            let id = format!("{}/{}", site.config.id, cert_name);
            for domain in &domains {
                if let Some(first) = seen_domains.get(domain) {
                    return Err(SslTargetsError::DuplicateCertificateDomain {
                        domain: domain.clone(),
                        first: first.clone(),
                        second: id.clone(),
                    });
                }
                seen_domains.insert(domain.clone(), id.clone());
            }
            targets.push(SslTarget {
                id,
                site_id: site.config.id.clone(),
                name: cert_name.clone(),
                domains,
                challenge: cert.challenge.clone(),
                deploy: cert.deploy.clone(),
            });
        }
    }

    if app.server.https_listen.is_none()
        && let Some(target) = targets
            .iter()
            .find(|target| matches!(target.challenge, CertificateChallenge::TlsAlpn01))
    {
        return Err(SslTargetsError::TlsAlpnListenerMissing {
            certificate: target.id.clone(),
        });
    }

    validate_listener_defaults(&targets)?;

    targets.sort_by_key(|target| !is_default_alb(&target.deploy));
    Ok(targets)
}

fn is_default_alb(deploy: &DeployConfig) -> bool {
    matches!(deploy, DeployConfig::AliyunAlb { default: true, .. })
}

fn validate_listener_defaults(targets: &[SslTarget]) -> Result<(), SslTargetsError> {
    let mut defaults_by_listener: BTreeMap<&str, usize> = BTreeMap::new();
    for target in targets {
        if let DeployConfig::AliyunAlb {
            listener_id,
            default,
            ..
        } = &target.deploy
        {
            let count = defaults_by_listener
                .entry(listener_id.as_str())
                .or_insert(0);
            if *default {
                *count += 1;
            }
        }
    }
    for (listener_id, defaults) in defaults_by_listener {
        if defaults != 1 {
            return Err(SslTargetsError::InvalidListenerDefaults {
                listener_id: listener_id.to_string(),
                defaults,
            });
        }
    }
    Ok(())
}
