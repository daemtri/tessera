use std::collections::HashMap;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

use crate::TlsAlpnChallengeLookup;
use crate::registry::SiteRegistry;
use crate::router::normalize_host;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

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

struct AcmeTlsResolver {
    registry: Arc<SiteRegistry>,
    tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>,
    local_cache: LocalCertCache,
}

impl fmt::Debug for AcmeTlsResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AcmeTlsResolver")
            .field("has_tls_alpn", &self.tls_alpn_challenges.is_some())
            .finish_non_exhaustive()
    }
}

impl ResolvesServerCert for AcmeTlsResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let domain = normalize_host(client_hello.server_name()?);
        if domain.is_empty() {
            return None;
        }
        let offers_acme = client_hello
            .alpn()
            .is_some_and(|mut protocols| protocols.any(|protocol| protocol == b"acme-tls/1"));
        if offers_acme {
            let lookup = self.tls_alpn_challenges.as_ref()?;
            let digest = lookup.lookup(&domain)?;
            return build_acme_challenge_key(&domain, &digest).ok();
        }
        let dir = self.registry.local_certificate_dir_for(&domain)?;
        self.local_cache.load(&dir)
    }
}

fn build_acme_challenge_key(domain: &str, digest: &[u8; 32]) -> Result<Arc<CertifiedKey>, String> {
    let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|err| err.to_string())?;
    let mut params =
        rcgen::CertificateParams::new(vec![domain.to_string()]).map_err(|err| err.to_string())?;
    params
        .custom_extensions
        .push(rcgen::CustomExtension::new_acme_identifier(digest));
    let cert = params
        .self_signed(&key_pair)
        .map_err(|err| err.to_string())?;
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivatePkcs8KeyDer::from(key_pair.serialize_der());
    let signing_key =
        rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(key_der))
            .map_err(|err| err.to_string())?;
    Ok(Arc::new(CertifiedKey::new(vec![cert_der], signing_key)))
}

#[allow(deprecated)]
pub(crate) fn build_tls_server_config(
    registry: Arc<SiteRegistry>,
    tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>,
) -> Result<Arc<ServerConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let resolver = Arc::new(AcmeTlsResolver {
        registry,
        tls_alpn_challenges,
        local_cache: LocalCertCache::new(),
    });
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| err.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    config.alpn_protocols = vec![b"acme-tls/1".to_vec(), b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn accept_error_backoff(err: &std::io::Error) -> Duration {
    tracing::warn!(error = %err, "https accept failed; retrying");
    Duration::from_millis(50)
}

pub(crate) async fn serve_https(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        while connections.try_join_next().is_some() {}
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                match accepted {
                    Ok((tcp, peer)) => {
                        let acceptor = acceptor.clone();
                        let router = router.clone();
                        let conn_shutdown = shutdown.clone();
                        connections.spawn(handle_tls_connection(
                            tcp, peer, acceptor, router, conn_shutdown,
                        ));
                    }
                    Err(err) => {
                        let delay = accept_error_backoff(&err);
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }
    while let Some(result) = connections.join_next().await {
        if let Err(err) = result
            && err.is_panic()
        {
            tracing::warn!(error = %err, "https connection task panicked");
        }
    }
}

async fn handle_tls_connection(
    tcp: TcpStream,
    peer: SocketAddr,
    acceptor: TlsAcceptor,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    if *shutdown.borrow() {
        return;
    }
    let tls = match tokio::select! {
        _ = shutdown.changed() => return,
        result = tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)) => result,
    } {
        Ok(Ok(tls)) => tls,
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "https tls handshake failed");
            return;
        }
        Err(_) => {
            tracing::debug!("https tls handshake timed out");
            return;
        }
    };
    if tls.get_ref().1.alpn_protocol() == Some(b"acme-tls/1") {
        return;
    }
    if *shutdown.borrow() {
        return;
    }
    let service =
        hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
            let router = router.clone();
            async move {
                req.extensions_mut()
                    .insert(axum::extract::ConnectInfo(peer));
                router.oneshot(req.map(axum::body::Body::new)).await
            }
        });
    let builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
    let conn = builder.serve_connection_with_upgrades(TokioIo::new(tls), service);
    tokio::pin!(conn);
    tokio::select! {
        _ = &mut conn => {}
        _ = shutdown.changed() => {
            conn.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut conn).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::Duration;

    use super::{LocalCertCache, accept_error_backoff};

    #[test]
    fn accept_errors_are_transient_with_backoff() {
        let err = std::io::Error::new(std::io::ErrorKind::ConnectionAborted, "transient");
        let delay = accept_error_backoff(&err);
        assert!(delay >= Duration::from_millis(10));
        assert!(delay <= Duration::from_secs(1));
    }

    fn write_cert(dir: &Path, names: &[&str]) {
        let key_pair = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>(),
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
