// Consumed by the SSL manager in a later task; keep the module's crate-visible
// surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tessera_config::DeployConfig;
use time::OffsetDateTime;
use time::UtcOffset;

use crate::deploy::{CertificateDeployer, IssuedCertificate};
use crate::dns::aliyun::{AliyunRpcClient, ListenerCertificate};
use crate::{SslError, SslTarget};

const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);
const DEFAULT_SYNC_TIMEOUT: Duration = Duration::from_secs(60);

#[async_trait]
trait AlbApi: Send + Sync {
    async fn upload_user_certificate(
        &self,
        name: &str,
        cert_pem: &str,
        key_pem: &str,
    ) -> Result<String, SslError>;
    async fn list_listener_certificates(
        &self,
        listener_id: &str,
    ) -> Result<Vec<ListenerCertificate>, SslError>;
    async fn update_listener_attribute(
        &self,
        listener_id: &str,
        cert_id: &str,
    ) -> Result<(), SslError>;
    async fn associate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
    ) -> Result<(), SslError>;
    async fn dissociate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
    ) -> Result<(), SslError>;
}

struct RpcAlbApi {
    client: Arc<AliyunRpcClient>,
}

#[async_trait]
impl AlbApi for RpcAlbApi {
    async fn upload_user_certificate(
        &self,
        name: &str,
        cert_pem: &str,
        key_pem: &str,
    ) -> Result<String, SslError> {
        self.client
            .upload_user_certificate(name, cert_pem, key_pem)
            .await
    }

    async fn list_listener_certificates(
        &self,
        listener_id: &str,
    ) -> Result<Vec<ListenerCertificate>, SslError> {
        self.client.list_listener_certificates(listener_id).await
    }

    async fn update_listener_attribute(
        &self,
        listener_id: &str,
        cert_id: &str,
    ) -> Result<(), SslError> {
        self.client
            .update_listener_attribute(listener_id, cert_id)
            .await
    }

    async fn associate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
    ) -> Result<(), SslError> {
        self.client
            .associate_additional_certificates(listener_id, cert_ids)
            .await
    }

    async fn dissociate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
    ) -> Result<(), SslError> {
        self.client
            .dissociate_additional_certificates(listener_id, cert_ids)
            .await
    }
}

pub(crate) struct AliyunAlbDeployer {
    api: Arc<dyn AlbApi>,
    poll_interval: Duration,
    sync_timeout: Duration,
    fixed_now: Option<OffsetDateTime>,
}

impl AliyunAlbDeployer {
    pub fn from_target(target: &SslTarget) -> Result<Self, SslError> {
        let DeployConfig::AliyunAlb {
            access_key_id,
            access_key_secret,
            region,
            ..
        } = &target.deploy
        else {
            return Err(SslError::Deploy(
                "target deploy driver is not aliyun-alb".to_string(),
            ));
        };
        let access_key_id = access_key_id.trim();
        let access_key_secret = access_key_secret.trim();
        if access_key_id.is_empty() || access_key_secret.is_empty() {
            return Err(SslError::Deploy(
                "aliyun-alb requires access_key_id and access_key_secret".to_string(),
            ));
        }
        let client = AliyunRpcClient::new(access_key_id, access_key_secret, region.trim(), None)
            .map_err(|err| SslError::Deploy(format!("failed to construct Aliyun client: {err}")))?;
        Ok(Self {
            api: Arc::new(RpcAlbApi {
                client: Arc::new(client),
            }),
            poll_interval: DEFAULT_POLL_INTERVAL,
            sync_timeout: DEFAULT_SYNC_TIMEOUT,
            fixed_now: None,
        })
    }

    #[cfg(test)]
    fn for_test(
        api: Arc<dyn AlbApi>,
        poll_interval: Duration,
        sync_timeout: Duration,
        now: OffsetDateTime,
    ) -> Self {
        Self {
            api,
            poll_interval,
            sync_timeout,
            fixed_now: Some(now),
        }
    }

    fn now(&self) -> OffsetDateTime {
        self.fixed_now.unwrap_or_else(OffsetDateTime::now_utc)
    }

    async fn wait_for_active(
        &self,
        listener_id: &str,
        cert_id: &str,
    ) -> Result<Vec<ListenerCertificate>, SslError> {
        let deadline = tokio::time::Instant::now() + self.sync_timeout;
        loop {
            let certificates = self.api.list_listener_certificates(listener_id).await?;
            match find_certificate(&certificates, cert_id) {
                Some(cert) if certificate_is_active(cert) => return Ok(certificates),
                other => {
                    if tokio::time::Instant::now() >= deadline {
                        let status = match other {
                            Some(cert) => display_status(&cert.status).to_string(),
                            None => "not found".to_string(),
                        };
                        return Err(SslError::Deploy(format!(
                            "timed out waiting for ALB certificate {cert_id} to become active on listener {listener_id} (status: {status})"
                        )));
                    }
                    tokio::time::sleep(self.poll_interval).await;
                }
            }
        }
    }

    async fn wait_for_removed(&self, listener_id: &str, cert_id: &str) -> Result<(), SslError> {
        let deadline = tokio::time::Instant::now() + self.sync_timeout;
        loop {
            let certificates = self.api.list_listener_certificates(listener_id).await?;
            let Some(cert) = find_certificate(&certificates, cert_id) else {
                return Ok(());
            };
            if tokio::time::Instant::now() >= deadline {
                return Err(SslError::Deploy(format!(
                    "timed out waiting for ALB certificate {cert_id} to be removed from listener {listener_id} (status: {})",
                    display_status(&cert.status)
                )));
            }
            tokio::time::sleep(self.poll_interval).await;
        }
    }
}

fn alb_config(target: &SslTarget) -> Result<(&str, bool), SslError> {
    match &target.deploy {
        DeployConfig::AliyunAlb {
            listener_id,
            default,
            ..
        } => {
            let listener_id = listener_id.trim();
            if listener_id.is_empty() {
                return Err(SslError::Deploy(
                    "aliyun-alb requires a non-empty listener_id".to_string(),
                ));
            }
            Ok((listener_id, *default))
        }
        DeployConfig::Local => Err(SslError::Deploy(
            "target deploy driver is not aliyun-alb".to_string(),
        )),
    }
}

fn find_certificate<'a>(
    certificates: &'a [ListenerCertificate],
    cert_id: &str,
) -> Option<&'a ListenerCertificate> {
    certificates
        .iter()
        .find(|cert| cert.certificate_id == cert_id)
}

fn certificate_is_active(cert: &ListenerCertificate) -> bool {
    cert.status.is_empty() || cert.status.eq_ignore_ascii_case("Associated")
}

fn display_status(status: &str) -> &str {
    if status.is_empty() { "<empty>" } else { status }
}

#[async_trait]
impl CertificateDeployer for AliyunAlbDeployer {
    async fn provision(
        &self,
        target: &SslTarget,
        issued: &IssuedCertificate,
    ) -> Result<String, SslError> {
        alb_config(target)?;
        let now = self.now().to_offset(UtcOffset::UTC);
        let name = format!(
            "{}-{}-{:04}{:02}{:02}T{:02}{:02}{:02}Z",
            target.site_id.trim(),
            target.name.trim(),
            now.year(),
            u8::from(now.month()),
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        );
        self.api
            .upload_user_certificate(&name, &issued.cert_pem, &issued.key_pem)
            .await
            .map_err(|err| SslError::Deploy(format!("failed to upload certificate {name}: {err}")))
    }

    async fn validate(&self, target: &SslTarget, cert_id: &str) -> Result<(), SslError> {
        alb_config(target)?;
        if cert_id.starts_with("local:") {
            return Err(SslError::Deploy(format!(
                "aliyun-alb certificate identifier is local: {cert_id}"
            )));
        }
        Ok(())
    }

    async fn sync(
        &self,
        target: &SslTarget,
        cert_id: &str,
        previous_id: Option<&str>,
        other_cert_ids: &BTreeSet<String>,
    ) -> Result<(), SslError> {
        let (listener_id, is_default) = alb_config(target)?;
        let mut certificates = self.api.list_listener_certificates(listener_id).await?;
        let default_id = certificates
            .iter()
            .find(|cert| cert.is_default)
            .map(|cert| cert.certificate_id.clone());

        if is_default {
            if default_id.as_deref() == Some(cert_id) {
                return Ok(());
            }
            tracing::info!(
                listener_id = %listener_id,
                certificate_id = %cert_id,
                "updating ALB listener default certificate"
            );
            self.api
                .update_listener_attribute(listener_id, cert_id)
                .await?;
            return Ok(());
        }

        match find_certificate(&certificates, cert_id) {
            Some(cert) if certificate_is_active(cert) => {}
            Some(_) => {
                certificates = self.wait_for_active(listener_id, cert_id).await?;
            }
            None => {
                tracing::info!(
                    listener_id = %listener_id,
                    certificate_id = %cert_id,
                    "associating additional ALB listener certificate"
                );
                self.api
                    .associate_additional_certificates(listener_id, &[cert_id.to_string()])
                    .await?;
                certificates = self.wait_for_active(listener_id, cert_id).await?;
            }
        }

        let Some(previous_id) = previous_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        if previous_id == cert_id
            || default_id.as_deref() == Some(previous_id)
            || other_cert_ids.contains(previous_id)
        {
            return Ok(());
        }
        let Some(previous) = find_certificate(&certificates, previous_id) else {
            return Ok(());
        };
        if certificate_is_active(previous) {
            tracing::info!(
                listener_id = %listener_id,
                certificate_id = %previous_id,
                "dissociating previous ALB listener certificate"
            );
            self.api
                .dissociate_additional_certificates(listener_id, &[previous_id.to_string()])
                .await?;
        }
        self.wait_for_removed(listener_id, previous_id).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tessera_config::{DeployConfig, DnsConfig};
    use time::OffsetDateTime;

    use super::*;
    use crate::deploy::{DefaultDeployerFactory, DeployerFactory};

    fn fixed_now() -> OffsetDateTime {
        let date = time::Date::from_calendar_date(2026, time::Month::January, 2).unwrap();
        let clock = time::Time::from_hms(3, 4, 5).unwrap();
        time::PrimitiveDateTime::new(date, clock).assume_utc()
    }

    fn make_target(site_id: &str, name: &str, default: bool) -> SslTarget {
        SslTarget {
            id: format!("{site_id}/{name}"),
            site_id: site_id.to_string(),
            name: name.to_string(),
            domains: vec!["example.com".to_string()],
            zone: "example.com".to_string(),
            dns: DnsConfig {
                provider: "aliyun".to_string(),
                access_key_id: "ak".to_string(),
                access_key_secret: "sk".to_string(),
                secret_id: String::new(),
                secret_key: String::new(),
                endpoint: None,
                ttl: 0,
            },
            deploy: DeployConfig::AliyunAlb {
                listener_id: "listener-1".to_string(),
                region: "cn-hangzhou".to_string(),
                default,
                access_key_id: "ak".to_string(),
                access_key_secret: "sk".to_string(),
            },
        }
    }

    fn make_local_target() -> SslTarget {
        let mut target = make_target("alpha", "web", false);
        target.deploy = DeployConfig::Local;
        target
    }

    fn issued() -> IssuedCertificate {
        IssuedCertificate {
            cert_pem: "CERT-PEM-SECRET".to_string(),
            key_pem: "KEY-PEM-SECRET".to_string(),
            not_after: fixed_now(),
            issued_at: fixed_now(),
        }
    }

    struct FakeState {
        calls: Vec<String>,
        uploads: Vec<(String, String, String)>,
        certs: Vec<ListenerCertificate>,
        upload_id: String,
        fail_upload: bool,
        auto_activate: bool,
    }

    struct FakeAlbApi {
        state: Mutex<FakeState>,
    }

    impl FakeAlbApi {
        fn new(certs: Vec<ListenerCertificate>) -> Self {
            Self {
                state: Mutex::new(FakeState {
                    calls: Vec::new(),
                    uploads: Vec::new(),
                    certs,
                    upload_id: "uploaded-1-cn-hangzhou".to_string(),
                    fail_upload: false,
                    auto_activate: true,
                }),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.state.lock().unwrap().calls.clone()
        }

        fn uploads(&self) -> Vec<(String, String, String)> {
            self.state.lock().unwrap().uploads.clone()
        }

        fn set_fail_upload(&self) {
            self.state.lock().unwrap().fail_upload = true;
        }

        fn set_auto_activate(&self, value: bool) {
            self.state.lock().unwrap().auto_activate = value;
        }
    }

    #[async_trait]
    impl AlbApi for FakeAlbApi {
        async fn upload_user_certificate(
            &self,
            name: &str,
            cert_pem: &str,
            key_pem: &str,
        ) -> Result<String, SslError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("upload:{name}"));
            state
                .uploads
                .push((name.to_string(), cert_pem.to_string(), key_pem.to_string()));
            if state.fail_upload {
                return Err(SslError::Dns("upload failed".to_string()));
            }
            Ok(state.upload_id.clone())
        }

        async fn list_listener_certificates(
            &self,
            _listener_id: &str,
        ) -> Result<Vec<ListenerCertificate>, SslError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push("list".to_string());
            let snapshot = state
                .certs
                .iter()
                .map(|cert| ListenerCertificate {
                    certificate_id: cert.certificate_id.clone(),
                    is_default: cert.is_default,
                    status: cert.status.clone(),
                })
                .collect();
            if state.auto_activate {
                for cert in &mut state.certs {
                    if cert.status == "Pending" {
                        cert.status = "Associated".to_string();
                    }
                }
            }
            Ok(snapshot)
        }

        async fn update_listener_attribute(
            &self,
            _listener_id: &str,
            cert_id: &str,
        ) -> Result<(), SslError> {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("update:{cert_id}"));
            for cert in &mut state.certs {
                cert.is_default = cert.certificate_id == cert_id;
            }
            Ok(())
        }

        async fn associate_additional_certificates(
            &self,
            _listener_id: &str,
            cert_ids: &[String],
        ) -> Result<(), SslError> {
            let mut state = self.state.lock().unwrap();
            state
                .calls
                .push(format!("associate:{}", cert_ids.join(",")));
            for cert_id in cert_ids {
                if !state.certs.iter().any(|c| &c.certificate_id == cert_id) {
                    state.certs.push(ListenerCertificate {
                        certificate_id: cert_id.clone(),
                        is_default: false,
                        status: "Pending".to_string(),
                    });
                }
            }
            Ok(())
        }

        async fn dissociate_additional_certificates(
            &self,
            _listener_id: &str,
            cert_ids: &[String],
        ) -> Result<(), SslError> {
            let mut state = self.state.lock().unwrap();
            state
                .calls
                .push(format!("dissociate:{}", cert_ids.join(",")));
            state
                .certs
                .retain(|c| !cert_ids.iter().any(|id| id == &c.certificate_id));
            Ok(())
        }
    }

    fn cert(id: &str, is_default: bool, status: &str) -> ListenerCertificate {
        ListenerCertificate {
            certificate_id: id.to_string(),
            is_default,
            status: status.to_string(),
        }
    }

    fn deployer_for(api: &Arc<FakeAlbApi>, poll: Duration, timeout: Duration) -> AliyunAlbDeployer {
        AliyunAlbDeployer::for_test(api.clone(), poll, timeout, fixed_now())
    }

    #[tokio::test]
    async fn provision_uploads_cert_with_utc_timestamp_name() {
        let api = Arc::new(FakeAlbApi::new(Vec::new()));
        let deployer = deployer_for(&api, Duration::from_millis(5), Duration::from_millis(100));
        let target = make_target("alpha", "web", true);

        let cert_id = deployer
            .provision(&target, &issued())
            .await
            .expect("provision should succeed");
        assert_eq!(cert_id, "uploaded-1-cn-hangzhou");

        let uploads = api.uploads();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].0, "alpha-web-20260102T030405Z");
        assert_eq!(uploads[0].1, "CERT-PEM-SECRET");
        assert_eq!(uploads[0].2, "KEY-PEM-SECRET");
        assert_eq!(api.calls(), vec!["upload:alpha-web-20260102T030405Z"]);

        let failing_api = Arc::new(FakeAlbApi::new(Vec::new()));
        failing_api.set_fail_upload();
        let failing_deployer = deployer_for(
            &failing_api,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        let err = failing_deployer
            .provision(&target, &issued())
            .await
            .expect_err("failed upload must fail");
        let message = err.to_string();
        assert!(message.contains("upload"));
        assert!(!message.contains("CERT-PEM-SECRET"));
        assert!(!message.contains("KEY-PEM-SECRET"));
    }

    #[tokio::test]
    async fn validate_rejects_local_identifiers_and_non_alb_driver() {
        let api = Arc::new(FakeAlbApi::new(Vec::new()));
        let deployer = deployer_for(&api, Duration::from_millis(5), Duration::from_millis(100));
        let target = make_target("alpha", "web", true);
        deployer
            .validate(&target, "123-cn-hangzhou")
            .await
            .expect("valid ALB identifier should pass");

        let err = deployer
            .validate(&target, "local:abc")
            .await
            .expect_err("local identifier must be rejected");
        assert!(matches!(err, SslError::Deploy(_)));

        let local = make_local_target();
        let err = deployer
            .validate(&local, "123-cn-hangzhou")
            .await
            .expect_err("non-ALB target must be rejected");
        assert!(matches!(err, SslError::Deploy(_)));
        assert!(api.calls().is_empty());

        let err = AliyunAlbDeployer::from_target(&local)
            .err()
            .expect("from_target must reject local driver");
        assert!(matches!(err, SslError::Deploy(_)));

        let mut missing_creds = make_target("alpha", "web", true);
        missing_creds.deploy = DeployConfig::AliyunAlb {
            listener_id: "listener-1".to_string(),
            region: "cn-hangzhou".to_string(),
            default: true,
            access_key_id: "   ".to_string(),
            access_key_secret: "sk".to_string(),
        };
        let err = AliyunAlbDeployer::from_target(&missing_creds)
            .err()
            .expect("missing credentials must fail");
        match err {
            SslError::Deploy(message) => assert_eq!(
                message,
                "aliyun-alb requires access_key_id and access_key_secret"
            ),
            other => panic!("unexpected error variant: {other}"),
        }

        AliyunAlbDeployer::from_target(&target).expect("valid target should construct");
    }

    #[tokio::test]
    async fn sync_default_updates_only_when_listener_default_differs() {
        let target = make_target("alpha", "web", true);
        let others = BTreeSet::new();

        let already_default = Arc::new(FakeAlbApi::new(vec![cert("cert-new", true, "Associated")]));
        let deployer = deployer_for(
            &already_default,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "cert-new", None, &others)
            .await
            .expect("default sync should succeed");
        assert_eq!(already_default.calls(), vec!["list"]);

        let differing_default = Arc::new(FakeAlbApi::new(vec![
            cert("cert-old", true, "Associated"),
            cert("cert-new", false, "Associated"),
        ]));
        let deployer = deployer_for(
            &differing_default,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "cert-new", None, &others)
            .await
            .expect("default update should succeed");
        assert_eq!(differing_default.calls(), vec!["list", "update:cert-new"]);

        let missing_default =
            Arc::new(FakeAlbApi::new(vec![cert("cert-old", false, "Associated")]));
        let deployer = deployer_for(
            &missing_default,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "cert-new", None, &others)
            .await
            .expect("missing default should update");
        assert_eq!(missing_default.calls(), vec!["list", "update:cert-new"]);
    }

    #[tokio::test]
    async fn sync_additional_associates_waits_active_and_dissociates_previous_when_safe() {
        let target = make_target("alpha", "web", false);

        let api = Arc::new(FakeAlbApi::new(vec![
            cert("default-id", true, "Associated"),
            cert("prev-cert", false, "Associated"),
        ]));
        let deployer = deployer_for(&api, Duration::from_millis(5), Duration::from_millis(200));
        deployer
            .sync(&target, "new-cert", Some("prev-cert"), &BTreeSet::new())
            .await
            .expect("additional sync should succeed");
        assert_eq!(
            api.calls(),
            vec![
                "list",
                "associate:new-cert",
                "list",
                "list",
                "dissociate:prev-cert",
                "list",
            ]
        );

        let active_certs = || {
            vec![
                cert("default-id", true, "Associated"),
                cert("new-cert", false, "Associated"),
                cert("prev-cert", false, "Associated"),
            ]
        };

        let same_as_new = Arc::new(FakeAlbApi::new(active_certs()));
        let deployer = deployer_for(
            &same_as_new,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "new-cert", Some("new-cert"), &BTreeSet::new())
            .await
            .expect("previous equal to new cert should be ignored");
        assert_eq!(same_as_new.calls(), vec!["list"]);

        let same_as_default = Arc::new(FakeAlbApi::new(active_certs()));
        let deployer = deployer_for(
            &same_as_default,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "new-cert", Some("default-id"), &BTreeSet::new())
            .await
            .expect("previous equal to default should be ignored");
        assert_eq!(same_as_default.calls(), vec!["list"]);

        let mut others = BTreeSet::new();
        others.insert("prev-cert".to_string());
        let used_by_other = Arc::new(FakeAlbApi::new(active_certs()));
        let deployer = deployer_for(
            &used_by_other,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "new-cert", Some("prev-cert"), &others)
            .await
            .expect("previous used by another target should be ignored");
        assert_eq!(used_by_other.calls(), vec!["list"]);

        let absent_previous = Arc::new(FakeAlbApi::new(vec![
            cert("default-id", true, "Associated"),
            cert("new-cert", false, "Associated"),
        ]));
        let deployer = deployer_for(
            &absent_previous,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "new-cert", Some("missing-prev"), &BTreeSet::new())
            .await
            .expect("absent previous should be ignored");
        assert_eq!(absent_previous.calls(), vec!["list"]);

        let empty_previous = Arc::new(FakeAlbApi::new(active_certs()));
        let deployer = deployer_for(
            &empty_previous,
            Duration::from_millis(5),
            Duration::from_millis(100),
        );
        deployer
            .sync(&target, "new-cert", Some("  "), &BTreeSet::new())
            .await
            .expect("blank previous should be ignored");
        assert_eq!(empty_previous.calls(), vec!["list"]);
    }

    #[tokio::test]
    async fn sync_poll_times_out_with_safe_error() {
        let target = make_target("alpha", "web", false);
        let api = Arc::new(FakeAlbApi::new(vec![cert(
            "default-id",
            true,
            "Associated",
        )]));
        api.set_auto_activate(false);
        let deployer = deployer_for(&api, Duration::from_millis(5), Duration::from_millis(20));

        let err = deployer
            .sync(&target, "new-cert", None, &BTreeSet::new())
            .await
            .expect_err("pending certificate must time out");
        match err {
            SslError::Deploy(message) => {
                assert!(message.contains("new-cert"));
                assert!(message.contains("Pending"));
            }
            other => panic!("unexpected error variant: {other}"),
        }
        let calls = api.calls();
        assert_eq!(calls[0], "list");
        assert_eq!(calls[1], "associate:new-cert");
    }

    #[test]
    fn factory_returns_alb_deployer_and_local_placeholder() {
        let factory = DefaultDeployerFactory {
            data_dir: PathBuf::from("data"),
        };
        let alb = make_target("alpha", "web", true);
        let deployer = factory
            .create(&alb)
            .expect("AliyunAlb target should construct");
        drop(deployer);

        let local = make_local_target();
        let err = factory
            .create(&local)
            .err()
            .expect("local deployer must not be implemented yet");
        match err {
            SslError::Deploy(message) => assert_eq!(message, "local deployer not implemented"),
            other => panic!("unexpected error variant: {other}"),
        }

        let mut missing_creds = make_target("alpha", "web", true);
        missing_creds.deploy = DeployConfig::AliyunAlb {
            listener_id: "listener-1".to_string(),
            region: "cn-hangzhou".to_string(),
            default: true,
            access_key_id: String::new(),
            access_key_secret: String::new(),
        };
        let err = factory
            .create(&missing_creds)
            .err()
            .expect("missing credentials must fail");
        assert!(matches!(err, SslError::Deploy(_)));
    }
}
