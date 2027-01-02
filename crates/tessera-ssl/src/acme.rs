// Consumed by the ACME issuer and manager in later tasks; keep the module's
// crate-visible surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt as _, Full};
use instant_acme::{
    Account, AuthorizationStatus, BodyWrapper, BytesResponse, ChallengeType, Error as AcmeError,
    HttpClient, Identifier, Key, NewOrder, Order, OrderStatus, RetryPolicy,
};
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::{Http01ChallengeStore, TlsAlpn01ChallengeStore};
use crate::SslError;
use crate::deploy::IssuedCertificate;
use crate::dns::DnsProvider;
use crate::dns::txt::{SystemTxtLookup, TxtLookup, lookup_txt_from_servers};

pub(crate) const DEFAULT_ACME_DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";

const ACCOUNT_KEY_FILE: &str = "acme-account.key";
const ACCOUNT_KEY_PEM_BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
const ACCOUNT_KEY_PEM_END: &str = "-----END PRIVATE KEY-----";
const PEM_LINE_WIDTH: usize = 64;
const MAX_ERROR_SUMMARY_CHARS: usize = 200;
const CONCURRENT_READ_ATTEMPTS: usize = 20;
const CONCURRENT_READ_RETRY_DELAY: Duration = Duration::from_millis(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TxtRecord {
    pub rr: String,
    pub fqdn: String,
    pub value: String,
}

fn encode_account_key_pem(der: &[u8]) -> String {
    let encoded = BASE64_STANDARD.encode(der);
    let mut pem = String::with_capacity(encoded.len() + encoded.len() / PEM_LINE_WIDTH + 64);
    pem.push_str(ACCOUNT_KEY_PEM_BEGIN);
    pem.push('\n');
    for chunk in encoded.as_bytes().chunks(PEM_LINE_WIDTH) {
        // Base64 output is ASCII, so this conversion cannot fail.
        pem.push_str(std::str::from_utf8(chunk).expect("base64 output is ASCII"));
        pem.push('\n');
    }
    pem.push_str(ACCOUNT_KEY_PEM_END);
    pem.push('\n');
    pem
}

fn decode_account_key_pem(raw: &[u8]) -> Result<Vec<u8>, SslError> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| SslError::State("ACME account key is not valid UTF-8".to_string()))?;
    let body = text
        .trim()
        .strip_prefix(ACCOUNT_KEY_PEM_BEGIN)
        .and_then(|rest| rest.strip_suffix(ACCOUNT_KEY_PEM_END))
        .ok_or_else(|| {
            SslError::State("ACME account key must be a PKCS#8 PRIVATE KEY PEM".to_string())
        })?;
    let compact: String = body.chars().filter(|ch| !ch.is_whitespace()).collect();
    if compact.is_empty() {
        return Err(SslError::State("ACME account key PEM is empty".to_string()));
    }
    let der = BASE64_STANDARD
        .decode(compact.as_bytes())
        .map_err(|_| SslError::State("ACME account key PEM has invalid base64".to_string()))?;
    if der.is_empty() {
        return Err(SslError::State("ACME account key PEM is empty".to_string()));
    }
    Ok(der)
}

fn parse_account_key(der: Vec<u8>) -> Result<(Key, PrivateKeyDer<'static>), SslError> {
    let key = Key::from_pkcs8_der(PrivatePkcs8KeyDer::from(der.clone())).map_err(|_| {
        SslError::State("ACME account key is not a valid P-256 PKCS#8 key".to_string())
    })?;
    Ok((key, PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))))
}

fn read_account_key(path: &Path) -> Result<(Key, PrivateKeyDer<'static>), SslError> {
    let raw = fs::read(path).map_err(|err| {
        SslError::State(format!(
            "failed to read ACME account key {}: {err}",
            path.display()
        ))
    })?;
    let der = decode_account_key_pem(&raw)?;
    parse_account_key(der)
}

pub(crate) fn load_or_create_account_key(
    data_dir: &Path,
) -> Result<(Key, PrivateKeyDer<'static>), SslError> {
    let key_path = data_dir.join(ACCOUNT_KEY_FILE);
    match fs::read(&key_path) {
        Ok(raw) => {
            let der = decode_account_key_pem(&raw)?;
            parse_account_key(der)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => create_account_key(data_dir, &key_path),
        Err(err) => Err(SslError::State(format!(
            "failed to read ACME account key {}: {err}",
            key_path.display()
        ))),
    }
}

fn create_account_key(
    data_dir: &Path,
    key_path: &Path,
) -> Result<(Key, PrivateKeyDer<'static>), SslError> {
    if !data_dir.exists() {
        fs::create_dir_all(data_dir).map_err(|err| {
            SslError::State(format!(
                "failed to create data directory {}: {err}",
                data_dir.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(data_dir, fs::Permissions::from_mode(0o700)).map_err(|err| {
                SslError::State(format!(
                    "failed to set permissions on data directory {}: {err}",
                    data_dir.display()
                ))
            })?;
        }
    }

    let (key, pkcs8) = Key::generate_pkcs8()
        .map_err(|_| SslError::Acme("failed to generate ACME account key".to_string()))?;
    let der = pkcs8.secret_pkcs8_der().to_vec();
    let pem = encode_account_key_pem(&der);

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    match options.open(key_path) {
        Ok(mut file) => {
            let write_result = (|| -> std::io::Result<()> {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    file.set_permissions(fs::Permissions::from_mode(0o600))?;
                }
                file.write_all(pem.as_bytes())?;
                file.sync_all()?;
                Ok(())
            })();
            // Close before returning or removing so Windows can delete on failure.
            drop(file);
            if let Err(err) = write_result {
                // Never leave a partially written key behind.
                let _ = fs::remove_file(key_path);
                return Err(SslError::State(format!(
                    "failed to write ACME account key {}: {err}",
                    key_path.display()
                )));
            }
            Ok((key, PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(der))))
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            // Another process created the key concurrently; reuse its file.
            // Retry briefly in case the creator has not finished writing yet.
            let mut last_err = None;
            for attempt in 0..CONCURRENT_READ_ATTEMPTS {
                match read_account_key(key_path) {
                    Ok(result) => return Ok(result),
                    Err(err) => {
                        last_err = Some(err);
                        if attempt + 1 < CONCURRENT_READ_ATTEMPTS {
                            std::thread::sleep(CONCURRENT_READ_RETRY_DELAY);
                        }
                    }
                }
            }
            Err(last_err
                .unwrap_or_else(|| SslError::State("failed to read ACME account key".to_string())))
        }
        Err(err) => Err(SslError::State(format!(
            "failed to create ACME account key {}: {err}",
            key_path.display()
        ))),
    }
}

fn normalize_domain(value: &str) -> String {
    value.trim().trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) fn challenge_record(zone: &str, identifier: &str) -> Result<(String, String), SslError> {
    let zone = normalize_domain(zone);
    if zone.is_empty() {
        return Err(SslError::Acme("challenge zone is empty".to_string()));
    }
    let raw_identifier = normalize_domain(identifier);
    if raw_identifier.is_empty() {
        return Err(SslError::Acme("challenge identifier is empty".to_string()));
    }
    let id = raw_identifier
        .strip_prefix("*.")
        .unwrap_or(&raw_identifier)
        .to_string();
    if id.is_empty() {
        return Err(SslError::Acme(format!(
            "challenge identifier '{raw_identifier}' is missing a host label"
        )));
    }
    let is_root = id == zone;
    let suffix = format!(".{zone}");
    if !is_root && !id.ends_with(&suffix) {
        return Err(SslError::Acme(format!(
            "identifier '{identifier}' is not within zone '{zone}'"
        )));
    }
    let fqdn = format!("_acme-challenge.{id}");
    let rr = if is_root {
        "_acme-challenge".to_string()
    } else {
        let relative = &id[..id.len() - zone.len() - 1];
        if relative.is_empty() {
            return Err(SslError::Acme(format!(
                "identifier '{identifier}' is not within zone '{zone}'"
            )));
        }
        format!("_acme-challenge.{relative}")
    };
    Ok((rr, fqdn))
}

pub(crate) async fn add_txt_records(
    dns: &dyn DnsProvider,
    zone: &str,
    ttl: u32,
    records: &[TxtRecord],
    cancel: &CancellationToken,
    cleanup_timeout: Duration,
) -> Result<Vec<String>, SslError> {
    let mut ids = Vec::with_capacity(records.len());
    for record in records {
        if cancel.is_cancelled() {
            cleanup_txt_records(dns, zone, &ids, cleanup_timeout).await;
            return Err(SslError::Cancelled);
        }
        match dns.add_txt(zone, &record.rr, &record.value, ttl).await {
            Ok(id) => {
                ids.push(id);
                if cancel.is_cancelled() {
                    cleanup_txt_records(dns, zone, &ids, cleanup_timeout).await;
                    return Err(SslError::Cancelled);
                }
            }
            Err(err) => {
                cleanup_txt_records(dns, zone, &ids, cleanup_timeout).await;
                return Err(err);
            }
        }
    }
    Ok(ids)
}

pub(crate) async fn cleanup_txt_records(
    dns: &dyn DnsProvider,
    zone: &str,
    ids: &[String],
    timeout: Duration,
) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let mut failed = 0usize;
    for (index, record_id) in ids.iter().enumerate() {
        if tokio::time::Instant::now() >= deadline {
            let remaining = ids.len() - index;
            failed += remaining;
            tracing::warn!(
                zone = %zone,
                remaining,
                "TXT cleanup deadline exhausted; remaining records were not deleted"
            );
            break;
        }
        match tokio::time::timeout_at(deadline, dns.delete_record(zone, record_id)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                failed += 1;
                tracing::warn!(
                    zone = %zone,
                    record_id = %record_id,
                    error = %safe_error_summary(&err),
                    "failed to delete DNS TXT record during cleanup"
                );
            }
            Err(_elapsed) => {
                failed += 1;
                tracing::warn!(
                    zone = %zone,
                    record_id = %record_id,
                    "timed out deleting DNS TXT record during cleanup"
                );
                let remaining = ids.len() - index - 1;
                if remaining > 0 {
                    failed += remaining;
                    tracing::warn!(
                        zone = %zone,
                        remaining,
                        "TXT cleanup deadline exhausted; remaining records were not deleted"
                    );
                }
                break;
            }
        }
    }
    failed
}

fn safe_error_summary(err: &SslError) -> String {
    let text = err.to_string();
    let total = text.chars().count();
    let mut summary: String = text.chars().take(MAX_ERROR_SUMMARY_CHARS).collect();
    if total > MAX_ERROR_SUMMARY_CHARS {
        summary.push_str("...");
    }
    summary
}

pub(crate) struct AcmeIssuerConfig {
    pub data_dir: PathBuf,
    pub email: Option<String>,
    pub directory: Option<String>,
    pub wait_timeout: Duration,
    pub poll_interval: Duration,
    pub order_timeout: Duration,
    pub cleanup_timeout: Duration,
    pub http01_challenges: Arc<Http01ChallengeStore>,
    pub tls_alpn01_challenges: Arc<TlsAlpn01ChallengeStore>,
}

impl AcmeIssuerConfig {
    pub fn new(data_dir: PathBuf, email: Option<String>, directory: Option<String>) -> Self {
        Self {
            data_dir,
            email,
            directory,
            wait_timeout: Duration::from_secs(120),
            poll_interval: Duration::from_secs(2),
            order_timeout: Duration::from_secs(180),
            cleanup_timeout: Duration::from_secs(15),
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

fn resolved_directory(cfg: &AcmeIssuerConfig) -> String {
    cfg.directory
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_ACME_DIRECTORY)
        .to_string()
}

const ACME_HTTP_TIMEOUT: Duration = Duration::from_secs(30);

type HttpFactory = Arc<dyn Fn() -> Box<dyn HttpClient> + Send + Sync>;

/// Production ACME HTTP transport backed by reqwest with a bounded total
/// request timeout (30s by default).
pub(crate) struct ReqwestAcmeClient {
    client: reqwest::Client,
}

impl ReqwestAcmeClient {
    pub(crate) fn new() -> Result<Self, SslError> {
        Self::with_timeout(ACME_HTTP_TIMEOUT)
    }

    pub(crate) fn with_timeout(timeout: Duration) -> Result<Self, SslError> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|err| SslError::Acme(format!("failed to build ACME HTTP client: {err}")))?;
        Ok(Self { client })
    }
}

fn map_reqwest_error(err: reqwest::Error) -> AcmeError {
    if err.is_timeout() {
        AcmeError::Other(Box::new(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "ACME HTTP request timed out",
        )))
    } else {
        AcmeError::Other(Box::new(err))
    }
}

impl HttpClient for ReqwestAcmeClient {
    fn request(
        &self,
        req: Request<BodyWrapper<Bytes>>,
    ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, AcmeError>> + Send>> {
        let client = self.client.clone();
        Box::pin(async move {
            let (parts, body) = req.into_parts();
            let payload = match body.collect().await {
                Ok(collected) => collected.to_bytes(),
                Err(infallible) => match infallible {},
            };
            let mut builder = client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers);
            if !payload.is_empty() {
                builder = builder.body(payload);
            }
            let response = builder.send().await.map_err(map_reqwest_error)?;
            let status = response.status();
            let headers = response.headers().clone();
            let bytes = response.bytes().await.map_err(map_reqwest_error)?;
            let mut out = Response::new(Full::new(bytes));
            *out.status_mut() = status;
            *out.headers_mut() = headers;
            Ok(BytesResponse::from(out))
        })
    }
}

pub(crate) struct AcmeIssuer {
    cfg: AcmeIssuerConfig,
    txt_lookup: Arc<dyn TxtLookup>,
    http_factory: Option<HttpFactory>,
}

impl AcmeIssuer {
    pub fn new(cfg: AcmeIssuerConfig) -> Self {
        Self {
            cfg,
            txt_lookup: Arc::new(SystemTxtLookup),
            http_factory: None,
        }
    }

    #[cfg(test)]
    pub fn with_test_transport(
        cfg: AcmeIssuerConfig,
        txt_lookup: Arc<dyn TxtLookup>,
        http_factory: Arc<dyn Fn() -> Box<dyn HttpClient> + Send + Sync>,
    ) -> Self {
        Self {
            cfg,
            txt_lookup,
            http_factory: Some(http_factory),
        }
    }

    async fn build_account(&self) -> Result<Account, SslError> {
        let data_dir = self.cfg.data_dir.clone();
        let (key, key_der) =
            tokio::task::spawn_blocking(move || load_or_create_account_key(&data_dir))
                .await
                .map_err(|err| SslError::Acme(format!("account key task failed: {err}")))??;
        let directory = resolved_directory(&self.cfg);
        let builder = match &self.http_factory {
            Some(factory) => Account::builder_with_http(factory()),
            None => {
                let client = ReqwestAcmeClient::new()?;
                Account::builder_with_http(Box::new(client))
            }
        };
        let (account, _credentials) = builder
            .create_from_key((key, key_der), directory)
            .await
            .map_err(acme_error)?;
        Ok(account)
    }

    async fn verify_finalize(
        &self,
        order: &mut Order,
        challenge_type: ChallengeType,
        cancel: &CancellationToken,
    ) -> Result<IssuedCertificate, SslError> {
        // Second pass over the cached authorizations: mark pending challenge
        // responses ready. Never hold authorization/challenge borrows across
        // awaits.
        {
            let label = challenge_type_label(&challenge_type);
            let mut authzs = order.authorizations();
            while let Some(authz) = authzs.next().await {
                let mut authz = authz.map_err(acme_error)?;
                match authz.status {
                    AuthorizationStatus::Valid => continue,
                    AuthorizationStatus::Pending => {}
                    other => {
                        return Err(SslError::Acme(format!(
                            "unexpected ACME authorization status: {other:?}"
                        )));
                    }
                }
                let identifier = authz.identifier().to_string();
                if cancel.is_cancelled() {
                    return Err(SslError::Cancelled);
                }
                {
                    let mut challenge =
                        authz.challenge(challenge_type.clone()).ok_or_else(|| {
                            SslError::Acme(format!(
                                "no {label} challenge offered for identifier {identifier}"
                            ))
                        })?;
                    challenge.set_ready().await.map_err(acme_error)?;
                }
            }
        }

        let retry_policy = RetryPolicy::new()
            .initial_delay(self.cfg.poll_interval)
            .timeout(self.cfg.order_timeout);
        let status = order.poll_ready(&retry_policy).await.map_err(acme_error)?;
        if status != OrderStatus::Ready {
            return Err(SslError::Acme(format!(
                "ACME order did not become ready: {status:?}"
            )));
        }
        if cancel.is_cancelled() {
            return Err(SslError::Cancelled);
        }
        let key_pem = order.finalize().await.map_err(acme_error)?;
        let cert_pem = order
            .poll_certificate(&retry_policy)
            .await
            .map_err(acme_error)?;
        let not_after = parse_leaf_not_after(&cert_pem)?;
        Ok(IssuedCertificate {
            cert_pem,
            key_pem,
            not_after,
            issued_at: OffsetDateTime::now_utc(),
        })
    }
}

fn acme_error(err: AcmeError) -> SslError {
    SslError::Acme(err.to_string())
}

fn challenge_type_label(challenge_type: &ChallengeType) -> &'static str {
    match challenge_type {
        ChallengeType::Dns01 => "dns-01",
        ChallengeType::Http01 => "http-01",
        ChallengeType::TlsAlpn01 => "tls-alpn-01",
        _ => "unknown",
    }
}

fn parse_leaf_not_after(cert_pem: &str) -> Result<OffsetDateTime, SslError> {
    let (_, pem) = x509_parser::pem::parse_x509_pem(cert_pem.as_bytes())
        .map_err(|_| SslError::Acme("failed to parse issued certificate PEM".to_string()))?;
    let (_, cert) = X509Certificate::from_der(&pem.contents)
        .map_err(|_| SslError::Acme("failed to parse issued certificate DER".to_string()))?;
    let timestamp = cert.validity().not_after.timestamp();
    OffsetDateTime::from_unix_timestamp(timestamp)
        .map_err(|_| SslError::Acme("issued certificate has invalid notAfter".to_string()))
}

#[derive(Clone, Copy)]
pub(crate) enum IssueChallenge<'a> {
    Dns01 {
        dns: &'a dyn DnsProvider,
        zone: &'a str,
        ttl: u32,
    },
    Http01,
    TlsAlpn01,
}

#[async_trait]
pub(crate) trait CertificateIssuer: Send + Sync {
    async fn issue(
        &self,
        challenge: IssueChallenge<'_>,
        domains: &[String],
        cancel: &CancellationToken,
    ) -> Result<IssuedCertificate, SslError>;
}

#[async_trait]
impl CertificateIssuer for AcmeIssuer {
    async fn issue(
        &self,
        challenge: IssueChallenge<'_>,
        domains: &[String],
        cancel: &CancellationToken,
    ) -> Result<IssuedCertificate, SslError> {
        if domains.is_empty() {
            return Err(SslError::Acme(
                "no domains requested for certificate issuance".to_string(),
            ));
        }
        if domains.iter().any(|domain| domain.trim().is_empty()) {
            return Err(SslError::Acme(
                "certificate domain list contains an empty domain".to_string(),
            ));
        }
        if cancel.is_cancelled() {
            return Err(SslError::Cancelled);
        }
        if domains.iter().any(|domain| domain.starts_with("*.")) {
            match challenge {
                IssueChallenge::Http01 => {
                    return Err(SslError::Acme(
                        "http-01 does not support wildcard domains".to_string(),
                    ));
                }
                IssueChallenge::TlsAlpn01 => {
                    return Err(SslError::Acme(
                        "tls-alpn-01 does not support wildcard domains".to_string(),
                    ));
                }
                IssueChallenge::Dns01 { .. } => {}
            }
        }
        if let IssueChallenge::Dns01 { zone, .. } = challenge
            && zone.trim().is_empty()
        {
            return Err(SslError::Acme(
                "certificate zone must not be empty".to_string(),
            ));
        }

        let account = tokio::select! {
            _ = cancel.cancelled() => return Err(SslError::Cancelled),
            account = self.build_account() => account?,
        };
        if let Some(email) = self
            .cfg
            .email
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let contact = format!("mailto:{email}");
            let contacts = [contact.as_str()];
            let contact_result = tokio::select! {
                _ = cancel.cancelled() => return Err(SslError::Cancelled),
                result = account.update_contacts(&contacts) => result,
            };
            if let Err(err) = contact_result {
                tracing::warn!(
                    error = %err,
                    "failed to update ACME account contact; continuing issuance"
                );
            }
        }

        let identifiers: Vec<Identifier> = domains
            .iter()
            .map(|domain| Identifier::Dns(domain.clone()))
            .collect();
        let new_order = NewOrder::new(&identifiers);
        let mut order = tokio::select! {
            _ = cancel.cancelled() => return Err(SslError::Cancelled),
            order = account.new_order(&new_order) => order.map_err(acme_error)?,
        };

        match challenge {
            IssueChallenge::Dns01 { dns, zone, ttl } => {
                // First pass: collect DNS-01 TXT records for pending authorizations.
                let mut records: Vec<TxtRecord> = Vec::new();
                {
                    let mut authzs = order.authorizations();
                    loop {
                        let next = tokio::select! {
                            _ = cancel.cancelled() => return Err(SslError::Cancelled),
                            next = authzs.next() => next,
                        };
                        let Some(authz) = next else {
                            break;
                        };
                        let mut authz = authz.map_err(acme_error)?;
                        match authz.status {
                            AuthorizationStatus::Valid => continue,
                            AuthorizationStatus::Pending => {}
                            other => {
                                return Err(SslError::Acme(format!(
                                    "unexpected ACME authorization status: {other:?}"
                                )));
                            }
                        }
                        let identifier = authz.identifier().to_string();
                        let challenge = authz.challenge(ChallengeType::Dns01).ok_or_else(|| {
                            SslError::Acme(format!(
                                "no dns-01 challenge offered for identifier {identifier}"
                            ))
                        })?;
                        let value = challenge.key_authorization().dns_value();
                        let (rr, fqdn) = challenge_record(zone, &identifier)?;
                        records.push(TxtRecord { rr, fqdn, value });
                    }
                }

                let record_ids =
                    add_txt_records(dns, zone, ttl, &records, cancel, self.cfg.cleanup_timeout)
                        .await?;

                let result = async {
                    if !records.is_empty() {
                        let servers = tokio::select! {
                            _ = cancel.cancelled() => return Err(SslError::Cancelled),
                            servers = dns.authoritative_servers(zone) => servers?,
                        };
                        if servers.is_empty() {
                            return Err(SslError::Dns(format!(
                                "no authoritative nameservers available for zone {zone}"
                            )));
                        }
                        let wait_deadline = tokio::time::Instant::now() + self.cfg.wait_timeout;
                        for record in &records {
                            let remaining = wait_deadline
                                .saturating_duration_since(tokio::time::Instant::now());
                            tokio::select! {
                                _ = cancel.cancelled() => return Err(SslError::Cancelled),
                                waited = wait_for_txt(
                                    record,
                                    &servers,
                                    self.txt_lookup.as_ref(),
                                    self.cfg.poll_interval,
                                    remaining,
                                    cancel,
                                ) => waited?,
                            }
                        }
                    }

                    tokio::select! {
                        _ = cancel.cancelled() => Err(SslError::Cancelled),
                        issued = tokio::time::timeout(
                            self.cfg.order_timeout,
                            self.verify_finalize(&mut order, ChallengeType::Dns01, cancel),
                        ) => match issued {
                            Ok(result) => result,
                            Err(_elapsed) => Err(SslError::Acme(format!(
                                "ACME order processing timed out after {:?}",
                                self.cfg.order_timeout
                            ))),
                        },
                    }
                }
                .await;

                // Cleanup always runs after the cancellable section with its own
                // independent timeout, even on error or cancellation.
                let failed =
                    cleanup_txt_records(dns, zone, &record_ids, self.cfg.cleanup_timeout).await;
                if failed > 0 {
                    tracing::warn!(
                        zone = %zone,
                        failed,
                        "ACME TXT record cleanup did not delete all records"
                    );
                }
                result
            }
            IssueChallenge::Http01 => {
                // First pass: collect HTTP-01 tokens and key authorizations.
                let mut tokens: Vec<(String, String)> = Vec::new();
                {
                    let mut authzs = order.authorizations();
                    loop {
                        let next = tokio::select! {
                            _ = cancel.cancelled() => return Err(SslError::Cancelled),
                            next = authzs.next() => next,
                        };
                        let Some(authz) = next else {
                            break;
                        };
                        let mut authz = authz.map_err(acme_error)?;
                        match authz.status {
                            AuthorizationStatus::Valid => continue,
                            AuthorizationStatus::Pending => {}
                            other => {
                                return Err(SslError::Acme(format!(
                                    "unexpected ACME authorization status: {other:?}"
                                )));
                            }
                        }
                        let identifier = authz.identifier().to_string();
                        let challenge =
                            authz.challenge(ChallengeType::Http01).ok_or_else(|| {
                                SslError::Acme(format!(
                                    "no http-01 challenge offered for identifier {identifier}"
                                ))
                            })?;
                        let token = challenge.token.trim().to_string();
                        if token.is_empty() {
                            return Err(SslError::Acme(format!(
                                "empty http-01 challenge token for identifier {identifier}"
                            )));
                        }
                        let key_authorization = challenge.key_authorization().as_str().to_string();
                        tokens.push((token, key_authorization));
                    }
                }
                for (token, key_authorization) in &tokens {
                    self.cfg.http01_challenges.insert(token, key_authorization);
                }

                let result = tokio::select! {
                    _ = cancel.cancelled() => Err(SslError::Cancelled),
                    issued = tokio::time::timeout(
                        self.cfg.order_timeout,
                        self.verify_finalize(&mut order, ChallengeType::Http01, cancel),
                    ) => match issued {
                        Ok(result) => result,
                        Err(_elapsed) => Err(SslError::Acme(format!(
                            "ACME order processing timed out after {:?}",
                            self.cfg.order_timeout
                        ))),
                    },
                };

                for (token, _) in &tokens {
                    self.cfg.http01_challenges.remove(token);
                }
                result
            }
            IssueChallenge::TlsAlpn01 => {
                // First pass: collect TLS-ALPN-01 digests for pending authorizations.
                let mut entries: Vec<(String, [u8; 32])> = Vec::new();
                {
                    let mut authzs = order.authorizations();
                    loop {
                        let next = tokio::select! {
                            _ = cancel.cancelled() => return Err(SslError::Cancelled),
                            next = authzs.next() => next,
                        };
                        let Some(authz) = next else {
                            break;
                        };
                        let mut authz = authz.map_err(acme_error)?;
                        match authz.status {
                            AuthorizationStatus::Valid => continue,
                            AuthorizationStatus::Pending => {}
                            other => {
                                return Err(SslError::Acme(format!(
                                    "unexpected ACME authorization status: {other:?}"
                                )));
                            }
                        }
                        let identifier = authz.identifier().to_string();
                        let challenge =
                            authz.challenge(ChallengeType::TlsAlpn01).ok_or_else(|| {
                                SslError::Acme(format!(
                                    "no tls-alpn-01 challenge offered for identifier {identifier}"
                                ))
                            })?;
                        let key_authorization = challenge.key_authorization();
                        let digest = key_authorization.digest();
                        let digest: [u8; 32] = digest.as_ref().try_into().map_err(|_| {
                            SslError::Acme(format!(
                                "invalid tls-alpn-01 digest length for identifier {identifier}"
                            ))
                        })?;
                        entries.push((identifier, digest));
                    }
                }
                for (domain, digest) in &entries {
                    self.cfg.tls_alpn01_challenges.insert(domain, *digest);
                }

                let result = tokio::select! {
                    _ = cancel.cancelled() => Err(SslError::Cancelled),
                    issued = tokio::time::timeout(
                        self.cfg.order_timeout,
                        self.verify_finalize(&mut order, ChallengeType::TlsAlpn01, cancel),
                    ) => match issued {
                        Ok(result) => result,
                        Err(_elapsed) => Err(SslError::Acme(format!(
                            "ACME order processing timed out after {:?}",
                            self.cfg.order_timeout
                        ))),
                    },
                };

                for (domain, _) in &entries {
                    self.cfg.tls_alpn01_challenges.remove(domain);
                }
                result
            }
        }
    }
}

async fn wait_for_txt(
    record: &TxtRecord,
    servers: &[String],
    lookup: &dyn TxtLookup,
    poll_interval: Duration,
    wait_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(), SslError> {
    let deadline = tokio::time::Instant::now() + wait_timeout;
    let mut last_error: Option<String> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(SslError::Cancelled);
        }
        match tokio::select! {
            _ = cancel.cancelled() => return Err(SslError::Cancelled),
            result = tokio::time::timeout_at(
                deadline,
                lookup_txt_from_servers(&record.fqdn, servers, lookup),
            ) => result,
        } {
            Ok(Ok(values)) => {
                if values.iter().any(|value| value == &record.value) {
                    return Ok(());
                }
            }
            Ok(Err(err)) => {
                last_error = Some(err.to_string());
            }
            Err(_elapsed) => {
                return Err(txt_timeout_error(&record.fqdn, last_error.as_deref()));
            }
        }

        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(txt_timeout_error(&record.fqdn, last_error.as_deref()));
        }
        let sleep_for = poll_interval.min(deadline - now);
        tokio::select! {
            _ = cancel.cancelled() => return Err(SslError::Cancelled),
            _ = tokio::time::sleep(sleep_for) => {}
        }
    }
}

fn txt_timeout_error(fqdn: &str, last_error: Option<&str>) -> SslError {
    let mut message = format!("waiting for TXT record {fqdn} timed out");
    if let Some(err) = last_error {
        message.push_str(": ");
        message.push_str(err);
    }
    SslError::Acme(message)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use bytes::Bytes;
    use http::{Method, Request, Response, StatusCode, header};
    use http_body_util::Full;
    use instant_acme::{BodyWrapper, BytesResponse, Error as InstantAcmeError, HttpClient};
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::{Http01ChallengeStore, TlsAlpn01ChallengeStore};

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct AddCall {
        zone: String,
        rr: String,
        value: String,
        ttl: u32,
    }

    #[derive(Default)]
    struct MockConfig {
        fail_add_call: Option<usize>,
        cancel_on_add_call: Option<usize>,
        cancel_token: Option<CancellationToken>,
        fail_delete_ids: BTreeSet<String>,
        slow_delete_ids: BTreeSet<String>,
        slow_delete_delay: Option<Duration>,
        authoritative_servers: Option<Vec<String>>,
    }

    #[derive(Default)]
    struct MockState {
        config: MockConfig,
        add_calls: Vec<AddCall>,
        delete_calls: Vec<(String, String)>,
    }

    #[derive(Clone, Default)]
    struct MockDns {
        state: Arc<Mutex<MockState>>,
    }

    impl MockDns {
        fn new() -> Self {
            let state = MockState {
                config: MockConfig {
                    slow_delete_delay: Some(Duration::from_secs(5)),
                    ..MockConfig::default()
                },
                ..MockState::default()
            };
            Self {
                state: Arc::new(Mutex::new(state)),
            }
        }

        fn configure(&self, f: impl FnOnce(&mut MockConfig)) {
            let mut state = self.state.lock().expect("mock state lock");
            f(&mut state.config);
        }

        fn add_calls(&self) -> Vec<AddCall> {
            self.state
                .lock()
                .expect("mock state lock")
                .add_calls
                .clone()
        }

        fn delete_calls(&self) -> Vec<(String, String)> {
            self.state
                .lock()
                .expect("mock state lock")
                .delete_calls
                .clone()
        }
    }

    #[async_trait]
    impl DnsProvider for MockDns {
        async fn add_txt(
            &self,
            zone: &str,
            rr: &str,
            value: &str,
            ttl: u32,
        ) -> Result<String, SslError> {
            let (call_index, fail, cancel) = {
                let mut state = self.state.lock().expect("mock state lock");
                state.add_calls.push(AddCall {
                    zone: zone.to_string(),
                    rr: rr.to_string(),
                    value: value.to_string(),
                    ttl,
                });
                let call_index = state.add_calls.len();
                let fail = state.config.fail_add_call == Some(call_index);
                let cancel = if state.config.cancel_on_add_call == Some(call_index) {
                    state.config.cancel_token.clone()
                } else {
                    None
                };
                (call_index, fail, cancel)
            };
            if let Some(token) = cancel {
                token.cancel();
            }
            if fail {
                return Err(SslError::Dns("mock add failure".to_string()));
            }
            Ok(format!("id-{call_index}"))
        }

        async fn delete_record(&self, zone: &str, record_id: &str) -> Result<(), SslError> {
            let (fail, slow, delay) = {
                let mut state = self.state.lock().expect("mock state lock");
                state
                    .delete_calls
                    .push((zone.to_string(), record_id.to_string()));
                (
                    state.config.fail_delete_ids.contains(record_id),
                    state.config.slow_delete_ids.contains(record_id),
                    state
                        .config
                        .slow_delete_delay
                        .unwrap_or(Duration::from_secs(5)),
                )
            };
            if slow {
                tokio::time::sleep(delay).await;
            }
            if fail {
                return Err(SslError::Dns("mock delete failure".to_string()));
            }
            Ok(())
        }

        async fn authoritative_servers(&self, _zone: &str) -> Result<Vec<String>, SslError> {
            let configured = self
                .state
                .lock()
                .expect("mock state lock")
                .config
                .authoritative_servers
                .clone();
            Ok(configured.unwrap_or_else(|| {
                vec!["ns1.example.com".to_string(), "ns2.example.com".to_string()]
            }))
        }
    }

    #[derive(Clone)]
    struct FakeTxtLookup {
        dns: MockDns,
        missing: Arc<AtomicBool>,
        fail: Arc<AtomicBool>,
        queries: Arc<Mutex<Vec<(String, String)>>>,
        created_at: Instant,
        publish_after: Arc<Mutex<Option<(String, Duration)>>>,
    }

    impl FakeTxtLookup {
        fn new(dns: &MockDns) -> Self {
            Self {
                dns: dns.clone(),
                missing: Arc::new(AtomicBool::new(false)),
                fail: Arc::new(AtomicBool::new(false)),
                queries: Arc::new(Mutex::new(Vec::new())),
                created_at: Instant::now(),
                publish_after: Arc::new(Mutex::new(None)),
            }
        }

        fn set_missing(&self, missing: bool) {
            self.missing.store(missing, Ordering::SeqCst);
        }

        fn set_fail(&self, fail: bool) {
            self.fail.store(fail, Ordering::SeqCst);
        }

        fn publish_fqdn_after(&self, fqdn: &str, delay: Duration) {
            *self.publish_after.lock().expect("publish config lock") =
                Some((fqdn.to_string(), delay));
        }

        fn queries(&self) -> Vec<(String, String)> {
            self.queries.lock().expect("lookup queries lock").clone()
        }
    }

    #[async_trait]
    impl TxtLookup for FakeTxtLookup {
        async fn query_txt(&self, server: &str, fqdn: &str) -> Result<Vec<String>, SslError> {
            self.queries
                .lock()
                .expect("lookup queries lock")
                .push((server.to_string(), fqdn.to_string()));
            if self.fail.load(Ordering::SeqCst) {
                return Err(SslError::Dns("mock TXT lookup failure".to_string()));
            }
            if self.missing.load(Ordering::SeqCst) {
                return Ok(Vec::new());
            }
            let publish = self
                .publish_after
                .lock()
                .expect("publish config lock")
                .clone();
            if let Some((publish_fqdn, delay)) = publish
                && (self.created_at.elapsed() < delay || !fqdn.eq_ignore_ascii_case(&publish_fqdn))
            {
                return Ok(Vec::new());
            }
            let state = self.dns.state.lock().expect("mock state lock");
            let values = state
                .add_calls
                .iter()
                .filter(|call| format!("{}.{}", call.rr, call.zone).eq_ignore_ascii_case(fqdn))
                .map(|call| call.value.clone())
                .collect();
            Ok(values)
        }
    }

    #[derive(Clone)]
    struct FakeAuthzSpec {
        identifier: String,
        wildcard: bool,
        valid: bool,
    }

    #[derive(Clone)]
    struct FakeAcmeConfig {
        authz: Vec<FakeAuthzSpec>,
        challenge_type: &'static str,
        challenge_ready_fails: bool,
        order_invalid: bool,
        order_never_ready: bool,
        email_update_status: u16,
        order_refresh_delay: Option<Duration>,
        stall_path: Option<String>,
        cert_pem: String,
    }

    struct FakeAuthzRuntime {
        spec: FakeAuthzSpec,
        token: String,
        ready: bool,
    }

    struct FakeAcmeState {
        config: FakeAcmeConfig,
        authzs: Vec<FakeAuthzRuntime>,
        finalize_called: bool,
        account_update_calls: usize,
        challenge_ready_calls: usize,
        nonce_counter: u64,
    }

    impl FakeAcmeState {
        fn all_ready(&self) -> bool {
            self.authzs
                .iter()
                .all(|authz| authz.ready || authz.spec.valid)
        }
    }

    type TlsAlpnObserved = Arc<Mutex<Vec<(String, [u8; 32])>>>;

    #[derive(Clone)]
    struct FakeAcmeHttp {
        state: Arc<Mutex<FakeAcmeState>>,
        http01_store: Option<Arc<Http01ChallengeStore>>,
        http01_observed: Arc<Mutex<Vec<(String, String)>>>,
        tls_alpn01_store: Option<Arc<TlsAlpn01ChallengeStore>>,
        tls_alpn01_observed: TlsAlpnObserved,
    }

    fn test_cert_pem(domains: &[String]) -> String {
        let certified =
            rcgen::generate_simple_self_signed(domains.to_vec()).expect("generate test cert");
        certified.cert.pem()
    }

    fn cert_not_after(pem: &str) -> OffsetDateTime {
        let (_, pem_block) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).expect("parse pem");
        let (_, cert) = x509_parser::prelude::X509Certificate::from_der(&pem_block.contents)
            .expect("parse der");
        OffsetDateTime::from_unix_timestamp(cert.validity().not_after.timestamp())
            .expect("valid timestamp")
    }

    fn fake_acme_config(domains: &[String]) -> FakeAcmeConfig {
        FakeAcmeConfig {
            authz: domains
                .iter()
                .map(|domain| FakeAuthzSpec {
                    identifier: domain.clone(),
                    wildcard: domain.starts_with("*."),
                    valid: false,
                })
                .collect(),
            challenge_type: "dns-01",
            challenge_ready_fails: false,
            order_invalid: false,
            order_never_ready: false,
            email_update_status: 200,
            order_refresh_delay: None,
            stall_path: None,
            cert_pem: test_cert_pem(domains),
        }
    }

    impl FakeAcmeHttp {
        fn new(config: FakeAcmeConfig) -> Self {
            Self::new_inner(config, None, None)
        }

        fn new_with_http01_store(config: FakeAcmeConfig, store: Arc<Http01ChallengeStore>) -> Self {
            Self::new_inner(config, Some(store), None)
        }

        fn new_with_tls_alpn01_store(
            config: FakeAcmeConfig,
            store: Arc<TlsAlpn01ChallengeStore>,
        ) -> Self {
            Self::new_inner(config, None, Some(store))
        }

        fn new_inner(
            config: FakeAcmeConfig,
            http01_store: Option<Arc<Http01ChallengeStore>>,
            tls_alpn01_store: Option<Arc<TlsAlpn01ChallengeStore>>,
        ) -> Self {
            let authzs = config
                .authz
                .iter()
                .enumerate()
                .map(|(index, spec)| FakeAuthzRuntime {
                    spec: spec.clone(),
                    token: format!("token-{}", index + 1),
                    ready: spec.valid,
                })
                .collect();
            Self {
                state: Arc::new(Mutex::new(FakeAcmeState {
                    config,
                    authzs,
                    finalize_called: false,
                    account_update_calls: 0,
                    challenge_ready_calls: 0,
                    nonce_counter: 0,
                })),
                http01_store,
                http01_observed: Arc::new(Mutex::new(Vec::new())),
                tls_alpn01_store,
                tls_alpn01_observed: Arc::new(Mutex::new(Vec::new())),
            }
        }

        fn http01_observed(&self) -> Vec<(String, String)> {
            self.http01_observed
                .lock()
                .expect("http01 observed lock")
                .clone()
        }

        fn tls_alpn01_observed(&self) -> Vec<(String, [u8; 32])> {
            self.tls_alpn01_observed
                .lock()
                .expect("tls alpn01 observed lock")
                .clone()
        }

        fn configure(&self, f: impl FnOnce(&mut FakeAcmeConfig)) {
            let mut state = self.state.lock().expect("fake acme lock");
            f(&mut state.config);
        }

        fn finalize_called(&self) -> bool {
            self.state.lock().expect("fake acme lock").finalize_called
        }

        fn account_update_calls(&self) -> usize {
            self.state
                .lock()
                .expect("fake acme lock")
                .account_update_calls
        }

        fn challenge_ready_calls(&self) -> usize {
            self.state
                .lock()
                .expect("fake acme lock")
                .challenge_ready_calls
        }
    }

    fn order_state_json(
        status: &str,
        authz_urls: &[String],
        base: &str,
        certificate: Option<&str>,
    ) -> serde_json::Value {
        serde_json::json!({
            "status": status,
            "authorizations": authz_urls,
            "finalize": format!("{base}/finalize/1"),
            "certificate": certificate,
        })
    }

    fn json_response(
        status: u16,
        body: serde_json::Value,
        nonce: &str,
        location: Option<&str>,
    ) -> BytesResponse {
        let mut builder = Response::builder()
            .status(StatusCode::from_u16(status).expect("valid status"))
            .header(header::CONTENT_TYPE, "application/json")
            .header("Replay-Nonce", nonce);
        if let Some(location) = location {
            builder = builder.header(header::LOCATION, location);
        }
        let bytes = serde_json::to_vec(&body).expect("serialize json");
        BytesResponse::from(
            builder
                .body(Full::new(Bytes::from(bytes)))
                .expect("build response"),
        )
    }

    fn problem_response(status: u16, detail: &str, nonce: &str) -> BytesResponse {
        json_response(
            status,
            serde_json::json!({
                "type": "urn:ietf:params:acme:error:unauthorized",
                "detail": detail,
                "status": status,
            }),
            nonce,
            None,
        )
    }

    impl HttpClient for FakeAcmeHttp {
        fn request(
            &self,
            req: Request<BodyWrapper<Bytes>>,
        ) -> Pin<Box<dyn Future<Output = Result<BytesResponse, InstantAcmeError>> + Send>> {
            let state = self.state.clone();
            let http01_store = self.http01_store.clone();
            let http01_observed = self.http01_observed.clone();
            let tls_alpn01_store = self.tls_alpn01_store.clone();
            let tls_alpn01_observed = self.tls_alpn01_observed.clone();
            Box::pin(async move {
                let method = req.method().clone();
                let path = req.uri().path().to_string();
                let stall = {
                    let guard = state.lock().expect("fake acme lock");
                    guard.config.stall_path.as_deref() == Some(path.as_str())
                };
                if stall {
                    std::future::pending::<()>().await;
                }
                let delay = {
                    let guard = state.lock().expect("fake acme lock");
                    if path == "/order/1" && method == Method::POST {
                        guard.config.order_refresh_delay
                    } else {
                        None
                    }
                };
                if let Some(delay) = delay {
                    tokio::time::sleep(delay).await;
                }
                let mut guard = state.lock().expect("fake acme lock");
                guard.nonce_counter += 1;
                let nonce = format!("nonce-{}", guard.nonce_counter);
                let base = "https://acme.test";
                match (method.clone(), path.as_str()) {
                    (Method::GET, "/directory") => Ok(json_response(
                        200,
                        serde_json::json!({
                            "newNonce": format!("{base}/new-nonce"),
                            "newAccount": format!("{base}/new-account"),
                            "newOrder": format!("{base}/new-order"),
                            "revokeCert": format!("{base}/revoke-cert"),
                            "keyChange": format!("{base}/key-change"),
                        }),
                        &nonce,
                        None,
                    )),
                    (Method::HEAD, "/new-nonce") => {
                        let builder = Response::builder()
                            .status(200)
                            .header("Replay-Nonce", nonce);
                        Ok(BytesResponse::from(
                            builder
                                .body(Full::new(Bytes::new()))
                                .expect("build response"),
                        ))
                    }
                    (Method::POST, "/new-account") => Ok(json_response(
                        200,
                        serde_json::json!({"status": "valid"}),
                        &nonce,
                        Some(&format!("{base}/acct/1")),
                    )),
                    (Method::POST, "/acct/1") => {
                        guard.account_update_calls += 1;
                        let status = guard.config.email_update_status;
                        if status >= 400 {
                            Ok(problem_response(
                                status,
                                "mock account update failure",
                                &nonce,
                            ))
                        } else {
                            Ok(json_response(
                                status,
                                serde_json::json!({"status": "valid"}),
                                &nonce,
                                None,
                            ))
                        }
                    }
                    (Method::POST, "/new-order") => {
                        let authz_urls: Vec<String> = (0..guard.authzs.len())
                            .map(|index| format!("{base}/authz/{}", index + 1))
                            .collect();
                        Ok(json_response(
                            200,
                            order_state_json("pending", &authz_urls, base, None),
                            &nonce,
                            Some(&format!("{base}/order/1")),
                        ))
                    }
                    (Method::POST, p) if p.starts_with("/authz/") => {
                        let index: usize = p
                            .trim_start_matches("/authz/")
                            .parse()
                            .expect("authz index");
                        let runtime = &guard.authzs[index - 1];
                        let value = runtime
                            .spec
                            .identifier
                            .strip_prefix("*.")
                            .unwrap_or(&runtime.spec.identifier)
                            .to_string();
                        let wildcard =
                            runtime.spec.wildcard || runtime.spec.identifier.starts_with("*.");
                        let status = if runtime.spec.valid {
                            "valid"
                        } else {
                            "pending"
                        };
                        let body = serde_json::json!({
                            "identifier": {"type": "dns", "value": value},
                            "status": status,
                            "wildcard": wildcard,
                            "challenges": [{
                                "type": guard.config.challenge_type,
                                "url": format!("{base}/chal/{index}"),
                                "token": runtime.token,
                                "status": "pending",
                            }],
                        });
                        Ok(json_response(200, body, &nonce, None))
                    }
                    (Method::POST, p) if p.starts_with("/chal/") => {
                        let index: usize = p
                            .trim_start_matches("/chal/")
                            .parse()
                            .expect("challenge index");
                        if guard.config.challenge_ready_fails {
                            Ok(problem_response(400, "mock challenge failure", &nonce))
                        } else {
                            let token = guard.authzs[index - 1].token.clone();
                            if guard.config.challenge_type == "http-01" {
                                let stored =
                                    http01_store.as_ref().and_then(|store| store.lookup(&token));
                                match stored {
                                    Some(value) => http01_observed
                                        .lock()
                                        .expect("http01 observed lock")
                                        .push((token.clone(), value)),
                                    None => {
                                        return Ok(problem_response(
                                            400,
                                            "http-01 token not served",
                                            &nonce,
                                        ));
                                    }
                                }
                            }
                            if guard.config.challenge_type == "tls-alpn-01" {
                                let identifier = guard.authzs[index - 1]
                                    .spec
                                    .identifier
                                    .strip_prefix("*.")
                                    .unwrap_or(&guard.authzs[index - 1].spec.identifier)
                                    .to_ascii_lowercase();
                                let stored = tls_alpn01_store
                                    .as_ref()
                                    .and_then(|store| store.lookup(&identifier));
                                match stored {
                                    Some(digest) => tls_alpn01_observed
                                        .lock()
                                        .expect("tls alpn01 observed lock")
                                        .push((identifier, digest)),
                                    None => {
                                        return Ok(problem_response(
                                            400,
                                            "tls-alpn-01 token not served",
                                            &nonce,
                                        ));
                                    }
                                }
                            }
                            guard.authzs[index - 1].ready = true;
                            guard.challenge_ready_calls += 1;
                            let body = serde_json::json!({
                                "type": guard.config.challenge_type,
                                "url": format!("{base}/chal/{index}"),
                                "token": token,
                                "status": "processing",
                            });
                            Ok(json_response(200, body, &nonce, None))
                        }
                    }
                    (Method::POST, "/order/1") => {
                        let authz_urls: Vec<String> = (0..guard.authzs.len())
                            .map(|index| format!("{base}/authz/{}", index + 1))
                            .collect();
                        let (status, cert_url) = if guard.config.order_invalid {
                            ("invalid", None)
                        } else if guard.config.order_never_ready {
                            ("pending", None)
                        } else if guard.finalize_called {
                            ("valid", Some(format!("{base}/cert/1")))
                        } else if guard.all_ready() {
                            ("ready", None)
                        } else {
                            ("pending", None)
                        };
                        Ok(json_response(
                            200,
                            order_state_json(status, &authz_urls, base, cert_url.as_deref()),
                            &nonce,
                            None,
                        ))
                    }
                    (Method::POST, "/finalize/1") => {
                        guard.finalize_called = true;
                        let authz_urls: Vec<String> = (0..guard.authzs.len())
                            .map(|index| format!("{base}/authz/{}", index + 1))
                            .collect();
                        Ok(json_response(
                            200,
                            order_state_json("processing", &authz_urls, base, None),
                            &nonce,
                            None,
                        ))
                    }
                    (Method::POST, "/cert/1") => {
                        let cert = guard.config.cert_pem.clone();
                        let builder = Response::builder()
                            .status(200)
                            .header(header::CONTENT_TYPE, "application/pem-certificate-chain")
                            .header("Replay-Nonce", nonce);
                        Ok(BytesResponse::from(
                            builder
                                .body(Full::new(Bytes::from(cert)))
                                .expect("build response"),
                        ))
                    }
                    _ => Ok(problem_response(
                        404,
                        &format!("unexpected request {method} {path}"),
                        &nonce,
                    )),
                }
            })
        }
    }

    fn acme_test_config(dir: &std::path::Path) -> AcmeIssuerConfig {
        let mut cfg = AcmeIssuerConfig::new(
            dir.join("data"),
            Some("ops@example.com".to_string()),
            Some("https://acme.test/directory".to_string()),
        );
        cfg.wait_timeout = Duration::from_millis(500);
        cfg.poll_interval = Duration::from_millis(5);
        cfg.order_timeout = Duration::from_secs(2);
        cfg.cleanup_timeout = Duration::from_millis(500);
        cfg
    }

    fn test_issuer(
        cfg: AcmeIssuerConfig,
        lookup: &FakeTxtLookup,
        fake: &FakeAcmeHttp,
    ) -> AcmeIssuer {
        let fake = fake.clone();
        AcmeIssuer::with_test_transport(
            cfg,
            Arc::new(lookup.clone()),
            Arc::new(move || Box::new(fake.clone()) as Box<dyn HttpClient>),
        )
    }

    fn default_domains() -> Vec<String> {
        vec![
            "guizhouxinfu.com".to_string(),
            "www.guizhouxinfu.com".to_string(),
            "*.guizhouxinfu.com".to_string(),
        ]
    }

    fn expect_issue_error(result: Result<IssuedCertificate, SslError>, context: &str) -> SslError {
        match result {
            Err(err) => err,
            Ok(_) => panic!("{context}"),
        }
    }

    fn records() -> Vec<TxtRecord> {
        (0..3)
            .map(|index| TxtRecord {
                rr: format!("_acme-challenge.www{index}"),
                fqdn: format!("_acme-challenge.www{index}.guizhouxinfu.com"),
                value: format!("value-{index}"),
            })
            .collect()
    }

    #[test]
    fn account_key_generation_reuse_and_invalid_file_handling() {
        let dir = tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let key_path = data_dir.join("acme-account.key");
        assert!(!data_dir.exists());

        let (_key, key_der) = load_or_create_account_key(&data_dir).expect("create account key");
        assert!(key_path.exists(), "account key file must be created");
        let created_bytes = fs::read(&key_path).expect("read created key");
        let created_text = String::from_utf8(created_bytes.clone()).expect("PEM is UTF-8");
        assert!(
            created_text.starts_with("-----BEGIN PRIVATE KEY-----\n"),
            "PEM must be PKCS#8 PRIVATE KEY"
        );
        assert!(
            created_text
                .trim_end()
                .ends_with("-----END PRIVATE KEY-----"),
            "PEM must end with PRIVATE KEY footer"
        );
        assert_eq!(
            decode_account_key_pem(&created_bytes).expect("decode created PEM"),
            key_der.secret_der(),
            "returned key DER must match PEM on disk"
        );
        assert_eq!(
            decode_account_key_pem(encode_account_key_pem(key_der.secret_der()).as_bytes())
                .expect("roundtrip PEM"),
            key_der.secret_der()
        );
        for line in created_text.lines() {
            assert!(
                line.len() <= 64,
                "PEM base64 lines must be wrapped at 64 chars"
            );
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = fs::metadata(&key_path)
                .expect("key metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600, "account key must be 0600");
            let dir_mode = fs::metadata(&data_dir)
                .expect("data dir metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "data dir must be 0700");
        }

        // Second load reuses the exact same key bytes without modifying the file.
        let (_key2, key_der2) = load_or_create_account_key(&data_dir).expect("reuse account key");
        assert_eq!(key_der2.secret_der(), key_der.secret_der());
        assert_eq!(fs::read(&key_path).expect("read key again"), created_bytes);

        // An existing production-compatible PKCS#8 PEM is reused untouched.
        let existing_dir = tempdir().expect("tempdir");
        let existing_path = existing_dir.path().join("acme-account.key");
        let (_generated_key, generated_pkcs8) =
            Key::generate_pkcs8().expect("generate reference key");
        let existing_pem = encode_account_key_pem(generated_pkcs8.secret_pkcs8_der());
        fs::write(&existing_path, existing_pem.as_bytes()).expect("write existing key");
        let (_loaded_key, loaded_der) =
            load_or_create_account_key(existing_dir.path()).expect("load existing key");
        assert_eq!(loaded_der.secret_der(), generated_pkcs8.secret_pkcs8_der());
        assert_eq!(
            fs::read(&existing_path).expect("read existing key"),
            existing_pem.as_bytes()
        );

        // Invalid files must fail without modifying existing bytes or leaking content.
        let invalid_cases: Vec<Vec<u8>> = vec![
            b"not a pem file".to_vec(),
            b"-----BEGIN RSA PRIVATE KEY-----\nMIIBOgIBAAJBAK\n-----END RSA PRIVATE KEY-----\n".to_vec(),
            b"-----BEGIN EC PRIVATE KEY-----\nMHcCAQEEIA\n-----END EC PRIVATE KEY-----\n".to_vec(),
            b"-----BEGIN PRIVATE KEY-----\nU0VDUkVUX1BBWUxPQURfTUFSS0VS!!!\n-----END PRIVATE KEY-----\n"
                .to_vec(),
            encode_account_key_pem(b"SECRET_PAYLOAD_MARKER").into_bytes(),
            Vec::new(),
        ];
        for (index, bytes) in invalid_cases.iter().enumerate() {
            let case_dir = dir.path().join(format!("invalid-{index}"));
            fs::create_dir_all(&case_dir).expect("create case dir");
            let case_path = case_dir.join("acme-account.key");
            fs::write(&case_path, bytes).expect("write invalid key");
            let err = load_or_create_account_key(&case_dir)
                .err()
                .unwrap_or_else(|| panic!("invalid case {index} must fail"));
            assert!(
                matches!(err, SslError::State(_) | SslError::Acme(_)),
                "unexpected error variant for case {index}: {err}"
            );
            let message = err.to_string();
            assert!(
                !message.contains("U0VDUkVUX1BBWUxPQURfTUFSS0VS")
                    && !message.contains("SECRET_PAYLOAD_MARKER")
                    && !message.contains("BEGIN PRIVATE KEY"),
                "error must not leak key file content: {message}"
            );
            assert_eq!(
                fs::read(&case_path).expect("read invalid key"),
                *bytes,
                "invalid file must remain unchanged (case {index})"
            );
        }
    }

    #[test]
    fn concurrent_account_key_creation_reuses_a_single_key() {
        let dir = tempdir().expect("tempdir");
        let key_path = dir.path().join("data").join("acme-account.key");
        let data_dir = dir.path().join("data");
        let mut handles = Vec::new();
        for _ in 0..4 {
            let data_dir = data_dir.clone();
            handles.push(std::thread::spawn(move || {
                let (_key, der) =
                    load_or_create_account_key(&data_dir).expect("concurrent load/create");
                der.secret_der().to_vec()
            }));
        }
        let ders: Vec<Vec<u8>> = handles
            .into_iter()
            .map(|handle| handle.join().expect("thread join"))
            .collect();
        for der in &ders {
            assert_eq!(der, &ders[0], "all callers must observe the same key");
        }
        let bytes = fs::read(&key_path).expect("read account key");
        assert_eq!(
            decode_account_key_pem(&bytes).expect("decode account key"),
            ders[0]
        );
    }

    #[test]
    fn challenge_record_maps_root_www_wildcard_nested_and_rejects_outside_zone() {
        assert_eq!(
            challenge_record("guizhouxinfu.com", "guizhouxinfu.com").expect("root mapping"),
            (
                "_acme-challenge".to_string(),
                "_acme-challenge.guizhouxinfu.com".to_string()
            )
        );
        assert_eq!(
            challenge_record("guizhouxinfu.com", "www.guizhouxinfu.com").expect("www mapping"),
            (
                "_acme-challenge.www".to_string(),
                "_acme-challenge.www.guizhouxinfu.com".to_string()
            )
        );
        assert_eq!(
            challenge_record("guizhouxinfu.com", "*.guizhouxinfu.com").expect("wildcard mapping"),
            (
                "_acme-challenge".to_string(),
                "_acme-challenge.guizhouxinfu.com".to_string()
            )
        );
        assert_eq!(
            challenge_record("guizhouxinfu.com", "a.b.guizhouxinfu.com").expect("nested mapping"),
            (
                "_acme-challenge.a.b".to_string(),
                "_acme-challenge.a.b.guizhouxinfu.com".to_string()
            )
        );
        assert_eq!(
            challenge_record(" GuiZhouXinFu.com. ", " WWW.Guizhouxinfu.COM. ")
                .expect("case and trailing dot normalization"),
            (
                "_acme-challenge.www".to_string(),
                "_acme-challenge.www.guizhouxinfu.com".to_string()
            )
        );
        assert_eq!(
            challenge_record("Guizhouxinfu.com.", "*.WWW.Guizhouxinfu.com.")
                .expect("wildcard subdomain normalization"),
            (
                "_acme-challenge.www".to_string(),
                "_acme-challenge.www.guizhouxinfu.com".to_string()
            )
        );

        for (zone, identifier) in [
            ("guizhouxinfu.com", "evil.com"),
            ("guizhouxinfu.com", "notguizhouxinfu.com"),
            ("guizhouxinfu.com", ""),
            ("", "guizhouxinfu.com"),
            ("   ", "guizhouxinfu.com"),
            ("guizhouxinfu.com", "   "),
            ("guizhouxinfu.com", "*."),
            ("guizhouxinfu.com", "."),
        ] {
            let err = challenge_record(zone, identifier)
                .expect_err("invalid identifier must be rejected");
            assert!(
                matches!(err, SslError::Acme(_) | SslError::State(_)),
                "unexpected error variant: {err}"
            );
        }
    }

    #[tokio::test]
    async fn add_txt_records_cleans_up_already_added_on_failure_and_on_cancel() {
        // Success path: adds all records in order with the given zone/ttl.
        let dns = MockDns::new();
        let cancel = CancellationToken::new();
        let records = records();
        let ids = add_txt_records(
            &dns,
            "guizhouxinfu.com",
            600,
            &records,
            &cancel,
            Duration::from_millis(200),
        )
        .await
        .expect("add records should succeed");
        assert_eq!(ids, vec!["id-1", "id-2", "id-3"]);
        assert_eq!(
            dns.add_calls(),
            records
                .iter()
                .map(|record| AddCall {
                    zone: "guizhouxinfu.com".to_string(),
                    rr: record.rr.clone(),
                    value: record.value.clone(),
                    ttl: 600,
                })
                .collect::<Vec<_>>()
        );
        assert!(dns.delete_calls().is_empty());

        // Failure on the 2nd add deletes the 1st record and returns the original error.
        let dns = MockDns::new();
        dns.configure(|config| config.fail_add_call = Some(2));
        let cancel = CancellationToken::new();
        let err = add_txt_records(
            &dns,
            "guizhouxinfu.com",
            600,
            &records,
            &cancel,
            Duration::from_millis(200),
        )
        .await
        .expect_err("2nd add must fail");
        assert!(matches!(err, SslError::Dns(_)));
        assert_eq!(dns.add_calls().len(), 2, "must stop after failure");
        assert_eq!(
            dns.delete_calls(),
            vec![("guizhouxinfu.com".to_string(), "id-1".to_string())]
        );

        // Cancel during the 1st add: cleanup deletes the already-added record and
        // the 2nd record is never added.
        let dns = MockDns::new();
        let cancel = CancellationToken::new();
        dns.configure(|config| {
            config.cancel_on_add_call = Some(1);
            config.cancel_token = Some(cancel.clone());
        });
        let err = add_txt_records(
            &dns,
            "guizhouxinfu.com",
            600,
            &records,
            &cancel,
            Duration::from_millis(200),
        )
        .await
        .expect_err("cancel must fail");
        assert!(matches!(err, SslError::Cancelled));
        assert_eq!(dns.add_calls().len(), 1, "must not add after cancel");
        assert_eq!(
            dns.delete_calls(),
            vec![("guizhouxinfu.com".to_string(), "id-1".to_string())]
        );

        // Cancel before the 1st add: nothing added and nothing to delete.
        let dns = MockDns::new();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = add_txt_records(
            &dns,
            "guizhouxinfu.com",
            600,
            &records,
            &cancel,
            Duration::from_millis(200),
        )
        .await
        .expect_err("pre-cancelled call must fail");
        assert!(matches!(err, SslError::Cancelled));
        assert!(dns.add_calls().is_empty());
        assert!(dns.delete_calls().is_empty());

        // Cancel during the final add: the just-added record is cleaned up too.
        let dns = MockDns::new();
        let cancel = CancellationToken::new();
        dns.configure(|config| {
            config.cancel_on_add_call = Some(2);
            config.cancel_token = Some(cancel.clone());
        });
        let two_records = records[..2].to_vec();
        let err = add_txt_records(
            &dns,
            "guizhouxinfu.com",
            600,
            &two_records,
            &cancel,
            Duration::from_millis(200),
        )
        .await
        .expect_err("cancel on final add must fail");
        assert!(matches!(err, SslError::Cancelled));
        assert_eq!(dns.add_calls().len(), 2);
        assert_eq!(
            dns.delete_calls(),
            vec![
                ("guizhouxinfu.com".to_string(), "id-1".to_string()),
                ("guizhouxinfu.com".to_string(), "id-2".to_string()),
            ]
        );
    }

    #[tokio::test]
    async fn cleanup_txt_records_continues_after_failures_and_bounds_time() {
        let dns = MockDns::new();
        dns.configure(|config| {
            config.fail_delete_ids.insert("id-1".to_string());
        });
        let ids = vec!["id-1".to_string(), "id-2".to_string(), "id-3".to_string()];
        let failed =
            cleanup_txt_records(&dns, "guizhouxinfu.com", &ids, Duration::from_secs(1)).await;
        assert_eq!(failed, 1, "only id-1 should be counted as failed");
        assert_eq!(
            dns.delete_calls(),
            vec![
                ("guizhouxinfu.com".to_string(), "id-1".to_string()),
                ("guizhouxinfu.com".to_string(), "id-2".to_string()),
                ("guizhouxinfu.com".to_string(), "id-3".to_string()),
            ],
            "all records must be attempted despite a failure"
        );

        // Empty ids: nothing to do, no calls.
        let dns = MockDns::new();
        assert_eq!(
            cleanup_txt_records(&dns, "guizhouxinfu.com", &[], Duration::from_millis(50)).await,
            0
        );
        assert!(dns.delete_calls().is_empty());

        // Slow delete: overall deadline bounds the call and remaining ids count as failed.
        let dns = MockDns::new();
        dns.configure(|config| {
            config.slow_delete_ids.insert("slow-1".to_string());
            config.slow_delete_ids.insert("id-2".to_string());
            config.slow_delete_delay = Some(Duration::from_secs(5));
        });
        let ids = vec!["slow-1".to_string(), "id-2".to_string()];
        let started = Instant::now();
        let failed =
            cleanup_txt_records(&dns, "guizhouxinfu.com", &ids, Duration::from_millis(50)).await;
        let elapsed = started.elapsed();
        assert_eq!(
            failed, 2,
            "timed-out record and remaining record count as failed"
        );
        assert!(
            elapsed < Duration::from_millis(500),
            "cleanup must be bounded by timeout, took {elapsed:?}"
        );
        assert_eq!(
            dns.delete_calls(),
            vec![("guizhouxinfu.com".to_string(), "slow-1".to_string())],
            "remaining records must not be awaited after deadline"
        );

        // A zero timeout exhausts the deadline before any record is attempted.
        let dns = MockDns::new();
        let zero_ids = vec!["zero-1".to_string(), "zero-2".to_string()];
        let failed = cleanup_txt_records(&dns, "guizhouxinfu.com", &zero_ids, Duration::ZERO).await;
        assert_eq!(failed, 2);
        assert!(dns.delete_calls().is_empty());

        // Each call gets a fresh deadline: a fast delete still succeeds afterwards.
        let dns = MockDns::new();
        let fast_ids = vec!["id-9".to_string()];
        let failed = cleanup_txt_records(
            &dns,
            "guizhouxinfu.com",
            &fast_ids,
            Duration::from_millis(50),
        )
        .await;
        assert_eq!(failed, 0);
    }

    #[test]
    fn acme_issuer_config_defaults_match_spec() {
        let cfg = AcmeIssuerConfig::new(
            std::path::PathBuf::from("data"),
            Some("ops@example.com".to_string()),
            None,
        );
        assert_eq!(cfg.data_dir, std::path::PathBuf::from("data"));
        assert_eq!(cfg.email.as_deref(), Some("ops@example.com"));
        assert_eq!(cfg.directory, None);
        assert_eq!(cfg.wait_timeout, Duration::from_secs(120));
        assert_eq!(cfg.poll_interval, Duration::from_secs(2));
        assert_eq!(cfg.order_timeout, Duration::from_secs(180));
        assert_eq!(cfg.cleanup_timeout, Duration::from_secs(15));
        assert_eq!(cfg.http01_challenges.lookup("missing"), None);
        assert_eq!(cfg.tls_alpn01_challenges.lookup("missing"), None);
        assert_eq!(resolved_directory(&cfg), DEFAULT_ACME_DIRECTORY.to_string());

        let empty = AcmeIssuerConfig::new(
            std::path::PathBuf::from("data"),
            None,
            Some("   ".to_string()),
        );
        assert_eq!(
            resolved_directory(&empty),
            DEFAULT_ACME_DIRECTORY.to_string()
        );

        let custom = AcmeIssuerConfig::new(
            std::path::PathBuf::from("data"),
            None,
            Some("https://acme.test/directory".to_string()),
        );
        assert_eq!(resolved_directory(&custom), "https://acme.test/directory");
    }

    #[tokio::test]
    async fn issue_http01_completes_order_and_cleans_tokens() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
        let store = Arc::new(Http01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "http-01";
        let fake = FakeAcmeHttp::new_with_http01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let issued = issuer
            .issue(IssueChallenge::Http01, &domains, &cancel)
            .await
            .expect("http-01 issuance should succeed");

        assert!(!issued.cert_pem.is_empty());
        assert!(fake.finalize_called());
        assert_eq!(fake.challenge_ready_calls(), 2);
        let observed = fake.http01_observed();
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[0].0, "token-1");
        assert!(observed[0].1.starts_with("token-1."));
        assert!(observed[0].1.len() > "token-1.".len());
        assert_eq!(observed[1].0, "token-2");
        assert!(observed[1].1.starts_with("token-2."));
        assert_eq!(store.lookup("token-1"), None);
        assert_eq!(store.lookup("token-2"), None);
        assert!(dns.add_calls().is_empty(), "http-01 must not add TXT");
    }

    #[tokio::test]
    async fn issue_http01_rejects_wildcard_domains() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["*.example.com".to_string()];
        let store = Arc::new(Http01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "http-01";
        let fake = FakeAcmeHttp::new_with_http01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::Http01, &domains, &cancel)
            .await;
        let err = expect_issue_error(result, "wildcard http-01 must fail");
        assert!(err.to_string().contains("wildcard"), "{err}");
        assert_eq!(store.lookup("token-1"), None);
    }

    #[tokio::test]
    async fn issue_http01_errors_when_dns01_only_offered() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string()];
        let store = Arc::new(Http01ChallengeStore::new());
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::Http01, &domains, &cancel)
            .await;
        let err = expect_issue_error(result, "missing http-01 challenge must fail");
        assert!(
            err.to_string().contains("no http-01 challenge offered"),
            "{err}"
        );
        assert_eq!(store.lookup("token-1"), None);
    }

    #[tokio::test]
    async fn issue_http01_cleans_tokens_when_challenge_ready_fails() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
        let store = Arc::new(Http01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "http-01";
        fake_cfg.challenge_ready_fails = true;
        let fake = FakeAcmeHttp::new_with_http01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::Http01, &domains, &cancel)
            .await;
        expect_issue_error(result, "challenge ready failure must fail issuance");
        assert_eq!(store.lookup("token-1"), None);
        assert_eq!(store.lookup("token-2"), None);
    }

    #[tokio::test]
    async fn issue_http01_cleans_tokens_on_order_timeout() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
        let store = Arc::new(Http01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "http-01";
        fake_cfg.order_never_ready = true;
        let fake = FakeAcmeHttp::new_with_http01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let mut cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
        cfg.order_timeout = Duration::from_millis(80);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::Http01, &domains, &cancel)
            .await;
        let err = expect_issue_error(result, "never-ready order must time out");
        assert!(err.to_string().contains("timed out"), "{err}");
        assert_eq!(store.lookup("token-1"), None);
        assert_eq!(store.lookup("token-2"), None);
    }

    #[tokio::test]
    async fn issue_http01_cleans_tokens_on_cancel() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string()];
        let store = Arc::new(Http01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "http-01";
        fake_cfg.stall_path = Some("/chal/1".to_string());
        let fake = FakeAcmeHttp::new_with_http01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
        let issuer = Arc::new(test_issuer(cfg, &lookup, &fake));
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let task_issuer = issuer.clone();
        let task_domains = domains.clone();
        let task = tokio::spawn(async move {
            task_issuer
                .issue(IssueChallenge::Http01, &task_domains, &task_cancel)
                .await
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while store.lookup("token-1").is_none() {
            assert!(Instant::now() < deadline, "token was never registered");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
        let result = task.await.expect("issue task join");
        assert!(matches!(result, Err(SslError::Cancelled)));
        assert_eq!(store.lookup("token-1"), None);
    }

    #[tokio::test]
    async fn issue_tls_alpn01_completes_order_and_cleans_tokens() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
        let store = Arc::new(TlsAlpn01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "tls-alpn-01";
        let fake = FakeAcmeHttp::new_with_tls_alpn01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_tls_alpn01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let issued = issuer
            .issue(IssueChallenge::TlsAlpn01, &domains, &cancel)
            .await
            .expect("tls-alpn-01 issuance should succeed");

        assert!(!issued.cert_pem.is_empty());
        assert!(fake.finalize_called());
        assert_eq!(fake.challenge_ready_calls(), 2);
        let observed = fake.tls_alpn01_observed();
        assert_eq!(observed.len(), 2);
        assert_eq!(observed[0].0, "example.com");
        assert_eq!(observed[1].0, "www.example.com");
        assert_ne!(observed[0].1, [0u8; 32]);
        assert_ne!(observed[0].1, observed[1].1);
        assert_eq!(store.lookup("example.com"), None);
        assert_eq!(store.lookup("www.example.com"), None);
        assert!(dns.add_calls().is_empty(), "tls-alpn-01 must not add TXT");
    }

    #[tokio::test]
    async fn issue_tls_alpn01_rejects_wildcard_domains() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["*.example.com".to_string()];
        let store = Arc::new(TlsAlpn01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "tls-alpn-01";
        let fake = FakeAcmeHttp::new_with_tls_alpn01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_tls_alpn01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::TlsAlpn01, &domains, &cancel)
            .await;
        let err = expect_issue_error(result, "wildcard tls-alpn-01 must fail");
        assert!(err.to_string().contains("wildcard"), "{err}");
        assert_eq!(store.lookup("example.com"), None);
    }

    #[tokio::test]
    async fn issue_tls_alpn01_errors_when_dns01_only_offered() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string()];
        let store = Arc::new(TlsAlpn01ChallengeStore::new());
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_tls_alpn01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::TlsAlpn01, &domains, &cancel)
            .await;
        let err = expect_issue_error(result, "missing tls-alpn-01 challenge must fail");
        assert!(
            err.to_string()
                .contains("no tls-alpn-01 challenge offered"),
            "{err}"
        );
        assert_eq!(store.lookup("example.com"), None);
    }

    #[tokio::test]
    async fn issue_tls_alpn01_cleans_tokens_when_challenge_ready_fails() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
        let store = Arc::new(TlsAlpn01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "tls-alpn-01";
        fake_cfg.challenge_ready_fails = true;
        let fake = FakeAcmeHttp::new_with_tls_alpn01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_tls_alpn01_challenges(store.clone());
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::TlsAlpn01, &domains, &cancel)
            .await;
        expect_issue_error(result, "challenge ready failure must fail issuance");
        assert_eq!(store.lookup("example.com"), None);
        assert_eq!(store.lookup("www.example.com"), None);
    }

    #[tokio::test]
    async fn issue_tls_alpn01_cleans_tokens_on_order_timeout() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
        let store = Arc::new(TlsAlpn01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "tls-alpn-01";
        fake_cfg.order_never_ready = true;
        let fake = FakeAcmeHttp::new_with_tls_alpn01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let mut cfg = acme_test_config(dir.path()).with_tls_alpn01_challenges(store.clone());
        cfg.order_timeout = Duration::from_millis(80);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let result = issuer
            .issue(IssueChallenge::TlsAlpn01, &domains, &cancel)
            .await;
        let err = expect_issue_error(result, "never-ready order must time out");
        assert!(err.to_string().contains("timed out"), "{err}");
        assert_eq!(store.lookup("example.com"), None);
        assert_eq!(store.lookup("www.example.com"), None);
    }

    #[tokio::test]
    async fn issue_tls_alpn01_cleans_tokens_on_cancel() {
        let dir = tempdir().expect("tempdir");
        let domains = vec!["example.com".to_string()];
        let store = Arc::new(TlsAlpn01ChallengeStore::new());
        let mut fake_cfg = fake_acme_config(&domains);
        fake_cfg.challenge_type = "tls-alpn-01";
        fake_cfg.stall_path = Some("/chal/1".to_string());
        let fake = FakeAcmeHttp::new_with_tls_alpn01_store(fake_cfg, store.clone());
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let cfg = acme_test_config(dir.path()).with_tls_alpn01_challenges(store.clone());
        let issuer = Arc::new(test_issuer(cfg, &lookup, &fake));
        let cancel = CancellationToken::new();
        let task_cancel = cancel.clone();
        let task_issuer = issuer.clone();
        let task_domains = domains.clone();
        let task = tokio::spawn(async move {
            task_issuer
                .issue(IssueChallenge::TlsAlpn01, &task_domains, &task_cancel)
                .await
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        while store.lookup("example.com").is_none() {
            assert!(Instant::now() < deadline, "digest was never registered");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
        let result = task.await.expect("issue task join");
        assert!(matches!(result, Err(SslError::Cancelled)));
        assert_eq!(store.lookup("example.com"), None);
    }

    #[tokio::test]
    async fn issue_completes_dns01_order_and_cleans_txt_records() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();

        let issued = issuer
            .issue(
                IssueChallenge::Dns01 {
                    dns: &dns,
                    zone: "guizhouxinfu.com",
                    ttl: 600,
                },
                &domains,
                &cancel,
            )
            .await
            .expect("issuance should succeed");

        assert!(!issued.cert_pem.is_empty());
        assert!(!issued.key_pem.is_empty());
        assert!(
            issued.key_pem.contains("PRIVATE KEY"),
            "finalize must return a private key PEM"
        );
        assert_eq!(
            issued.not_after,
            cert_not_after(&fake.state.lock().expect("fake lock").config.cert_pem)
        );
        let now = OffsetDateTime::now_utc();
        assert!(
            (now - issued.issued_at).whole_seconds().abs() < 10,
            "issued_at should be close to now"
        );
        assert!(fake.finalize_called(), "order must be finalized");
        assert_eq!(fake.challenge_ready_calls(), 3);

        let add_calls = dns.add_calls();
        assert_eq!(add_calls.len(), 3, "three TXT records must be added");
        assert!(
            add_calls.iter().all(|call| call.zone == "guizhouxinfu.com"
                && call.ttl == 600
                && !call.value.is_empty()),
            "all TXT records must use the zone and passed TTL"
        );
        let root_values: Vec<&str> = add_calls
            .iter()
            .filter(|call| call.rr == "_acme-challenge")
            .map(|call| call.value.as_str())
            .collect();
        assert_eq!(
            root_values.len(),
            2,
            "root and wildcard challenges share one RR with distinct values"
        );
        assert_ne!(
            root_values[0], root_values[1],
            "root and wildcard TXT values must be distinct"
        );
        assert!(
            add_calls
                .iter()
                .any(|call| call.rr == "_acme-challenge.www"),
            "www challenge must use the relative RR"
        );

        let queries = lookup.queries();
        for fqdn in [
            "_acme-challenge.guizhouxinfu.com",
            "_acme-challenge.www.guizhouxinfu.com",
        ] {
            for server in ["ns1.example.com", "ns2.example.com"] {
                assert!(
                    queries.iter().any(|(s, f)| s == server && f == fqdn),
                    "TXT lookup must query {server} for {fqdn}"
                );
            }
        }

        assert_eq!(
            dns.delete_calls(),
            vec![
                ("guizhouxinfu.com".to_string(), "id-1".to_string()),
                ("guizhouxinfu.com".to_string(), "id-2".to_string()),
                ("guizhouxinfu.com".to_string(), "id-3".to_string()),
            ],
            "all added TXT records must be cleaned up after success"
        );
        assert!(
            dir.path().join("data").join("acme-account.key").exists(),
            "account key must be created"
        );
    }

    #[tokio::test]
    async fn issue_skips_valid_authorizations_and_still_finalizes() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let mut fake_cfg = fake_acme_config(&domains);
        for authz in &mut fake_cfg.authz {
            authz.valid = true;
        }
        let fake = FakeAcmeHttp::new(fake_cfg);
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();

        let issued = issuer
            .issue(
                IssueChallenge::Dns01 {
                    dns: &dns,
                    zone: "guizhouxinfu.com",
                    ttl: 600,
                },
                &domains,
                &cancel,
            )
            .await
            .expect("issuance with valid authorizations should succeed");

        assert!(!issued.cert_pem.is_empty());
        assert!(!issued.key_pem.is_empty());
        assert!(fake.finalize_called());
        assert_eq!(fake.challenge_ready_calls(), 0);
        assert!(dns.add_calls().is_empty(), "valid authz must not add TXT");
        assert!(
            dns.delete_calls().is_empty(),
            "valid authz must not delete TXT"
        );
        assert!(lookup.queries().is_empty());
    }

    #[tokio::test]
    async fn issue_cleans_txt_on_failure_and_on_partial_add() {
        // Failure when a challenge is set ready: all TXT records must be cleaned up.
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        fake.configure(|config| config.challenge_ready_fails = true);
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();

        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "challenge failure must fail issuance",
        );
        assert!(matches!(err, SslError::Acme(_)));
        let message = err.to_string();
        assert!(message.contains("mock challenge failure"));
        assert!(!fake.finalize_called());
        assert_eq!(dns.add_calls().len(), 3);
        assert_eq!(
            dns.delete_calls(),
            vec![
                ("guizhouxinfu.com".to_string(), "id-1".to_string()),
                ("guizhouxinfu.com".to_string(), "id-2".to_string()),
                ("guizhouxinfu.com".to_string(), "id-3".to_string()),
            ]
        );

        // Order becomes invalid after challenges are ready: cleanup still runs.
        let dir = tempdir().expect("tempdir");
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        fake.configure(|config| config.order_invalid = true);
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();

        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "invalid order must fail issuance",
        );
        assert!(matches!(err, SslError::Acme(_)));
        assert!(!fake.finalize_called());
        assert_eq!(dns.delete_calls().len(), 3);

        // Failure on the second add_txt: the first record is deleted and finalize never runs.
        let dir = tempdir().expect("tempdir");
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        dns.configure(|config| config.fail_add_call = Some(2));
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();

        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "partial add failure must fail issuance",
        );
        assert!(matches!(err, SslError::Dns(_)));
        assert_eq!(dns.add_calls().len(), 2);
        assert_eq!(
            dns.delete_calls(),
            vec![("guizhouxinfu.com".to_string(), "id-1".to_string())]
        );
        assert!(!fake.finalize_called());
        assert_eq!(fake.challenge_ready_calls(), 0);
    }

    #[tokio::test]
    async fn issue_cleans_txt_and_returns_cancelled_when_cancelled_during_wait() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        lookup.set_missing(true);
        let mut cfg = acme_test_config(dir.path());
        cfg.wait_timeout = Duration::from_secs(5);
        cfg.poll_interval = Duration::from_millis(5);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();
        let cancel_task = {
            let token = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(30)).await;
                token.cancel();
            })
        };

        let started = Instant::now();
        let result = issuer
            .issue(
                IssueChallenge::Dns01 {
                    dns: &dns,
                    zone: "guizhouxinfu.com",
                    ttl: 600,
                },
                &domains,
                &cancel,
            )
            .await;
        let elapsed = started.elapsed();
        cancel_task.await.expect("cancel task");

        assert!(matches!(result, Err(SslError::Cancelled)));
        assert!(
            elapsed < Duration::from_secs(2),
            "cancellation must return promptly, took {elapsed:?}"
        );
        assert_eq!(
            dns.delete_calls(),
            vec![
                ("guizhouxinfu.com".to_string(), "id-1".to_string()),
                ("guizhouxinfu.com".to_string(), "id-2".to_string()),
                ("guizhouxinfu.com".to_string(), "id-3".to_string()),
            ]
        );
        assert!(!fake.finalize_called());
    }

    #[tokio::test]
    async fn issue_cleans_txt_when_cancelled_during_verify() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        fake.configure(|config| config.order_refresh_delay = Some(Duration::from_millis(500)));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();
        let cancel_task = {
            let token = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                token.cancel();
            })
        };

        let started = Instant::now();
        let result = issuer
            .issue(
                IssueChallenge::Dns01 {
                    dns: &dns,
                    zone: "guizhouxinfu.com",
                    ttl: 600,
                },
                &domains,
                &cancel,
            )
            .await;
        let elapsed = started.elapsed();
        cancel_task.await.expect("cancel task");

        assert!(matches!(result, Err(SslError::Cancelled)));
        assert!(
            elapsed < Duration::from_millis(400),
            "cancellation must interrupt order polling, took {elapsed:?}"
        );
        assert_eq!(dns.delete_calls().len(), 3);
        assert!(!fake.finalize_called());
    }

    #[tokio::test]
    async fn issue_times_out_waiting_for_txt_and_cleans() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        lookup.set_missing(true);
        let mut cfg = acme_test_config(dir.path());
        cfg.wait_timeout = Duration::from_millis(30);
        cfg.poll_interval = Duration::from_millis(5);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let started = Instant::now();
        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 300,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "missing TXT record must time out",
        );
        let elapsed = started.elapsed();

        assert!(matches!(err, SslError::Acme(_)));
        let message = err.to_string();
        assert!(
            message.contains("_acme-challenge.guizhouxinfu.com") && message.contains("timed out"),
            "timeout error must name the FQDN and timeout: {message}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "wait timeout must be bounded, took {elapsed:?}"
        );
        assert!(
            dns.add_calls().iter().all(|call| call.ttl == 300),
            "custom TTL must be passed through"
        );
        assert_eq!(dns.delete_calls().len(), 3);
        assert!(!fake.finalize_called());
    }

    #[tokio::test]
    async fn wait_for_txt_includes_last_lookup_error_in_timeout() {
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        lookup.set_fail(true);
        let cancel = CancellationToken::new();
        let record = TxtRecord {
            rr: "_acme-challenge".to_string(),
            fqdn: "_acme-challenge.guizhouxinfu.com".to_string(),
            value: "expected-value".to_string(),
        };
        let err = wait_for_txt(
            &record,
            &["ns1.example.com".to_string()],
            &lookup,
            Duration::from_millis(5),
            Duration::from_millis(20),
            &cancel,
        )
        .await
        .expect_err("lookup errors must time out");
        let message = err.to_string();
        assert!(matches!(err, SslError::Acme(_)));
        assert!(message.contains("_acme-challenge.guizhouxinfu.com"));
        assert!(message.contains("timed out"));
        assert!(
            message.contains("mock TXT lookup failure"),
            "timeout should include last lookup error: {message}"
        );
    }

    #[tokio::test]
    async fn email_contact_update_failure_warns_but_issuance_continues() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        fake.configure(|config| config.email_update_status = 500);
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let issuer = test_issuer(acme_test_config(dir.path()), &lookup, &fake);
        let cancel = CancellationToken::new();

        let issued = issuer
            .issue(
                IssueChallenge::Dns01 {
                    dns: &dns,
                    zone: "guizhouxinfu.com",
                    ttl: 600,
                },
                &domains,
                &cancel,
            )
            .await
            .expect("contact update failure must not block issuance");

        assert!(!issued.cert_pem.is_empty());
        assert!(!issued.key_pem.is_empty());
        assert_eq!(fake.account_update_calls(), 1);
        assert_eq!(dns.delete_calls().len(), 3);
    }

    #[tokio::test]
    async fn issue_returns_cancelled_promptly_during_setup_phases() {
        for stall_path in ["/directory", "/acct/1", "/new-order", "/authz/1"] {
            let dir = tempdir().expect("tempdir");
            let domains = default_domains();
            let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
            fake.configure(|config| config.stall_path = Some(stall_path.to_string()));
            let dns = MockDns::new();
            let lookup = FakeTxtLookup::new(&dns);
            let mut cfg = acme_test_config(dir.path());
            cfg.wait_timeout = Duration::from_secs(5);
            let issuer = test_issuer(cfg, &lookup, &fake);
            let cancel = CancellationToken::new();
            let cancel_task = {
                let token = cancel.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    token.cancel();
                })
            };

            let started = Instant::now();
            let result = issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await;
            let elapsed = started.elapsed();
            cancel_task.await.expect("cancel task");

            assert!(
                matches!(result, Err(SslError::Cancelled)),
                "stall at {stall_path} must be cancelled"
            );
            assert!(
                elapsed < Duration::from_secs(1),
                "stall at {stall_path} must cancel promptly, took {elapsed:?}"
            );
            assert!(
                dns.add_calls().is_empty() && dns.delete_calls().is_empty(),
                "stall at {stall_path} must cancel before adding TXT records"
            );
        }
    }

    #[tokio::test]
    async fn issue_order_phase_is_bounded_by_total_order_timeout_and_cleans() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        fake.configure(|config| config.order_never_ready = true);
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let mut cfg = acme_test_config(dir.path());
        cfg.order_timeout = Duration::from_millis(60);
        cfg.poll_interval = Duration::from_millis(5);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let started = Instant::now();
        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "never-ready order must time out",
        );
        let elapsed = started.elapsed();

        assert!(matches!(err, SslError::Acme(_)));
        let message = err.to_string();
        assert!(
            message.contains("timed out"),
            "order timeout error must mention timeout: {message}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "order timeout must be bounded, took {elapsed:?}"
        );
        assert_eq!(dns.add_calls().len(), 3);
        assert_eq!(dns.delete_calls().len(), 3);
        assert!(!fake.finalize_called());
    }

    #[tokio::test]
    async fn issue_order_timeout_bounds_finalize_and_cleans() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        fake.configure(|config| config.stall_path = Some("/finalize/1".to_string()));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        let mut cfg = acme_test_config(dir.path());
        cfg.order_timeout = Duration::from_millis(60);
        cfg.poll_interval = Duration::from_millis(5);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let started = Instant::now();
        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "stalled finalize must time out",
        );
        let elapsed = started.elapsed();

        assert!(matches!(err, SslError::Acme(_)));
        let message = err.to_string();
        assert!(
            message.contains("timed out"),
            "finalize timeout error must mention timeout: {message}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "finalize timeout must be bounded, took {elapsed:?}"
        );
        assert_eq!(dns.add_calls().len(), 3);
        assert_eq!(dns.delete_calls().len(), 3);
    }

    #[tokio::test]
    async fn issue_txt_wait_uses_one_total_deadline_across_records() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        lookup.publish_fqdn_after(
            "_acme-challenge.guizhouxinfu.com",
            Duration::from_millis(120),
        );
        let mut cfg = acme_test_config(dir.path());
        cfg.wait_timeout = Duration::from_millis(200);
        cfg.poll_interval = Duration::from_millis(10);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let started = Instant::now();
        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "missing second record must time out",
        );
        let elapsed = started.elapsed();

        assert!(matches!(err, SslError::Acme(_)));
        let message = err.to_string();
        assert!(
            message.contains("_acme-challenge.www.guizhouxinfu.com")
                && message.contains("timed out"),
            "timeout must name the remaining FQDN: {message}"
        );
        assert!(
            elapsed < Duration::from_millis(280),
            "total TXT wait must be bounded by one wait_timeout, took {elapsed:?}"
        );
        assert_eq!(dns.delete_calls().len(), 3);
        assert!(!fake.finalize_called());
    }

    #[tokio::test]
    async fn issue_fails_fast_on_empty_authoritative_servers_and_cleans() {
        let dir = tempdir().expect("tempdir");
        let domains = default_domains();
        let fake = FakeAcmeHttp::new(fake_acme_config(&domains));
        let dns = MockDns::new();
        dns.configure(|config| config.authoritative_servers = Some(Vec::new()));
        let lookup = FakeTxtLookup::new(&dns);
        let mut cfg = acme_test_config(dir.path());
        cfg.wait_timeout = Duration::from_secs(5);
        let issuer = test_issuer(cfg, &lookup, &fake);
        let cancel = CancellationToken::new();

        let started = Instant::now();
        let err = expect_issue_error(
            issuer
                .issue(
                    IssueChallenge::Dns01 {
                        dns: &dns,
                        zone: "guizhouxinfu.com",
                        ttl: 600,
                    },
                    &domains,
                    &cancel,
                )
                .await,
            "empty authoritative servers must fail",
        );
        let elapsed = started.elapsed();

        assert!(matches!(err, SslError::Dns(_)));
        assert!(err.to_string().contains("authoritative nameservers"));
        assert!(
            elapsed < Duration::from_secs(1),
            "empty server list must fail fast, took {elapsed:?}"
        );
        assert_eq!(dns.add_calls().len(), 3);
        assert_eq!(dns.delete_calls().len(), 3);
        assert!(!fake.finalize_called());
    }

    #[tokio::test]
    async fn wait_for_txt_preserves_last_lookup_error_after_missing_results() {
        let dns = MockDns::new();
        let lookup = FakeTxtLookup::new(&dns);
        lookup.set_fail(true);
        let toggle_task = {
            let lookup = lookup.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                lookup.set_fail(false);
            })
        };
        let cancel = CancellationToken::new();
        let record = TxtRecord {
            rr: "_acme-challenge".to_string(),
            fqdn: "_acme-challenge.guizhouxinfu.com".to_string(),
            value: "expected-value".to_string(),
        };
        let err = wait_for_txt(
            &record,
            &["ns1.example.com".to_string()],
            &lookup,
            Duration::from_millis(5),
            Duration::from_millis(40),
            &cancel,
        )
        .await
        .expect_err("missing value must time out");
        toggle_task.await.expect("toggle task");
        let message = err.to_string();
        assert!(
            message.contains("mock TXT lookup failure"),
            "last lookup error must be preserved across later missing results: {message}"
        );
    }

    #[tokio::test]
    async fn reqwest_acme_client_forwards_requests_and_enforces_timeout() {
        use axum::Router;
        use axum::body::Body;
        use axum::routing::{get, post};

        assert_eq!(ACME_HTTP_TIMEOUT, Duration::from_secs(30));

        let captured_body: Arc<Mutex<Option<Bytes>>> = Arc::new(Mutex::new(None));
        let captured_for_handler = captured_body.clone();
        let router = Router::new()
            .route(
                "/echo",
                post(move |body: Bytes| {
                    let captured = captured_for_handler.clone();
                    async move {
                        *captured.lock().expect("capture lock") = Some(body);
                        let mut response = Response::new(Body::from(r#"{"ok":true}"#));
                        *response.status_mut() = StatusCode::CREATED;
                        response
                            .headers_mut()
                            .insert("Replay-Nonce", "nonce-1".parse().expect("valid header"));
                        response.headers_mut().insert(
                            header::LOCATION,
                            "https://acme.test/acct/1".parse().expect("valid header"),
                        );
                        response
                    }
                }),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    "late"
                }),
            );
        let (base, handle) = crate::test_support::spawn_http(router).await;
        let client = ReqwestAcmeClient::with_timeout(Duration::from_millis(80)).expect("client");

        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("{base}/echo"))
            .header(header::CONTENT_TYPE, "application/jose+json")
            .body(BodyWrapper::from(b"{\"protected\":\"x\"}".to_vec()))
            .expect("request");
        let mut response = client.request(request).await.expect("echo response");
        assert_eq!(response.parts.status, StatusCode::CREATED);
        assert_eq!(
            response
                .parts
                .headers
                .get("Replay-Nonce")
                .and_then(|value| value.to_str().ok()),
            Some("nonce-1")
        );
        assert_eq!(
            response
                .parts
                .headers
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("https://acme.test/acct/1")
        );
        let body = response.body.into_bytes().await.expect("response body");
        assert_eq!(&body[..], br#"{"ok":true}"#);
        assert_eq!(
            captured_body.lock().expect("capture lock").as_deref(),
            Some(&b"{\"protected\":\"x\"}"[..])
        );

        let slow_request = Request::builder()
            .method(Method::GET)
            .uri(format!("{base}/slow"))
            .body(BodyWrapper::<Bytes>::default())
            .expect("request");
        let started = Instant::now();
        let err = client
            .request(slow_request)
            .await
            .err()
            .expect("slow request must time out");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(450),
            "request timeout must fire promptly, took {elapsed:?}"
        );
        let message = err.to_string().to_lowercase();
        assert!(
            message.contains("timed out") || message.contains("timeout"),
            "timeout error should mention timeout: {message}"
        );
        handle.abort();
    }
}
