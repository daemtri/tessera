use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tessera_config::{CertificateChallenge, DeployConfig};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tokio_util::sync::CancellationToken;

use crate::acme::{AcmeIssuer, AcmeIssuerConfig, CertificateIssuer, IssueChallenge};
use crate::deploy::{DefaultDeployerFactory, DeployerFactory};
use crate::dns::{DefaultDnsProviderFactory, DnsProviderFactory};
use crate::state::{SslCertState, SslStateFile, load_state, save_state};
use crate::{Http01ChallengeStore, SslError, SslTarget, TlsAlpn01ChallengeStore};

pub const DEFAULT_RENEW_BEFORE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
pub const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Debug, Clone)]
pub struct SslManagerConfig {
    pub data_dir: PathBuf,
    pub acme_email: Option<String>,
    pub acme_directory: Option<String>,
    pub renew_before: Duration,
    pub check_interval: Duration,
    pub http01_challenges: Arc<Http01ChallengeStore>,
    pub tls_alpn01_challenges: Arc<TlsAlpn01ChallengeStore>,
}

impl SslManagerConfig {
    pub fn new(
        data_dir: PathBuf,
        acme_email: Option<String>,
        acme_directory: Option<String>,
    ) -> Self {
        Self {
            data_dir,
            acme_email,
            acme_directory,
            renew_before: DEFAULT_RENEW_BEFORE,
            check_interval: DEFAULT_CHECK_INTERVAL,
            http01_challenges: Arc::new(Http01ChallengeStore::new()),
            tls_alpn01_challenges: Arc::new(TlsAlpn01ChallengeStore::new()),
        }
    }

    pub fn with_http01_challenges(mut self, store: Arc<Http01ChallengeStore>) -> Self {
        self.http01_challenges = store;
        self
    }

    pub fn with_tls_alpn01_challenges(mut self, store: Arc<TlsAlpn01ChallengeStore>) -> Self {
        self.tls_alpn01_challenges = store;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetError {
    pub certificate: String,
    pub message: String,
}

pub(crate) trait Clock: Send + Sync {
    fn now(&self) -> OffsetDateTime;
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }
}

pub(crate) struct ManagerDeps {
    pub issuer: Arc<dyn CertificateIssuer>,
    pub dns_factory: Arc<dyn DnsProviderFactory>,
    pub deploy_factory: Arc<dyn DeployerFactory>,
    pub clock: Arc<dyn Clock>,
}

#[cfg(test)]
pub(crate) fn with_deps(
    config: SslManagerConfig,
    targets: Vec<SslTarget>,
    deps: ManagerDeps,
) -> SslManager {
    SslManager::with_deps(config, targets, deps)
}

pub struct SslManager {
    config: SslManagerConfig,
    targets: Vec<SslTarget>,
    deps: ManagerDeps,
    ensure_lock: tokio::sync::Mutex<()>,
}

impl SslManager {
    pub fn new(config: SslManagerConfig, targets: Vec<SslTarget>) -> Self {
        let issuer = Arc::new(AcmeIssuer::new(
            AcmeIssuerConfig::new(
                config.data_dir.clone(),
                config.acme_email.clone(),
                config.acme_directory.clone(),
            )
            .with_http01_challenges(config.http01_challenges.clone())
            .with_tls_alpn01_challenges(config.tls_alpn01_challenges.clone()),
        ));
        let dns_factory = Arc::new(DefaultDnsProviderFactory);
        let deploy_factory = Arc::new(DefaultDeployerFactory {
            data_dir: config.data_dir.clone(),
        });
        let clock = Arc::new(SystemClock);
        Self::with_deps(
            config,
            targets,
            ManagerDeps {
                issuer,
                dns_factory,
                deploy_factory,
                clock,
            },
        )
    }

    pub(crate) fn with_deps(
        config: SslManagerConfig,
        mut targets: Vec<SslTarget>,
        deps: ManagerDeps,
    ) -> Self {
        targets.sort_by_key(|target| !is_default_alb(&target.deploy));
        Self {
            config,
            targets,
            deps,
            ensure_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub async fn ensure(&self, cancel: &CancellationToken) -> Vec<TargetError> {
        if cancel.is_cancelled() {
            return Vec::new();
        }
        let _guard = self.ensure_lock.lock().await;
        if cancel.is_cancelled() {
            return Vec::new();
        }

        let state_path = self.config.data_dir.join("ssl-state.json");
        let mut state = match load_state(&state_path) {
            Ok(Some(state)) => state,
            Ok(None) => SslStateFile::empty(),
            Err(err) => {
                tracing::warn!(error = %err, "failed to load SSL state; starting from empty state");
                SslStateFile::empty()
            }
        };

        let mut errors = Vec::new();
        for target in &self.targets {
            if cancel.is_cancelled() {
                break;
            }
            if let Err((_context, message)) = self
                .ensure_target(target, &mut state, &state_path, cancel)
                .await
            {
                tracing::error!(
                    certificate = %target.id,
                    challenge = %target.challenge.method(),
                    dns_provider = %challenge_dns_provider(target),
                    deploy_driver = deploy_driver_name(&target.deploy),
                    error = %message,
                    "SSL certificate processing failed"
                );
                errors.push(TargetError {
                    certificate: target.id.clone(),
                    message,
                });
            }
        }
        errors
    }

    async fn ensure_target(
        &self,
        target: &SslTarget,
        state: &mut SslStateFile,
        state_path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), (String, String)> {
        let deployer = self
            .deps
            .deploy_factory
            .create(target)
            .map_err(|err| stage_error("deployer", err))?;
        let prev_opt = state.certificates.get(&target.id).cloned();
        let now = self.deps.clock.now();

        if state_valid(target, prev_opt.as_ref(), now, self.config.renew_before) {
            let prev = prev_opt
                .as_ref()
                .expect("state_valid requires previous state");
            if deployer
                .validate(target, &prev.cert_identifier)
                .await
                .is_ok()
            {
                let other_ids = other_cert_ids(state, &target.id);
                deployer
                    .sync(
                        target,
                        &prev.cert_identifier,
                        prev.previous_cert_identifier.as_deref(),
                        &other_ids,
                    )
                    .await
                    .map_err(|err| stage_error("sync certificate", err))?;
                if prev
                    .previous_cert_identifier
                    .as_deref()
                    .is_some_and(|previous| !previous.is_empty())
                {
                    let mut updated = prev.clone();
                    updated.previous_cert_identifier = None;
                    state.certificates.insert(target.id.clone(), updated);
                    save_state(state_path, state).map_err(|err| stage_error("save state", err))?;
                }
                return Ok(());
            }
        }

        let (issued, dns_provider) = match &target.challenge {
            CertificateChallenge::Dns01 { zone, dns } => {
                let provider = self
                    .deps
                    .dns_factory
                    .create(target)
                    .map_err(|err| stage_error("dns provider", err))?;
                let issued = self
                    .deps
                    .issuer
                    .issue(
                        IssueChallenge::Dns01 {
                            dns: provider.as_ref(),
                            zone: zone.as_str(),
                            ttl: dns.ttl,
                        },
                        &target.domains,
                        cancel,
                    )
                    .await
                    .map_err(|err| stage_error("issue certificate", err))?;
                (issued, dns.provider.as_str())
            }
            CertificateChallenge::Http01 => {
                let issued = self
                    .deps
                    .issuer
                    .issue(IssueChallenge::Http01, &target.domains, cancel)
                    .await
                    .map_err(|err| stage_error("issue certificate", err))?;
                (issued, "-")
            }
            CertificateChallenge::TlsAlpn01 => {
                let issued = self
                    .deps
                    .issuer
                    .issue(IssueChallenge::TlsAlpn01, &target.domains, cancel)
                    .await
                    .map_err(|err| stage_error("issue certificate", err))?;
                (issued, "-")
            }
        };
        let new_id = deployer
            .provision(target, &issued)
            .await
            .map_err(|err| stage_error("provision certificate", err))?;

        let driver = deploy_driver_name(&target.deploy);
        let new_previous = previous_for_new(target, prev_opt.as_ref(), &new_id);
        let new_state = SslCertState {
            domains: target.domains.clone(),
            cert_identifier: new_id.clone(),
            previous_cert_identifier: new_previous.clone(),
            not_after: issued.not_after,
            issued_at: issued.issued_at,
            deploy_driver: Some(driver.to_string()),
            deploy_region: deploy_region(&target.deploy).map(str::to_string),
        };
        state.certificates.insert(target.id.clone(), new_state);
        save_state(state_path, state).map_err(|err| stage_error("save state", err))?;

        let not_after = issued
            .not_after
            .format(&Rfc3339)
            .unwrap_or_else(|_| issued.not_after.unix_timestamp().to_string());
        let domains = target.domains.join(",");
        tracing::info!(
            certificate = %target.id,
            challenge = %target.challenge.method(),
            dns_provider = %dns_provider,
            deploy_driver = %driver,
            domains = %domains,
            cert_identifier = %new_id,
            not_after = %not_after,
            "SSL certificate updated"
        );

        let other_ids = other_cert_ids(state, &target.id);
        deployer
            .sync(target, &new_id, new_previous.as_deref(), &other_ids)
            .await
            .map_err(|err| stage_error("sync certificate", err))?;
        if new_previous
            .as_deref()
            .is_some_and(|previous| !previous.is_empty())
        {
            if let Some(entry) = state.certificates.get_mut(&target.id) {
                entry.previous_cert_identifier = None;
            }
            save_state(state_path, state).map_err(|err| stage_error("save state", err))?;
        }
        Ok(())
    }

    pub async fn run(self, cancel: CancellationToken) {
        loop {
            let errors = self.ensure(&cancel).await;
            if !errors.is_empty() {
                tracing::error!("SSL certificate check failed");
            }
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tokio::time::sleep(self.config.check_interval) => {}
            }
        }
    }
}

fn stage_error(context: &str, err: SslError) -> (String, String) {
    (context.to_string(), format!("{context}: {err}"))
}

fn is_default_alb(deploy: &DeployConfig) -> bool {
    matches!(deploy, DeployConfig::AliyunAlb { default: true, .. })
}

fn challenge_dns_provider(target: &SslTarget) -> &str {
    match &target.challenge {
        CertificateChallenge::Dns01 { dns, .. } => dns.provider.as_str(),
        CertificateChallenge::Http01 | CertificateChallenge::TlsAlpn01 => "-",
    }
}

fn deploy_driver_name(deploy: &DeployConfig) -> &'static str {
    match deploy {
        DeployConfig::AliyunAlb { .. } => "aliyun-alb",
        DeployConfig::Local => "local",
    }
}

fn deploy_region(deploy: &DeployConfig) -> Option<&str> {
    match deploy {
        DeployConfig::AliyunAlb { region, .. } => Some(region.as_str()),
        DeployConfig::Local => None,
    }
}

fn state_valid(
    target: &SslTarget,
    prev: Option<&SslCertState>,
    now: OffsetDateTime,
    renew_before: Duration,
) -> bool {
    let Some(prev) = prev else {
        return false;
    };
    if prev.cert_identifier.trim().is_empty() {
        return false;
    }
    if prev.domains != target.domains {
        return false;
    }
    let driver = deploy_driver_name(&target.deploy);
    if let Some(stored) = prev
        .deploy_driver
        .as_deref()
        .filter(|stored| !stored.trim().is_empty())
        && stored != driver
    {
        return false;
    }
    if let DeployConfig::AliyunAlb { region, .. } = &target.deploy {
        if prev.cert_identifier.starts_with("local:") {
            return false;
        }
        if let Some(stored) = prev
            .deploy_region
            .as_deref()
            .filter(|stored| !stored.trim().is_empty())
            && stored != region
        {
            return false;
        }
    }
    let threshold = now + renew_before;
    prev.not_after > threshold
}

fn previous_for_new(
    target: &SslTarget,
    prev: Option<&SslCertState>,
    new_id: &str,
) -> Option<String> {
    if !matches!(
        &target.deploy,
        DeployConfig::AliyunAlb { default: false, .. }
    ) {
        return None;
    }
    let prev = prev?;
    if prev.cert_identifier.trim().is_empty() || prev.cert_identifier == new_id {
        return None;
    }
    Some(prev.cert_identifier.clone())
}

fn other_cert_ids(state: &SslStateFile, current_id: &str) -> BTreeSet<String> {
    state
        .certificates
        .iter()
        .filter(|(id, _)| id.as_str() != current_id)
        .filter_map(|(_, cert)| {
            if cert.cert_identifier.trim().is_empty() {
                None
            } else {
                Some(cert.cert_identifier.clone())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration as StdDuration;

    use async_trait::async_trait;
    use tessera_config::{CertificateChallenge, DeployConfig, DnsConfig};
    use time::format_description::well_known::Rfc3339;
    use time::{Duration as TimeDuration, OffsetDateTime};
    use tokio::sync::Semaphore;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::SslError;
    use crate::acme::{CertificateIssuer, IssueChallenge};
    use crate::deploy::{CertificateDeployer, DeployerFactory, IssuedCertificate};
    use crate::dns::{DnsProvider, DnsProviderFactory};
    use crate::state::{SslCertState, SslStateFile, load_state, save_state};

    type Events = Arc<Mutex<Vec<String>>>;

    struct FixedClock {
        now: OffsetDateTime,
    }

    impl Clock for FixedClock {
        fn now(&self) -> OffsetDateTime {
            self.now
        }
    }

    #[derive(Clone)]
    struct IssuedSpec {
        not_after: OffsetDateTime,
        issued_at: OffsetDateTime,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum IssuedVia {
        Dns01 { zone: String, ttl: u32 },
        Http01,
        TlsAlpn01,
    }

    struct IssueCall {
        via: IssuedVia,
        domains: Vec<String>,
    }

    struct FakeIssuer {
        spec: Mutex<IssuedSpec>,
        calls: Mutex<Vec<IssueCall>>,
        fail_zones: Mutex<HashMap<String, String>>,
        events: Events,
    }

    #[async_trait]
    impl CertificateIssuer for FakeIssuer {
        async fn issue(
            &self,
            challenge: IssueChallenge<'_>,
            domains: &[String],
            _cancel: &CancellationToken,
        ) -> Result<IssuedCertificate, SslError> {
            let via = match challenge {
                IssueChallenge::Dns01 { zone, ttl, .. } => {
                    self.events
                        .lock()
                        .expect("events lock")
                        .push(format!("issue:{zone}"));
                    IssuedVia::Dns01 {
                        zone: zone.to_string(),
                        ttl,
                    }
                }
                IssueChallenge::Http01 => {
                    self.events
                        .lock()
                        .expect("events lock")
                        .push("issue:http-01".to_string());
                    IssuedVia::Http01
                }
                IssueChallenge::TlsAlpn01 => {
                    self.events
                        .lock()
                        .expect("events lock")
                        .push("issue:tls-alpn-01".to_string());
                    IssuedVia::TlsAlpn01
                }
            };
            self.calls
                .lock()
                .expect("issuer calls lock")
                .push(IssueCall {
                    via: via.clone(),
                    domains: domains.to_vec(),
                });
            if let IssuedVia::Dns01 { zone, .. } = &via
                && let Some(message) = self.fail_zones.lock().expect("fail zones lock").get(zone)
            {
                return Err(SslError::Acme(message.clone()));
            }
            let spec = self.spec.lock().expect("issuer spec lock").clone();
            Ok(IssuedCertificate {
                cert_pem: "FAKE-CERT-PEM".to_string(),
                key_pem: "FAKE-KEY-PEM".to_string(),
                not_after: spec.not_after,
                issued_at: spec.issued_at,
            })
        }
    }

    struct FakeDnsProvider;

    #[async_trait]
    impl DnsProvider for FakeDnsProvider {
        async fn add_txt(
            &self,
            _zone: &str,
            _rr: &str,
            _value: &str,
            _ttl: u32,
        ) -> Result<String, SslError> {
            Err(SslError::Dns(
                "unexpected add_txt in manager test".to_string(),
            ))
        }

        async fn delete_record(&self, _zone: &str, _record_id: &str) -> Result<(), SslError> {
            Ok(())
        }

        async fn authoritative_servers(&self, _zone: &str) -> Result<Vec<String>, SslError> {
            Err(SslError::Dns(
                "unexpected authoritative_servers in manager test".to_string(),
            ))
        }
    }

    struct FakeDnsFactory {
        calls: AtomicUsize,
        fail_ids: Mutex<HashMap<String, String>>,
    }

    impl DnsProviderFactory for FakeDnsFactory {
        fn create(&self, target: &SslTarget) -> Result<Arc<dyn DnsProvider>, SslError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(message) = self
                .fail_ids
                .lock()
                .expect("dns fail ids lock")
                .get(&target.id)
            {
                return Err(SslError::Dns(message.clone()));
            }
            Ok(Arc::new(FakeDnsProvider))
        }
    }

    #[derive(Clone)]
    struct FakeBehavior {
        validate_error: Option<String>,
        provision_error: Option<String>,
        provision_id: String,
        sync_results: VecDeque<Result<(), String>>,
        block_validate: bool,
    }

    impl Default for FakeBehavior {
        fn default() -> Self {
            Self {
                validate_error: None,
                provision_error: None,
                provision_id: "cert-new".to_string(),
                sync_results: VecDeque::new(),
                block_validate: false,
            }
        }
    }

    struct SyncCall {
        target_id: String,
        cert_id: String,
        previous: Option<String>,
        other_ids: BTreeSet<String>,
        state_snapshot: Option<SslStateFile>,
    }

    struct FakeDeployWorld {
        behaviors: Mutex<HashMap<String, FakeBehavior>>,
        validate_calls: Mutex<Vec<(String, String)>>,
        provision_calls: Mutex<Vec<String>>,
        sync_calls: Mutex<Vec<SyncCall>>,
        events: Events,
        state_dir: Option<PathBuf>,
        block_gate: Mutex<Option<Arc<Semaphore>>>,
        activity: Arc<Semaphore>,
    }

    impl FakeDeployWorld {
        fn set_behavior(&self, target_id: &str, behavior: FakeBehavior) {
            self.behaviors
                .lock()
                .expect("behaviors lock")
                .insert(target_id.to_string(), behavior);
        }

        fn set_block_gate(&self, gate: Arc<Semaphore>) {
            *self.block_gate.lock().expect("block gate lock") = Some(gate);
        }

        fn activity(&self) -> Arc<Semaphore> {
            self.activity.clone()
        }

        fn record(&self, event: String) {
            self.events.lock().expect("events lock").push(event);
            self.activity.add_permits(1);
        }

        fn snapshot_state(&self) -> Option<SslStateFile> {
            let dir = self.state_dir.as_ref()?;
            load_state(&dir.join("ssl-state.json")).ok().flatten()
        }
    }

    struct FakeDeployer {
        id: String,
        world: Arc<FakeDeployWorld>,
    }

    #[async_trait]
    impl CertificateDeployer for FakeDeployer {
        async fn provision(
            &self,
            _target: &SslTarget,
            _issued: &IssuedCertificate,
        ) -> Result<String, SslError> {
            self.world.record(format!("provision:{}", self.id));
            self.world
                .provision_calls
                .lock()
                .expect("provision calls lock")
                .push(self.id.clone());
            let behavior = self
                .world
                .behaviors
                .lock()
                .expect("behaviors lock")
                .get(&self.id)
                .cloned()
                .unwrap_or_default();
            if let Some(message) = behavior.provision_error {
                Err(SslError::Deploy(message))
            } else {
                Ok(behavior.provision_id)
            }
        }

        async fn validate(&self, _target: &SslTarget, cert_id: &str) -> Result<(), SslError> {
            self.world.record(format!("validate:{}", self.id));
            self.world
                .validate_calls
                .lock()
                .expect("validate calls lock")
                .push((self.id.clone(), cert_id.to_string()));
            let behavior = self
                .world
                .behaviors
                .lock()
                .expect("behaviors lock")
                .get(&self.id)
                .cloned()
                .unwrap_or_default();
            if behavior.block_validate {
                let gate = self
                    .world
                    .block_gate
                    .lock()
                    .expect("block gate lock")
                    .clone();
                if let Some(gate) = gate {
                    let permit = gate.acquire().await.expect("block gate open");
                    permit.forget();
                }
            }
            match behavior.validate_error {
                Some(message) => Err(SslError::Deploy(message)),
                None => Ok(()),
            }
        }

        async fn sync(
            &self,
            _target: &SslTarget,
            cert_id: &str,
            previous_id: Option<&str>,
            other_cert_ids: &BTreeSet<String>,
        ) -> Result<(), SslError> {
            self.world.record(format!("sync:{}", self.id));
            let snapshot = self.world.snapshot_state();
            self.world
                .sync_calls
                .lock()
                .expect("sync calls lock")
                .push(SyncCall {
                    target_id: self.id.clone(),
                    cert_id: cert_id.to_string(),
                    previous: previous_id.map(str::to_string),
                    other_ids: other_cert_ids.clone(),
                    state_snapshot: snapshot,
                });
            let mut behaviors = self.world.behaviors.lock().expect("behaviors lock");
            if let Some(behavior) = behaviors.get_mut(&self.id)
                && let Some(result) = behavior.sync_results.pop_front()
            {
                return match result {
                    Ok(()) => Ok(()),
                    Err(message) => Err(SslError::Deploy(message)),
                };
            }
            Ok(())
        }
    }

    struct FakeDeployerFactory {
        world: Arc<FakeDeployWorld>,
        errors: Mutex<HashMap<String, String>>,
    }

    impl DeployerFactory for FakeDeployerFactory {
        fn create(&self, target: &SslTarget) -> Result<Arc<dyn CertificateDeployer>, SslError> {
            if let Some(message) = self
                .errors
                .lock()
                .expect("deploy errors lock")
                .get(&target.id)
            {
                return Err(SslError::Deploy(message.clone()));
            }
            Ok(Arc::new(FakeDeployer {
                id: target.id.clone(),
                world: self.world.clone(),
            }))
        }
    }

    struct TestEnv {
        dir: tempfile::TempDir,
        now: OffsetDateTime,
        issuer: Arc<FakeIssuer>,
        dns_factory: Arc<FakeDnsFactory>,
        world: Arc<FakeDeployWorld>,
        deploy_factory: Arc<FakeDeployerFactory>,
    }

    impl TestEnv {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let now =
                OffsetDateTime::parse("2026-12-28T00:00:00Z", &Rfc3339).expect("fixed timestamp");
            let events: Events = Arc::new(Mutex::new(Vec::new()));
            let issuer = Arc::new(FakeIssuer {
                spec: Mutex::new(IssuedSpec {
                    not_after: now + TimeDuration::days(90),
                    issued_at: now,
                }),
                calls: Mutex::new(Vec::new()),
                fail_zones: Mutex::new(HashMap::new()),
                events: events.clone(),
            });
            let dns_factory = Arc::new(FakeDnsFactory {
                calls: AtomicUsize::new(0),
                fail_ids: Mutex::new(HashMap::new()),
            });
            let world = Arc::new(FakeDeployWorld {
                behaviors: Mutex::new(HashMap::new()),
                validate_calls: Mutex::new(Vec::new()),
                provision_calls: Mutex::new(Vec::new()),
                sync_calls: Mutex::new(Vec::new()),
                events,
                state_dir: Some(dir.path().join("data")),
                block_gate: Mutex::new(None),
                activity: Arc::new(Semaphore::new(0)),
            });
            let deploy_factory = Arc::new(FakeDeployerFactory {
                world: world.clone(),
                errors: Mutex::new(HashMap::new()),
            });
            Self {
                dir,
                now,
                issuer,
                dns_factory,
                world,
                deploy_factory,
            }
        }

        fn config(&self) -> SslManagerConfig {
            SslManagerConfig::new(self.dir.path().join("data"), None, None)
        }

        fn manager(&self, targets: Vec<SslTarget>) -> SslManager {
            let deps = ManagerDeps {
                issuer: self.issuer.clone() as Arc<dyn CertificateIssuer>,
                dns_factory: self.dns_factory.clone() as Arc<dyn DnsProviderFactory>,
                deploy_factory: self.deploy_factory.clone() as Arc<dyn DeployerFactory>,
                clock: Arc::new(FixedClock { now: self.now }) as Arc<dyn Clock>,
            };
            with_deps(self.config(), targets, deps)
        }

        fn state_path(&self) -> PathBuf {
            self.dir.path().join("data").join("ssl-state.json")
        }

        fn save_state(&self, state: &SslStateFile) {
            save_state(&self.state_path(), state).expect("save state");
        }

        fn load_state(&self) -> Option<SslStateFile> {
            load_state(&self.state_path()).expect("load state")
        }

        fn set_behavior(&self, target_id: &str, behavior: FakeBehavior) {
            self.world.set_behavior(target_id, behavior);
        }
    }

    fn make_target(id: &str, zone: &str, default_alb: Option<bool>, region: &str) -> SslTarget {
        let (site_id, name) = id.split_once('/').expect("target id has slash");
        let deploy = match default_alb {
            Some(default) => DeployConfig::AliyunAlb {
                listener_id: "lsn-1".to_string(),
                region: region.to_string(),
                default,
                access_key_id: "alb-ak".to_string(),
                access_key_secret: "alb-super-secret".to_string(),
            },
            None => DeployConfig::Local,
        };
        SslTarget {
            id: id.to_string(),
            site_id: site_id.to_string(),
            name: name.to_string(),
            domains: vec![zone.to_string(), format!("www.{zone}")],
            challenge: CertificateChallenge::Dns01 {
                zone: zone.to_string(),
                dns: DnsConfig {
                    provider: "aliyun".to_string(),
                    access_key_id: "dns-ak".to_string(),
                    access_key_secret: "dns-super-secret-access".to_string(),
                    secret_id: "dns-id".to_string(),
                    secret_key: "dns-super-secret-key".to_string(),
                    endpoint: None,
                    ttl: 300,
                },
            },
            deploy,
        }
    }

    fn make_http01_target(id: &str, zone: &str) -> SslTarget {
        let (site_id, name) = id.split_once('/').expect("target id has slash");
        SslTarget {
            id: id.to_string(),
            site_id: site_id.to_string(),
            name: name.to_string(),
            domains: vec![zone.to_string(), format!("www.{zone}")],
            challenge: CertificateChallenge::Http01,
            deploy: DeployConfig::Local,
        }
    }

    fn make_tls_alpn01_target(id: &str, zone: &str) -> SslTarget {
        let (site_id, name) = id.split_once('/').expect("target id has slash");
        SslTarget {
            id: id.to_string(),
            site_id: site_id.to_string(),
            name: name.to_string(),
            domains: vec![zone.to_string(), format!("www.{zone}")],
            challenge: CertificateChallenge::TlsAlpn01,
            deploy: DeployConfig::Local,
        }
    }

    fn cert_state_for(
        target: &SslTarget,
        cert_identifier: &str,
        not_after: OffsetDateTime,
    ) -> SslCertState {
        let (deploy_driver, deploy_region) = match &target.deploy {
            DeployConfig::AliyunAlb { region, .. } => {
                (Some("aliyun-alb".to_string()), Some(region.clone()))
            }
            DeployConfig::Local => (Some("local".to_string()), None),
        };
        SslCertState {
            domains: target.domains.clone(),
            cert_identifier: cert_identifier.to_string(),
            previous_cert_identifier: None,
            not_after,
            issued_at: OffsetDateTime::parse("2026-12-01T00:00:00Z", &Rfc3339)
                .expect("fixed issued_at"),
            deploy_driver,
            deploy_region,
        }
    }

    fn state_with(target: &SslTarget, cert: SslCertState) -> SslStateFile {
        let mut state = SslStateFile::empty();
        state.certificates.insert(target.id.clone(), cert);
        state
    }

    #[test]
    fn manager_config_new_uses_spec_defaults() {
        let cfg = SslManagerConfig::new(
            PathBuf::from("/tmp/data"),
            Some("ops@example.com".to_string()),
            Some("https://acme.example/directory".to_string()),
        );
        assert_eq!(cfg.data_dir, PathBuf::from("/tmp/data"));
        assert_eq!(cfg.acme_email.as_deref(), Some("ops@example.com"));
        assert_eq!(
            cfg.acme_directory.as_deref(),
            Some("https://acme.example/directory")
        );
        assert_eq!(cfg.renew_before, DEFAULT_RENEW_BEFORE);
        assert_eq!(cfg.check_interval, DEFAULT_CHECK_INTERVAL);
        assert_eq!(
            DEFAULT_RENEW_BEFORE,
            StdDuration::from_secs(30 * 24 * 60 * 60)
        );
        assert_eq!(DEFAULT_CHECK_INTERVAL, StdDuration::from_secs(12 * 60 * 60));
    }

    #[test]
    fn manager_config_carries_http01_challenge_store() {
        let store = Arc::new(Http01ChallengeStore::new());
        let cfg = SslManagerConfig::new(PathBuf::from("/tmp/data"), None, None)
            .with_http01_challenges(store.clone());
        assert!(Arc::ptr_eq(&cfg.http01_challenges, &store));
    }

    #[test]
    fn manager_config_carries_tls_alpn01_challenge_store() {
        let store = Arc::new(crate::TlsAlpn01ChallengeStore::new());
        let cfg = SslManagerConfig::new(PathBuf::from("/tmp/data"), None, None)
            .with_tls_alpn01_challenges(store.clone());
        assert!(Arc::ptr_eq(&cfg.tls_alpn01_challenges, &store));
    }

    #[tokio::test]
    async fn valid_state_only_syncs_and_clears_previous() {
        let env = TestEnv::new();
        let target = make_target("site/cert", "example.com", Some(false), "cn-hangzhou");
        let mut cert = cert_state_for(&target, "cert-valid", env.now + TimeDuration::days(60));
        cert.previous_cert_identifier = Some("cert-prev".to_string());
        env.save_state(&state_with(&target, cert));

        let manager = env.manager(vec![target.clone()]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");

        assert!(env.issuer.calls.lock().expect("issuer calls").is_empty());
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
        assert!(
            env.world
                .provision_calls
                .lock()
                .expect("provision calls")
                .is_empty()
        );
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .as_slice(),
            &[("site/cert".to_string(), "cert-valid".to_string())]
        );

        let syncs = env.world.sync_calls.lock().expect("sync calls");
        assert_eq!(syncs.len(), 1);
        assert_eq!(syncs[0].target_id, "site/cert");
        assert_eq!(syncs[0].cert_id, "cert-valid");
        assert_eq!(syncs[0].previous.as_deref(), Some("cert-prev"));
        assert!(syncs[0].other_ids.is_empty());
        drop(syncs);

        let state = env.load_state().expect("state");
        let persisted = &state.certificates["site/cert"];
        assert_eq!(persisted.cert_identifier, "cert-valid");
        assert_eq!(persisted.previous_cert_identifier, None);
    }

    #[tokio::test]
    async fn http01_target_skips_dns_factory_and_issues() {
        let env = TestEnv::new();
        let target = make_http01_target("site/cert", "example.com");
        let manager = env.manager(vec![target.clone()]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
        let issue_calls = env.issuer.calls.lock().expect("issuer calls");
        assert_eq!(issue_calls.len(), 1);
        assert_eq!(issue_calls[0].via, IssuedVia::Http01);
        assert_eq!(issue_calls[0].domains, target.domains);
        drop(issue_calls);
        assert_eq!(
            env.world
                .provision_calls
                .lock()
                .expect("provision calls")
                .as_slice(),
            &["site/cert".to_string()]
        );
        let state = env.load_state().expect("state");
        assert_eq!(state.certificates["site/cert"].cert_identifier, "cert-new");
    }

    #[tokio::test]
    async fn valid_state_under_http01_only_syncs() {
        let env = TestEnv::new();
        let target = make_http01_target("site/cert", "example.com");
        let cert = cert_state_for(&target, "cert-valid", env.now + TimeDuration::days(60));
        env.save_state(&state_with(&target, cert));
        let manager = env.manager(vec![target.clone()]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert!(env.issuer.calls.lock().expect("issuer calls").is_empty());
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .as_slice(),
            &[("site/cert".to_string(), "cert-valid".to_string())]
        );
        assert_eq!(env.world.sync_calls.lock().expect("sync calls").len(), 1);
    }

    #[tokio::test]
    async fn tlsalpn01_target_skips_dns_factory_and_issues() {
        let env = TestEnv::new();
        let target = make_tls_alpn01_target("site/cert", "example.com");
        let manager = env.manager(vec![target.clone()]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
        let issue_calls = env.issuer.calls.lock().expect("issuer calls");
        assert_eq!(issue_calls.len(), 1);
        assert_eq!(issue_calls[0].via, IssuedVia::TlsAlpn01);
        assert_eq!(issue_calls[0].domains, target.domains);
        drop(issue_calls);
        assert_eq!(
            env.world
                .provision_calls
                .lock()
                .expect("provision calls")
                .as_slice(),
            &["site/cert".to_string()]
        );
        let state = env.load_state().expect("state");
        assert_eq!(state.certificates["site/cert"].cert_identifier, "cert-new");
    }

    #[tokio::test]
    async fn valid_state_under_tlsalpn01_only_syncs() {
        let env = TestEnv::new();
        let target = make_tls_alpn01_target("site/cert", "example.com");
        let cert = cert_state_for(&target, "cert-valid", env.now + TimeDuration::days(60));
        env.save_state(&state_with(&target, cert));
        let manager = env.manager(vec![target.clone()]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert!(env.issuer.calls.lock().expect("issuer calls").is_empty());
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .as_slice(),
            &[("site/cert".to_string(), "cert-valid".to_string())]
        );
        assert_eq!(env.world.sync_calls.lock().expect("sync calls").len(), 1);
    }

    #[tokio::test]
    async fn expiring_or_mismatched_state_issues_provisions_saves_then_syncs() {
        let cases = [
            "no-state",
            "expiring",
            "domains",
            "driver",
            "region",
            "local-prefix",
            "validate-error",
        ];
        for case in cases {
            let env = TestEnv::new();
            let target = make_target("site/cert", "example.com", Some(false), "cn-hangzhou");
            let mut old_id = "cert-old";
            let mut old_state: Option<SslStateFile> = None;
            match case {
                "no-state" => {}
                "expiring" => {
                    let cert = cert_state_for(&target, old_id, env.now + TimeDuration::days(30));
                    old_state = Some(state_with(&target, cert));
                }
                "domains" => {
                    let mut cert =
                        cert_state_for(&target, old_id, env.now + TimeDuration::days(60));
                    cert.domains = vec!["other.example.com".to_string()];
                    old_state = Some(state_with(&target, cert));
                }
                "driver" => {
                    let mut cert =
                        cert_state_for(&target, old_id, env.now + TimeDuration::days(60));
                    cert.deploy_driver = Some("local".to_string());
                    old_state = Some(state_with(&target, cert));
                }
                "region" => {
                    let mut cert =
                        cert_state_for(&target, old_id, env.now + TimeDuration::days(60));
                    cert.deploy_region = Some("cn-beijing".to_string());
                    old_state = Some(state_with(&target, cert));
                }
                "local-prefix" => {
                    old_id = "local:deadbeef";
                    let cert = cert_state_for(&target, old_id, env.now + TimeDuration::days(60));
                    old_state = Some(state_with(&target, cert));
                }
                "validate-error" => {
                    let cert = cert_state_for(&target, old_id, env.now + TimeDuration::days(60));
                    old_state = Some(state_with(&target, cert));
                    env.set_behavior(
                        "site/cert",
                        FakeBehavior {
                            validate_error: Some("stored cert rejected".to_string()),
                            ..Default::default()
                        },
                    );
                }
                other => panic!("unknown case {other}"),
            }
            if let Some(state) = &old_state {
                env.save_state(state);
            }
            let expected_previous = old_state.as_ref().map(|_| old_id.to_string());

            let manager = env.manager(vec![target.clone()]);
            let errors = manager.ensure(&CancellationToken::new()).await;
            assert!(errors.is_empty(), "case {case}: {errors:?}");

            let issue_calls = env.issuer.calls.lock().expect("issuer calls");
            assert_eq!(issue_calls.len(), 1, "case {case}");
            assert_eq!(
                issue_calls[0].via,
                IssuedVia::Dns01 {
                    zone: "example.com".to_string(),
                    ttl: 300,
                },
                "case {case}"
            );
            assert_eq!(issue_calls[0].domains, target.domains, "case {case}");
            drop(issue_calls);

            assert_eq!(
                env.world
                    .provision_calls
                    .lock()
                    .expect("provision calls")
                    .as_slice(),
                &["site/cert".to_string()],
                "case {case}"
            );
            let expected_validates = if case == "validate-error" { 1 } else { 0 };
            assert_eq!(
                env.world
                    .validate_calls
                    .lock()
                    .expect("validate calls")
                    .len(),
                expected_validates,
                "case {case}"
            );

            let syncs = env.world.sync_calls.lock().expect("sync calls");
            assert_eq!(syncs.len(), 1, "case {case}");
            assert_eq!(syncs[0].cert_id, "cert-new", "case {case}");
            assert_eq!(syncs[0].previous, expected_previous, "case {case}");
            let snapshot = syncs[0]
                .state_snapshot
                .as_ref()
                .expect("state saved before sync");
            let snapshot_cert = &snapshot.certificates["site/cert"];
            assert_eq!(snapshot_cert.cert_identifier, "cert-new", "case {case}");
            assert_eq!(
                snapshot_cert.previous_cert_identifier, expected_previous,
                "case {case}"
            );
            drop(syncs);

            let state = env.load_state().expect("state");
            let persisted = &state.certificates["site/cert"];
            assert_eq!(persisted.cert_identifier, "cert-new", "case {case}");
            assert_eq!(persisted.domains, target.domains, "case {case}");
            assert_eq!(
                persisted.not_after,
                env.now + TimeDuration::days(90),
                "case {case}"
            );
            assert_eq!(persisted.issued_at, env.now, "case {case}");
            assert_eq!(
                persisted.deploy_driver.as_deref(),
                Some("aliyun-alb"),
                "case {case}"
            );
            assert_eq!(
                persisted.deploy_region.as_deref(),
                Some("cn-hangzhou"),
                "case {case}"
            );
            assert_eq!(persisted.previous_cert_identifier, None, "case {case}");
        }
    }

    #[tokio::test]
    async fn provision_failure_preserves_old_state_and_dns_errors_isolated() {
        let env = TestEnv::new();
        let target = make_target("site/cert", "example.com", Some(false), "cn-hangzhou");
        let old_state = state_with(
            &target,
            cert_state_for(&target, "cert-old", env.now + TimeDuration::days(5)),
        );
        env.save_state(&old_state);
        env.set_behavior(
            "site/cert",
            FakeBehavior {
                provision_error: Some("upload denied".to_string()),
                ..Default::default()
            },
        );
        let manager = env.manager(vec![target]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].certificate, "site/cert");
        assert!(
            errors[0].message.starts_with("provision certificate:"),
            "unexpected message: {}",
            errors[0].message
        );
        assert!(errors[0].message.contains("upload denied"));
        assert_eq!(env.load_state().as_ref(), Some(&old_state));
        assert!(env.world.sync_calls.lock().expect("sync calls").is_empty());

        let env = TestEnv::new();
        let t1 = make_target("site/t1", "t1.example.com", Some(false), "cn-hangzhou");
        let t2 = make_target("site/t2", "t2.example.com", None, "cn-hangzhou");
        let t3 = make_target("site/t3", "t3.example.com", None, "cn-hangzhou");
        let t4 = make_target("site/t4", "t4.example.com", None, "cn-hangzhou");
        let t5 = make_target("site/t5", "t5.example.com", None, "cn-hangzhou");
        env.set_behavior(
            "site/t1",
            FakeBehavior {
                provision_error: Some("prov boom".to_string()),
                ..Default::default()
            },
        );
        env.dns_factory
            .fail_ids
            .lock()
            .expect("dns fail ids")
            .insert("site/t2".to_string(), "dns boom".to_string());
        env.issuer
            .fail_zones
            .lock()
            .expect("issuer fail zones")
            .insert("t3.example.com".to_string(), "acme boom".to_string());
        env.deploy_factory
            .errors
            .lock()
            .expect("deploy errors")
            .insert("site/t5".to_string(), "deployer boom".to_string());

        let manager = env.manager(vec![t1, t2, t3, t4.clone(), t5]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert_eq!(errors.len(), 4);
        let by_cert: BTreeMap<&str, &str> = errors
            .iter()
            .map(|error| (error.certificate.as_str(), error.message.as_str()))
            .collect();
        assert!(
            by_cert["site/t1"].starts_with("provision certificate:")
                && by_cert["site/t1"].contains("prov boom"),
            "{}",
            by_cert["site/t1"]
        );
        assert!(
            by_cert["site/t2"].starts_with("dns provider:")
                && by_cert["site/t2"].contains("dns boom"),
            "{}",
            by_cert["site/t2"]
        );
        assert!(
            by_cert["site/t3"].starts_with("issue certificate:")
                && by_cert["site/t3"].contains("acme boom"),
            "{}",
            by_cert["site/t3"]
        );
        assert!(
            by_cert["site/t5"].starts_with("deployer:")
                && by_cert["site/t5"].contains("deployer boom"),
            "{}",
            by_cert["site/t5"]
        );
        for error in &errors {
            assert!(!error.message.contains("super-secret"));
            assert!(!error.message.contains("dns-super-secret"));
        }

        let state = env.load_state().expect("state");
        assert!(state.certificates.contains_key("site/t4"));
        assert!(!state.certificates.contains_key("site/t1"));
        assert!(!state.certificates.contains_key("site/t2"));
        assert!(!state.certificates.contains_key("site/t3"));
        assert!(!state.certificates.contains_key("site/t5"));
        let syncs = env.world.sync_calls.lock().expect("sync calls");
        assert_eq!(syncs.len(), 1);
        assert_eq!(syncs[0].target_id, "site/t4");
    }

    #[tokio::test]
    async fn sync_failure_keeps_new_state_and_next_cycle_retries_without_issue() {
        let env = TestEnv::new();
        let target = make_target("site/cert", "example.com", Some(false), "cn-hangzhou");
        env.save_state(&state_with(
            &target,
            cert_state_for(&target, "cert-old", env.now + TimeDuration::days(1)),
        ));
        env.set_behavior(
            "site/cert",
            FakeBehavior {
                sync_results: VecDeque::from([Err("sync boom".to_string())]),
                ..Default::default()
            },
        );
        let manager = env.manager(vec![target]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].message.starts_with("sync certificate:")
                && errors[0].message.contains("sync boom"),
            "{}",
            errors[0].message
        );

        let state = env.load_state().expect("state");
        let persisted = &state.certificates["site/cert"];
        assert_eq!(persisted.cert_identifier, "cert-new");
        assert_eq!(
            persisted.previous_cert_identifier.as_deref(),
            Some("cert-old")
        );
        assert_eq!(env.issuer.calls.lock().expect("issuer calls").len(), 1);
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            env.world.provision_calls.lock().expect("provision").len(),
            1
        );
        {
            let syncs = env.world.sync_calls.lock().expect("sync calls");
            assert_eq!(syncs.len(), 1);
            assert_eq!(syncs[0].cert_id, "cert-new");
            let snapshot = syncs[0]
                .state_snapshot
                .as_ref()
                .expect("state saved before sync");
            let snapshot_cert = &snapshot.certificates["site/cert"];
            assert_eq!(snapshot_cert.cert_identifier, "cert-new");
            assert_eq!(
                snapshot_cert.previous_cert_identifier.as_deref(),
                Some("cert-old")
            );
        }

        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "second cycle errors: {errors:?}");
        assert_eq!(env.issuer.calls.lock().expect("issuer calls").len(), 1);
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            env.world.provision_calls.lock().expect("provision").len(),
            1
        );
        {
            let validates = env.world.validate_calls.lock().expect("validate calls");
            assert_eq!(
                validates.as_slice(),
                &[("site/cert".to_string(), "cert-new".to_string())]
            );
        }
        {
            let syncs = env.world.sync_calls.lock().expect("sync calls");
            assert_eq!(syncs.len(), 2);
            assert_eq!(syncs[1].cert_id, "cert-new");
            assert_eq!(syncs[1].previous.as_deref(), Some("cert-old"));
        }
        let state = env.load_state().expect("state");
        let persisted = &state.certificates["site/cert"];
        assert_eq!(persisted.cert_identifier, "cert-new");
        assert_eq!(persisted.previous_cert_identifier, None);
    }

    #[tokio::test]
    async fn previous_certificate_is_recorded_only_for_non_default_alb() {
        let cases = [
            ("non-default", Some(false), "cert-new", Some("cert-old")),
            ("default", Some(true), "cert-new", None),
            ("local", None, "cert-new", None),
            ("same-id", Some(false), "cert-old", None),
        ];
        for (name, default_alb, provision_id, expected) in cases {
            let env = TestEnv::new();
            let target = make_target("site/cert", "example.com", default_alb, "cn-hangzhou");
            env.save_state(&state_with(
                &target,
                cert_state_for(&target, "cert-old", env.now + TimeDuration::days(1)),
            ));
            env.set_behavior(
                "site/cert",
                FakeBehavior {
                    provision_id: provision_id.to_string(),
                    ..Default::default()
                },
            );
            let manager = env.manager(vec![target]);
            let errors = manager.ensure(&CancellationToken::new()).await;
            assert!(errors.is_empty(), "case {name}: {errors:?}");
            {
                let syncs = env.world.sync_calls.lock().expect("sync calls");
                assert_eq!(syncs.len(), 1, "case {name}");
                let snapshot = syncs[0]
                    .state_snapshot
                    .as_ref()
                    .expect("state saved before sync");
                let snapshot_cert = &snapshot.certificates["site/cert"];
                assert_eq!(snapshot_cert.cert_identifier, provision_id, "case {name}");
                assert_eq!(
                    snapshot_cert.previous_cert_identifier.as_deref(),
                    expected,
                    "case {name}"
                );
            }
            let state = env.load_state().expect("state");
            let persisted = &state.certificates["site/cert"];
            assert_eq!(persisted.cert_identifier, provision_id, "case {name}");
            assert_eq!(
                persisted.previous_cert_identifier, None,
                "case {name}: previous cleared after successful sync"
            );
        }
    }

    #[tokio::test]
    async fn default_targets_processed_before_others_and_other_cert_ids_exclude_current() {
        let env = TestEnv::new();
        let local = make_target("site/local", "local.example.com", None, "cn-hangzhou");
        let sni = make_target("site/sni", "sni.example.com", Some(false), "cn-hangzhou");
        let default = make_target(
            "site/default",
            "default.example.com",
            Some(true),
            "cn-hangzhou",
        );

        let mut state = SslStateFile::empty();
        for (target, cert_id) in [
            (&local, "cert-local"),
            (&sni, "cert-sni"),
            (&default, "cert-default"),
        ] {
            state.certificates.insert(
                target.id.clone(),
                cert_state_for(target, cert_id, env.now + TimeDuration::days(60)),
            );
        }
        let mut ghost = cert_state_for(&local, "", env.now + TimeDuration::days(60));
        ghost.domains = vec!["ghost.example.com".to_string()];
        state.certificates.insert("site/ghost".to_string(), ghost);
        env.save_state(&state);

        let manager = env.manager(vec![local.clone(), sni.clone(), default.clone()]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");

        let validate_ids: Vec<String> = env
            .world
            .validate_calls
            .lock()
            .expect("validate calls")
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        assert_eq!(
            validate_ids,
            vec![
                "site/default".to_string(),
                "site/local".to_string(),
                "site/sni".to_string()
            ]
        );

        let syncs = env.world.sync_calls.lock().expect("sync calls");
        assert_eq!(
            syncs
                .iter()
                .map(|call| call.target_id.as_str())
                .collect::<Vec<_>>(),
            vec!["site/default", "site/local", "site/sni"]
        );
        for call in syncs.iter() {
            let own_cert = state.certificates[&call.target_id].cert_identifier.clone();
            let expected: BTreeSet<String> = ["cert-local", "cert-sni", "cert-default"]
                .into_iter()
                .filter(|cert_id| *cert_id != own_cert)
                .map(str::to_string)
                .collect();
            assert_eq!(call.other_ids, expected, "target {}", call.target_id);
            assert!(!call.other_ids.contains(&own_cert));
            assert!(!call.other_ids.contains(""));
        }
        assert!(env.issuer.calls.lock().expect("issuer calls").is_empty());
    }

    #[tokio::test]
    async fn legacy_state_missing_driver_region_is_valid_for_alb() {
        let env = TestEnv::new();
        let target = make_target(
            "site/legacy",
            "legacy.example.com",
            Some(false),
            "cn-hangzhou",
        );
        let not_after = (env.now + TimeDuration::days(100))
            .format(&Rfc3339)
            .expect("format not_after");
        let legacy_json = format!(
            r#"{{
  "version": 2,
  "certificates": {{
    "site/legacy": {{
      "domains": ["legacy.example.com", "www.legacy.example.com"],
      "cert_identifier": "cert-legacy",
      "not_after": "{not_after}",
      "issued_at": "2026-12-01T00:00:00Z"
    }}
  }}
}}"#
        );
        let state_path = env.state_path();
        std::fs::create_dir_all(state_path.parent().expect("state parent"))
            .expect("create state dir");
        std::fs::write(&state_path, legacy_json).expect("write legacy state");

        let manager = env.manager(vec![target]);
        let errors = manager.ensure(&CancellationToken::new()).await;
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        assert!(env.issuer.calls.lock().expect("issuer calls").is_empty());
        assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
        assert!(
            env.world
                .provision_calls
                .lock()
                .expect("provision")
                .is_empty()
        );
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .as_slice(),
            &[("site/legacy".to_string(), "cert-legacy".to_string())]
        );
        let syncs = env.world.sync_calls.lock().expect("sync calls");
        assert_eq!(syncs.len(), 1);
        assert_eq!(syncs[0].cert_id, "cert-legacy");
        assert_eq!(syncs[0].previous, None);
        drop(syncs);

        let state = env.load_state().expect("state");
        let persisted = &state.certificates["site/legacy"];
        assert_eq!(persisted.cert_identifier, "cert-legacy");
        assert_eq!(persisted.deploy_driver, None);
        assert_eq!(persisted.deploy_region, None);
    }

    #[tokio::test]
    async fn ensure_is_serialized_and_honors_cancel_between_targets() {
        let env = TestEnv::new();
        let target = make_target("site/cert", "example.com", None, "cn-hangzhou");
        env.save_state(&state_with(
            &target,
            cert_state_for(&target, "cert-valid", env.now + TimeDuration::days(60)),
        ));
        let gate = Arc::new(Semaphore::new(0));
        env.world.set_block_gate(gate.clone());
        env.set_behavior(
            "site/cert",
            FakeBehavior {
                block_validate: true,
                ..Default::default()
            },
        );
        let manager = Arc::new(env.manager(vec![target]));
        let first_manager = manager.clone();
        let first_cancel = CancellationToken::new();
        let first = tokio::spawn(async move { first_manager.ensure(&first_cancel).await });
        let activity = env.world.activity();
        let permit = tokio::time::timeout(StdDuration::from_secs(2), activity.acquire())
            .await
            .expect("first validate started")
            .expect("activity open");
        permit.forget();

        let second_manager = manager.clone();
        let second_cancel = CancellationToken::new();
        let second = tokio::spawn(async move { second_manager.ensure(&second_cancel).await });
        tokio::time::sleep(StdDuration::from_millis(100)).await;
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .len(),
            1,
            "second ensure must wait for the first"
        );

        gate.add_permits(2);
        let first_errors = tokio::time::timeout(StdDuration::from_secs(2), first)
            .await
            .expect("first finished")
            .expect("first join");
        let second_errors = tokio::time::timeout(StdDuration::from_secs(2), second)
            .await
            .expect("second finished")
            .expect("second join");
        assert!(first_errors.is_empty());
        assert!(second_errors.is_empty());
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .len(),
            2
        );
        assert_eq!(env.world.sync_calls.lock().expect("sync calls").len(), 2);

        let env = TestEnv::new();
        let t1 = make_target("site/first", "first.example.com", None, "cn-hangzhou");
        let t2 = make_target("site/second", "second.example.com", None, "cn-hangzhou");
        let mut state = SslStateFile::empty();
        for target in [&t1, &t2] {
            state.certificates.insert(
                target.id.clone(),
                cert_state_for(target, "cert-valid", env.now + TimeDuration::days(60)),
            );
        }
        env.save_state(&state);
        let gate = Arc::new(Semaphore::new(0));
        env.world.set_block_gate(gate.clone());
        env.set_behavior(
            "site/first",
            FakeBehavior {
                block_validate: true,
                ..Default::default()
            },
        );
        let manager = Arc::new(env.manager(vec![t1.clone(), t2.clone()]));
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let task_manager = manager.clone();
        let task = tokio::spawn(async move { task_manager.ensure(&task_cancel).await });
        let activity = env.world.activity();
        let permit = tokio::time::timeout(StdDuration::from_secs(2), activity.acquire())
            .await
            .expect("first target started")
            .expect("activity open");
        permit.forget();
        cancel.cancel();
        gate.add_permits(1);
        let errors = tokio::time::timeout(StdDuration::from_secs(2), task)
            .await
            .expect("ensure returned")
            .expect("task join");
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
        let validate_ids: Vec<String> = env
            .world
            .validate_calls
            .lock()
            .expect("validate calls")
            .iter()
            .map(|(id, _)| id.clone())
            .collect();
        assert_eq!(validate_ids, vec!["site/first".to_string()]);
        {
            let syncs = env.world.sync_calls.lock().expect("sync calls");
            assert_eq!(syncs.len(), 1);
            assert_eq!(syncs[0].target_id, "site/first");
        }

        let cancelled_manager = env.manager(vec![t1]);
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let errors = cancelled_manager.ensure(&cancelled).await;
        assert!(errors.is_empty());
        assert_eq!(
            env.world
                .validate_calls
                .lock()
                .expect("validate calls")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn run_executes_immediately_and_stops_on_cancel() {
        let env = TestEnv::new();
        let target = make_target("site/cert", "example.com", None, "cn-hangzhou");
        env.save_state(&state_with(
            &target,
            cert_state_for(&target, "cert-valid", env.now + TimeDuration::days(60)),
        ));
        let manager = env.manager(vec![target]);
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let handle = tokio::spawn(async move {
            manager.run(task_cancel).await;
        });
        let activity = env.world.activity();
        let permit = tokio::time::timeout(StdDuration::from_secs(2), activity.acquire())
            .await
            .expect("run executed ensure immediately")
            .expect("activity open");
        permit.forget();
        cancel.cancel();
        tokio::time::timeout(StdDuration::from_secs(2), handle)
            .await
            .expect("run stops on cancel")
            .expect("run join");
        assert_eq!(env.world.sync_calls.lock().expect("sync calls").len(), 1);
    }
}
