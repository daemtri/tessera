// Consumed by the SSL manager in a later task; keep the module's public
// surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::SslError;

pub(crate) const SSL_STATE_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SslCertState {
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub cert_identifier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_cert_identifier: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub not_after: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub issued_at: OffsetDateTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_region: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SslStateFile {
    pub version: u32,
    pub certificates: BTreeMap<String, SslCertState>,
}

impl SslStateFile {
    pub fn empty() -> Self {
        Self {
            version: SSL_STATE_VERSION,
            certificates: BTreeMap::new(),
        }
    }
}

/// Intermediate representation used to distinguish a missing `certificates`
/// key from an explicitly empty map.
#[derive(Deserialize)]
struct RawStateFile {
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    certificates: Option<BTreeMap<String, SslCertState>>,
}

pub(crate) fn load_state(path: &Path) -> Result<Option<SslStateFile>, SslError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(SslError::Io(err.to_string())),
    };
    let raw: RawStateFile = serde_json::from_slice(&bytes)
        .map_err(|err| SslError::State(format!("invalid ssl state JSON: {err}")))?;
    let version = raw
        .version
        .ok_or_else(|| SslError::State("ssl state missing version".to_string()))?;
    if version != SSL_STATE_VERSION {
        return Err(SslError::State(format!(
            "unsupported ssl state version {version}"
        )));
    }
    let certificates = raw
        .certificates
        .ok_or_else(|| SslError::State("ssl state missing certificates".to_string()))?;
    Ok(Some(SslStateFile {
        version,
        certificates,
    }))
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn save_state(path: &Path, state: &SslStateFile) -> Result<(), SslError> {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    if !parent.as_os_str().is_empty() && !parent.exists() {
        fs::create_dir_all(parent).map_err(|err| SslError::Io(err.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                .map_err(|err| SslError::Io(err.to_string()))?;
        }
    }

    let mut normalized = state.clone();
    normalized.version = SSL_STATE_VERSION;
    let mut json = serde_json::to_string_pretty(&normalized)
        .map_err(|err| SslError::State(format!("failed to serialize ssl state: {err}")))?;
    json.push('\n');

    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "ssl-state.json".to_string());
    let pid = std::process::id();

    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut created: Option<(std::path::PathBuf, fs::File)> = None;
    let mut last_error = None;
    for _ in 0..100 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{file_name}.tmp-{pid}-{counter}"));
        match options.open(&candidate) {
            Ok(file) => {
                created = Some((candidate, file));
                break;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {
                last_error = Some(err);
            }
            Err(err) => return Err(SslError::Io(err.to_string())),
        }
    }
    let Some((temp_path, mut file)) = created else {
        return Err(SslError::Io(format!(
            "failed to create temporary state file: {}",
            last_error
                .map(|err| err.to_string())
                .unwrap_or_else(|| "no unique name available".to_string())
        )));
    };

    let write_result = (|| -> Result<(), SslError> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))
                .map_err(|err| SslError::Io(err.to_string()))?;
        }
        file.write_all(json.as_bytes())
            .map_err(|err| SslError::Io(err.to_string()))?;
        file.sync_all()
            .map_err(|err| SslError::Io(err.to_string()))?;
        Ok(())
    })();
    // Close the handle before renaming so replacement works on all platforms.
    drop(file);

    let result = match write_result {
        Ok(()) => fs::rename(&temp_path, path).map_err(|err| SslError::Io(err.to_string())),
        Err(err) => Err(err),
    };
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY_JSON: &str = r#"{
  "version": 2,
  "certificates": {
    "guizhouxinfu/website": {
      "domains": ["guizhouxinfu.com", "www.guizhouxinfu.com", "*.guizhouxinfu.com"],
      "cert_identifier": "29367949-cn-hangzhou",
      "not_after": "2027-03-27T13:19:11Z",
      "issued_at": "2026-12-27T14:17:45.698434925Z"
    }
  }
}"#;

    #[test]
    fn loads_legacy_v2_state_without_deploy_fields_and_roundtrips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ssl-state.json");
        std::fs::write(&path, LEGACY_JSON).expect("write legacy state");

        let loaded = load_state(&path)
            .expect("load state")
            .expect("state should exist");
        assert_eq!(loaded.version, SSL_STATE_VERSION);
        let cert = loaded
            .certificates
            .get("guizhouxinfu/website")
            .expect("certificate entry");
        assert_eq!(
            cert.domains,
            vec![
                "guizhouxinfu.com",
                "www.guizhouxinfu.com",
                "*.guizhouxinfu.com"
            ]
        );
        assert_eq!(cert.cert_identifier, "29367949-cn-hangzhou");
        assert_eq!(cert.previous_cert_identifier, None);
        assert_eq!(cert.deploy_driver, None);
        assert_eq!(cert.deploy_region, None);
        assert_eq!(cert.issued_at.nanosecond(), 698_434_925);
        assert_eq!(cert.not_after.year(), 2027);
        assert_eq!(cert.not_after.month() as u8, 3);
        assert_eq!(cert.not_after.day(), 27);
        assert_eq!(cert.not_after.hour(), 13);
        assert_eq!(cert.not_after.minute(), 19);
        assert_eq!(cert.not_after.second(), 11);

        save_state(&path, &loaded).expect("save state");
        let written = std::fs::read_to_string(&path).expect("read saved state");
        assert!(written.contains(".698434925Z"), "fractional nanos kept");
        assert!(
            !written.contains("previous_cert_identifier"),
            "None previous omitted"
        );
        assert!(!written.contains("deploy_driver"), "None driver omitted");
        assert!(!written.contains("deploy_region"), "None region omitted");

        let reloaded = load_state(&path)
            .expect("reload state")
            .expect("state should exist");
        assert_eq!(reloaded, loaded);
    }

    #[test]
    fn roundtrips_optional_state_fields_with_v2_field_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ssl-state.json");
        let mut state = SslStateFile::empty();
        state.certificates.insert(
            "site/cert".to_string(),
            SslCertState {
                domains: vec!["example.com".to_string()],
                cert_identifier: "cert-new".to_string(),
                previous_cert_identifier: Some("cert-old".to_string()),
                not_after: OffsetDateTime::from_unix_timestamp(1_800_000_000)
                    .expect("valid timestamp"),
                issued_at: OffsetDateTime::from_unix_timestamp(1_700_000_000)
                    .expect("valid timestamp"),
                deploy_driver: Some("aliyun-alb".to_string()),
                deploy_region: Some("cn-hangzhou".to_string()),
            },
        );

        save_state(&path, &state).expect("save state");
        let written = std::fs::read_to_string(&path).expect("read saved state");
        assert!(written.contains("\"previous_cert_identifier\": \"cert-old\""));
        assert!(written.contains("\"deploy_driver\": \"aliyun-alb\""));
        assert!(written.contains("\"deploy_region\": \"cn-hangzhou\""));
        assert_eq!(load_state(&path).expect("load").as_ref(), Some(&state));
    }

    #[test]
    fn save_state_writes_pretty_0600_json_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        let path = data_dir.join("ssl-state.json");

        save_state(&path, &SslStateFile::empty()).expect("save state");

        let written = std::fs::read_to_string(&path).expect("read saved state");
        assert!(written.starts_with('{'));
        assert!(written.ends_with('\n'));
        assert!(!written.ends_with("\n\n"));
        assert!(written.contains("\n  \"version\": 2,"));
        let entries: Vec<_> = std::fs::read_dir(&data_dir)
            .expect("read data dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("ssl-state.json")]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file_mode = std::fs::metadata(&path)
                .expect("state metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(file_mode, 0o600);
            let dir_mode = std::fs::metadata(&data_dir)
                .expect("data dir metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
    }

    #[test]
    fn load_state_handles_missing_corrupt_version_and_missing_certificates() {
        let dir = tempfile::tempdir().expect("tempdir");

        let missing = load_state(&dir.path().join("does-not-exist.json")).expect("missing ok");
        assert!(missing.is_none());

        let corrupt = dir.path().join("corrupt.json");
        std::fs::write(&corrupt, "{not json").expect("write corrupt");
        assert!(matches!(load_state(&corrupt), Err(SslError::State(_))));

        let wrong_version = dir.path().join("v1.json");
        std::fs::write(&wrong_version, r#"{"version": 1, "certificates": {}}"#).expect("write v1");
        assert!(matches!(
            load_state(&wrong_version),
            Err(SslError::State(_))
        ));

        let missing_certs = dir.path().join("no-certs.json");
        std::fs::write(&missing_certs, r#"{"version": 2}"#).expect("write no-certs");
        assert!(matches!(
            load_state(&missing_certs),
            Err(SslError::State(_))
        ));
    }
}
