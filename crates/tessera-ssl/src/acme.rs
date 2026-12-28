// Consumed by the ACME issuer and manager in later tasks; keep the module's
// crate-visible surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use instant_acme::Key;
use rustls_pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_util::sync::CancellationToken;

use crate::SslError;
use crate::dns::DnsProvider;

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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use async_trait::async_trait;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    use super::*;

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
            Ok(Vec::new())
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
}
