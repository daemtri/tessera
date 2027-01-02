use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use sha2::{Digest, Sha256};

use crate::deploy::{CertificateDeployer, IssuedCertificate};
use crate::{SslError, SslTarget};

const FULLCHAIN_NAME: &str = "fullchain.pem";
const PRIVKEY_NAME: &str = "privkey.pem";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) struct LocalDeployer {
    data_dir: PathBuf,
}

impl LocalDeployer {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn cert_dir(&self, target: &SslTarget) -> PathBuf {
        self.data_dir
            .join("certs")
            .join(&target.site_id)
            .join(&target.name)
    }

    fn local_fingerprint(cert_pem: &str) -> String {
        let digest = Sha256::digest(cert_pem.as_bytes());
        let mut hex = String::with_capacity(64);
        for byte in digest {
            use std::fmt::Write as _;
            write!(&mut hex, "{byte:02x}").expect("writing hex to String cannot fail");
        }
        format!("local:{hex}")
    }

    fn provision_files(
        &self,
        target: &SslTarget,
        issued: &IssuedCertificate,
        rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
    ) -> Result<String, SslError> {
        let dir = self.cert_dir(target);
        ensure_cert_dir(&dir)?;

        let cert_path = dir.join(FULLCHAIN_NAME);
        let key_path = dir.join(PRIVKEY_NAME);

        let cert_tmp = write_temp_file(&dir, FULLCHAIN_NAME, &issued.cert_pem, 0o644)?;
        let key_tmp = match write_temp_file(&dir, PRIVKEY_NAME, &issued.key_pem, 0o600) {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&cert_tmp);
                return Err(err);
            }
        };

        let token = next_token();
        let cert_backup = dir.join(format!(".bak-{token}-{FULLCHAIN_NAME}"));
        let key_backup = dir.join(format!(".bak-{token}-{PRIVKEY_NAME}"));

        let mut cert_backed_up = false;
        let mut key_backed_up = false;
        let mut cert_installed = false;
        let mut key_installed = false;

        let outcome: Result<(), SslError> = (|| {
            if path_exists(&cert_path)? {
                fs::rename(&cert_path, &cert_backup)
                    .map_err(|err| io_err("backup fullchain", err))?;
                cert_backed_up = true;
            }
            if path_exists(&key_path)? {
                fs::rename(&key_path, &key_backup).map_err(|err| io_err("backup privkey", err))?;
                key_backed_up = true;
            }
            rename(&cert_tmp, &cert_path).map_err(|err| io_err("install fullchain", err))?;
            cert_installed = true;
            rename(&key_tmp, &key_path).map_err(|err| io_err("install privkey", err))?;
            key_installed = true;
            Ok(())
        })();

        if let Err(err) = outcome {
            rollback_pair(RollbackState {
                cert_path: &cert_path,
                key_path: &key_path,
                cert_backup: &cert_backup,
                key_backup: &key_backup,
                cert_tmp: &cert_tmp,
                key_tmp: &key_tmp,
                cert_backed_up,
                key_backed_up,
                cert_installed,
                key_installed,
            });
            return Err(err);
        }

        if cert_backed_up {
            let _ = remove_if_exists(&cert_backup);
        }
        if key_backed_up {
            let _ = remove_if_exists(&key_backup);
        }

        Ok(Self::local_fingerprint(&issued.cert_pem))
    }
}

struct RollbackState<'a> {
    cert_path: &'a Path,
    key_path: &'a Path,
    cert_backup: &'a Path,
    key_backup: &'a Path,
    cert_tmp: &'a Path,
    key_tmp: &'a Path,
    cert_backed_up: bool,
    key_backed_up: bool,
    cert_installed: bool,
    key_installed: bool,
}

fn rollback_pair(state: RollbackState<'_>) {
    // Restore the previous pair in reverse order without going through the
    // injected install rename hook, so an injected failure cannot block recovery.
    if state.key_installed {
        let _ = fs::remove_file(state.key_path);
    }
    if state.key_backed_up {
        let _ = remove_if_exists(state.key_path);
        let _ = fs::rename(state.key_backup, state.key_path);
    }
    if state.cert_installed {
        let _ = fs::remove_file(state.cert_path);
    }
    if state.cert_backed_up {
        let _ = remove_if_exists(state.cert_path);
        let _ = fs::rename(state.cert_backup, state.cert_path);
    }
    let _ = fs::remove_file(state.cert_tmp);
    let _ = fs::remove_file(state.key_tmp);
}

#[async_trait]
impl CertificateDeployer for LocalDeployer {
    async fn provision(
        &self,
        target: &SslTarget,
        issued: &IssuedCertificate,
    ) -> Result<String, SslError> {
        self.provision_files(target, issued, &|src, dst| fs::rename(src, dst))
    }

    async fn validate(&self, target: &SslTarget, cert_id: &str) -> Result<(), SslError> {
        let dir = self.cert_dir(target);
        let cert_path = dir.join(FULLCHAIN_NAME);
        let key_path = dir.join(PRIVKEY_NAME);

        let fullchain = fs::read_to_string(&cert_path)
            .map_err(|err| SslError::Deploy(format!("local fullchain unreadable: {err}")))?;
        if Self::local_fingerprint(&fullchain) != cert_id {
            return Err(SslError::Deploy(
                "local certificate fingerprint mismatch".to_string(),
            ));
        }

        let metadata = fs::symlink_metadata(&key_path)
            .map_err(|err| SslError::Deploy(format!("local private key unavailable: {err}")))?;
        if !metadata.file_type().is_file() || metadata.len() == 0 {
            return Err(SslError::Deploy(
                "local private key missing or empty".to_string(),
            ));
        }
        Ok(())
    }

    async fn sync(
        &self,
        target: &SslTarget,
        cert_id: &str,
        _previous_id: Option<&str>,
        _other_cert_ids: &BTreeSet<String>,
    ) -> Result<(), SslError> {
        self.validate(target, cert_id).await
    }
}

fn ensure_cert_dir(dir: &Path) -> Result<(), SslError> {
    fs::create_dir_all(dir).map_err(|err| io_err("create certificate directory", err))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|err| io_err("set certificate directory permissions", err))?;
    }
    Ok(())
}

fn write_temp_file(
    dir: &Path,
    logical_name: &str,
    contents: &str,
    mode: u32,
) -> Result<PathBuf, SslError> {
    #[cfg(not(unix))]
    let _ = mode;

    for _ in 0..16 {
        let path = dir.join(format!(".tmp-{}-{logical_name}", next_token()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        match options.open(&path) {
            Ok(mut file) => {
                let result = (|| -> io::Result<()> {
                    file.write_all(contents.as_bytes())?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        file.set_permissions(fs::Permissions::from_mode(mode))?;
                    }
                    file.sync_all()
                })();
                drop(file);
                match result {
                    Ok(()) => return Ok(path),
                    Err(err) => {
                        let _ = fs::remove_file(&path);
                        return Err(io_err(&format!("write temporary {logical_name}"), err));
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(io_err(&format!("create temporary {logical_name}"), err));
            }
        }
    }
    Err(SslError::Io(format!(
        "failed to allocate temporary file for {logical_name}"
    )))
}

fn next_token() -> String {
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

fn path_exists(path: &Path) -> Result<bool, SslError> {
    path.try_exists()
        .map_err(|err| io_err("check existing file", err))
}

fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn io_err(context: &str, err: io::Error) -> SslError {
    SslError::Io(format!("{context}: {err}"))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::Path;

    use tempfile::tempdir;
    use tessera_config::{DeployConfig, DnsConfig};
    use time::OffsetDateTime;

    use super::*;
    use crate::deploy::{DefaultDeployerFactory, DeployerFactory};

    fn fixed_now() -> OffsetDateTime {
        let date = time::Date::from_calendar_date(2026, time::Month::January, 2).unwrap();
        let clock = time::Time::from_hms(3, 4, 5).unwrap();
        time::PrimitiveDateTime::new(date, clock).assume_utc()
    }

    fn make_target(site_id: &str, name: &str) -> SslTarget {
        SslTarget {
            id: format!("{site_id}/{name}"),
            site_id: site_id.to_string(),
            name: name.to_string(),
            domains: vec!["example.com".to_string()],
            challenge: tessera_config::CertificateChallenge::Dns01 {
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
            },
            deploy: DeployConfig::Local,
        }
    }

    fn issued(cert_pem: &str, key_pem: &str) -> IssuedCertificate {
        IssuedCertificate {
            cert_pem: cert_pem.to_string(),
            key_pem: key_pem.to_string(),
            not_after: fixed_now(),
            issued_at: fixed_now(),
        }
    }

    fn cert_dir(data_dir: &Path, site_id: &str, name: &str) -> PathBuf {
        data_dir.join("certs").join(site_id).join(name)
    }

    #[tokio::test]
    async fn provision_writes_fullchain_and_key_with_fingerprint_and_permissions() {
        let temp = tempdir().unwrap();
        let target = make_target("alpha", "web");
        let deployer = LocalDeployer::new(temp.path().to_path_buf());
        let issued = issued("CERT-PEM-SECRET\n", "KEY-PEM-SECRET\n");

        let cert_id = deployer
            .provision(&target, &issued)
            .await
            .expect("provision should succeed");

        let dir = cert_dir(temp.path(), "alpha", "web");
        let cert_path = dir.join("fullchain.pem");
        let key_path = dir.join("privkey.pem");
        assert_eq!(fs::read_to_string(&cert_path).unwrap(), issued.cert_pem);
        assert_eq!(fs::read_to_string(&key_path).unwrap(), issued.key_pem);

        let expected_id = format!(
            "local:{}",
            hex_lower(&sha256_bytes(issued.cert_pem.as_bytes()))
        );
        assert_eq!(cert_id, expected_id);
        assert_eq!(
            cert_id,
            "local:6b2798ba8da46ecc2f175a1d16487a334bbdcfa0361358256b87d068c7512204"
        );

        deployer
            .validate(&target, &cert_id)
            .await
            .expect("freshly provisioned certificate should validate");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(&cert_path).unwrap().permissions().mode() & 0o777,
                0o644
            );
            assert_eq!(
                fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[tokio::test]
    async fn provision_replaces_existing_pair_atomically() {
        let temp = tempdir().unwrap();
        let target = make_target("alpha", "web");
        let deployer = LocalDeployer::new(temp.path().to_path_buf());

        let old_id = deployer
            .provision(&target, &issued("OLD-CERT\n", "OLD-KEY\n"))
            .await
            .expect("initial provision should succeed");

        let new_id = deployer
            .provision(&target, &issued("NEW-CERT\n", "NEW-KEY\n"))
            .await
            .expect("replacement provision should succeed");
        assert_ne!(old_id, new_id);

        let dir = cert_dir(temp.path(), "alpha", "web");
        assert_eq!(
            fs::read_to_string(dir.join("fullchain.pem")).unwrap(),
            "NEW-CERT\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("privkey.pem")).unwrap(),
            "NEW-KEY\n"
        );
        deployer
            .validate(&target, &new_id)
            .await
            .expect("new fingerprint should validate");
        assert!(
            deployer.validate(&target, &old_id).await.is_err(),
            "old fingerprint must no longer validate"
        );

        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "only final files should remain: {names:?}");
        assert!(names.iter().all(|name| !name.starts_with(".tmp-")));
        assert!(names.iter().all(|name| !name.starts_with(".bak-")));
    }

    #[tokio::test]
    async fn provision_rolls_back_when_second_rename_fails() {
        let temp = tempdir().unwrap();
        let target = make_target("alpha", "web");
        let deployer = LocalDeployer::new(temp.path().to_path_buf());

        let old_id = deployer
            .provision(&target, &issued("OLD-CERT\n", "OLD-KEY\n"))
            .await
            .expect("initial provision should succeed");

        let dir = cert_dir(temp.path(), "alpha", "web");
        let cert_path = dir.join("fullchain.pem");
        let key_path = dir.join("privkey.pem");

        let failure = deployer.provision_files(
            &target,
            &issued("NEW-CERT\n", "NEW-KEY\n"),
            &|src: &Path, dst: &Path| {
                let src_name = src.file_name().unwrap().to_string_lossy();
                let dst_name = dst.file_name().unwrap().to_string_lossy();
                if src_name.starts_with(".tmp-") && dst_name == "privkey.pem" {
                    return Err(io::Error::other("injected key rename failure"));
                }
                fs::rename(src, dst)
            },
        );
        assert!(
            matches!(failure, Err(SslError::Io(_)) | Err(SslError::Deploy(_))),
            "expected error, got {failure:?}"
        );

        assert_eq!(fs::read_to_string(&cert_path).unwrap(), "OLD-CERT\n");
        assert_eq!(fs::read_to_string(&key_path).unwrap(), "OLD-KEY\n");
        deployer
            .validate(&target, &old_id)
            .await
            .expect("previous fingerprint should still validate after rollback");

        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names.len(),
            2,
            "no temp or backup files should remain: {names:?}"
        );
        assert!(names.iter().all(|name| !name.starts_with(".tmp-")));
        assert!(names.iter().all(|name| !name.starts_with(".bak-")));
    }

    #[tokio::test]
    async fn validate_detects_missing_mismatch_and_empty_key_and_sync_matches_validate() {
        let temp = tempdir().unwrap();
        let target = make_target("alpha", "web");
        let deployer = LocalDeployer::new(temp.path().to_path_buf());
        let issued = issued("CERT-PEM\n", "KEY-PEM\n");
        let cert_id = deployer.provision(&target, &issued).await.unwrap();

        let dir = cert_dir(temp.path(), "alpha", "web");
        let cert_path = dir.join("fullchain.pem");
        let key_path = dir.join("privkey.pem");
        let saved_cert = fs::read_to_string(&cert_path).unwrap();
        let saved_key = fs::read_to_string(&key_path).unwrap();

        // Missing fullchain.
        fs::remove_file(&cert_path).unwrap();
        let err = deployer.validate(&target, &cert_id).await.unwrap_err();
        assert!(matches!(err, SslError::Deploy(_)));
        fs::write(&cert_path, &saved_cert).unwrap();

        // Modified fullchain.
        fs::write(&cert_path, "TAMPERED-PEM\n").unwrap();
        let err = deployer.validate(&target, &cert_id).await.unwrap_err();
        assert!(matches!(err, SslError::Deploy(_)));
        fs::write(&cert_path, &saved_cert).unwrap();

        // Empty privkey.
        fs::write(&key_path, "").unwrap();
        let err = deployer.validate(&target, &cert_id).await.unwrap_err();
        assert!(matches!(err, SslError::Deploy(_)));

        // Missing privkey.
        fs::remove_file(&key_path).unwrap();
        let err = deployer.validate(&target, &cert_id).await.unwrap_err();
        assert!(matches!(err, SslError::Deploy(_)));
        fs::write(&key_path, &saved_key).unwrap();

        assert!(
            deployer.validate(&target, &cert_id).await.is_ok(),
            "restored pair should validate"
        );
        assert!(
            deployer
                .sync(&target, &cert_id, None, &BTreeSet::new())
                .await
                .is_ok()
        );
        assert!(
            deployer
                .sync(&target, "local:deadbeef", None, &BTreeSet::new())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn factory_creates_local_deployer() {
        let temp = tempdir().unwrap();
        let factory = DefaultDeployerFactory {
            data_dir: temp.path().to_path_buf(),
        };
        let target = make_target("alpha", "web");
        let deployer = factory
            .create(&target)
            .expect("local target should construct");
        let issued = issued("CERT\n", "KEY\n");
        let cert_id = deployer.provision(&target, &issued).await.unwrap();
        deployer.validate(&target, &cert_id).await.unwrap();
    }

    fn sha256_bytes(bytes: &[u8]) -> Vec<u8> {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).to_vec()
    }

    fn hex_lower(bytes: &[u8]) -> String {
        use std::fmt::Write;
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            write!(&mut out, "{byte:02x}").unwrap();
        }
        out
    }
}
