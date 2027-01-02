use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use rustls::sign::CertifiedKey;
use rustls_pki_types::CertificateDer;

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: metadata.modified().ok(),
        len: metadata.len(),
    })
}

struct CachedCert {
    cert_stamp: FileStamp,
    key_stamp: FileStamp,
    key: Arc<CertifiedKey>,
}

/// Caches parsed local-deployment certificates by directory and file metadata.
#[derive(Default)]
pub(crate) struct LocalCertCache {
    entries: Mutex<HashMap<PathBuf, CachedCert>>,
}

impl LocalCertCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn load(&self, dir: &Path) -> Option<Arc<CertifiedKey>> {
        let cert_path = dir.join("fullchain.pem");
        let key_path = dir.join("privkey.pem");
        let (Some(cert_stamp), Some(key_stamp)) = (file_stamp(&cert_path), file_stamp(&key_path))
        else {
            self.entries
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(dir);
            return None;
        };
        {
            let entries = self.entries.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(cached) = entries.get(dir)
                && cached.cert_stamp == cert_stamp
                && cached.key_stamp == key_stamp
            {
                return Some(cached.key.clone());
            }
        }
        let Some(key) = load_certified_key(&cert_path, &key_path) else {
            self.entries
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(dir);
            return None;
        };
        let mut entries = self.entries.lock().unwrap_or_else(|err| err.into_inner());
        entries.insert(
            dir.to_path_buf(),
            CachedCert {
                cert_stamp,
                key_stamp,
                key: key.clone(),
            },
        );
        Some(key)
    }
}

#[allow(deprecated)]
fn load_certified_key(cert_path: &Path, key_path: &Path) -> Option<Arc<CertifiedKey>> {
    let cert_pem = std::fs::read(cert_path).ok()?;
    let key_pem = std::fs::read(key_path).ok()?;
    let certs = rustls_pemfile::certs(&mut std::io::Cursor::new(cert_pem))
        .collect::<Result<Vec<CertificateDer<'static>>, _>>()
        .ok()?;
    if certs.is_empty() {
        return None;
    }
    let key = rustls_pemfile::private_key(&mut std::io::Cursor::new(key_pem)).ok()??;
    let provider = rustls::crypto::ring::default_provider();
    let certified = CertifiedKey::from_der(certs, key, &provider).ok()?;
    Some(Arc::new(certified))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::LocalCertCache;

    fn write_cert(dir: &Path, names: &[&str]) {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(
            names.iter().map(|name| name.to_string()).collect::<Vec<_>>(),
        )
        .unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("fullchain.pem"), cert.pem()).unwrap();
        fs::write(dir.join("privkey.pem"), key_pair.serialize_pem()).unwrap();
    }

    #[test]
    fn local_cert_cache_loads_and_refreshes_cert_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("certs").join("app").join("web");
        write_cert(&dir, &["example.com"]);

        let cache = LocalCertCache::new();
        let first = cache.load(&dir).expect("load first certificate");
        let first_der = first.cert[0].as_ref().to_vec();

        write_cert(&dir, &["example.com", "www.example.com"]);
        let second = cache.load(&dir).expect("load refreshed certificate");
        let second_der = second.cert[0].as_ref().to_vec();
        assert_ne!(first_der, second_der);

        fs::write(dir.join("fullchain.pem"), b"not a pem").unwrap();
        assert!(cache.load(&dir).is_none());
        fs::remove_file(dir.join("fullchain.pem")).unwrap();
        assert!(cache.load(&dir).is_none());
    }
}
