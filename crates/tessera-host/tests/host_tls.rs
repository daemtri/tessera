use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use x509_parser::prelude::{FromDer, GeneralName, X509Certificate};

#[derive(Debug)]
struct CapturingVerifier {
    provider: Arc<CryptoProvider>,
    certs: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl ServerCertVerifier for CapturingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.certs
            .lock()
            .unwrap()
            .push(end_entity.as_ref().to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[allow(deprecated)]
fn client_config(alpn: &[&[u8]]) -> (Arc<rustls::ClientConfig>, Arc<Mutex<Vec<Vec<u8>>>>) {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certs = Arc::new(Mutex::new(Vec::new()));
    let verifier = Arc::new(CapturingVerifier {
        provider: provider.clone(),
        certs: certs.clone(),
    });
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    (Arc::new(config), certs)
}

async fn connect(
    addr: SocketAddr,
    sni: &str,
    alpn: &[&[u8]],
) -> Result<(TlsStream<TcpStream>, Vec<u8>, Option<Vec<u8>>), String> {
    let (config, certs) = client_config(alpn);
    let connector = TlsConnector::from(config);
    let tcp = TcpStream::connect(addr)
        .await
        .map_err(|err| format!("connect: {err}"))?;
    let server_name = ServerName::try_from(sni.to_string()).map_err(|err| format!("sni: {err}"))?;
    let tls = tokio::time::timeout(Duration::from_secs(3), connector.connect(server_name, tcp))
        .await
        .map_err(|_| "handshake timeout".to_string())?
        .map_err(|err| format!("handshake: {err}"))?;
    let negotiated = tls
        .get_ref()
        .1
        .alpn_protocol()
        .map(|protocol| protocol.to_vec());
    let leaf = certs
        .lock()
        .unwrap()
        .last()
        .cloned()
        .ok_or_else(|| "client did not capture a server certificate".to_string())?;
    Ok((tls, leaf, negotiated))
}

async fn http_get(
    tls: &mut TlsStream<TcpStream>,
    host: &str,
    path: &str,
) -> Result<String, String> {
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    tls.write_all(request.as_bytes())
        .await
        .map_err(|err| format!("write: {err}"))?;
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(3), tls.read_to_end(&mut response))
        .await
        .map_err(|_| "response timeout".to_string())?
        .map_err(|err| format!("read: {err}"))?;
    String::from_utf8(response).map_err(|err| format!("response utf8: {err}"))
}

fn free_addr() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

fn write_site(root: &Path, id: &str, host: &str, challenge: &str) -> Vec<u8> {
    let site = root.join("sites").join(id);
    std::fs::create_dir_all(&site).unwrap();
    let cert_section = if challenge == "dns-01" {
        "[certificates.web]\nzone = \"example.com\"\n[certificates.web.dns]\ntype = \"aliyun\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
            .to_string()
    } else {
        format!(
            "[certificates.web]\nchallenge = \"{challenge}\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
        )
    };
    std::fs::write(
        site.join("site.toml"),
        format!(
            "base_url = \"https://{host}\"\n[[domains]]\nhost = \"{host}\"\ncertificate = \"web\"\n{cert_section}"
        ),
    )
    .unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"tls-ok\"; });",
    )
    .unwrap();
    write_local_cert(
        &root.join("data").join("certs").join(id).join("web"),
        &[host],
    )
}

fn write_local_cert(dir: &Path, names: &[&str]) -> Vec<u8> {
    let key = rcgen::KeyPair::generate().unwrap();
    let params = rcgen::CertificateParams::new(
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let cert = params.self_signed(&key).unwrap();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("fullchain.pem"), cert.pem()).unwrap();
    std::fs::write(dir.join("privkey.pem"), key.serialize_pem()).unwrap();
    cert.der().as_ref().to_vec()
}

fn host_config(
    root: &Path,
    http_addr: SocketAddr,
    https_addr: SocketAddr,
    tls_alpn_challenges: Option<Arc<dyn tessera_host::TlsAlpnChallengeLookup>>,
) -> tessera_host::HostConfig {
    tessera_host::HostConfig {
        listen: http_addr,
        https_listen: Some(https_addr),
        base_url: None,
        sites_root: root.join("sites"),
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
        capabilities: Default::default(),
        acme_challenges: None,
        tls_alpn_challenges,
    }
}

#[tokio::test]
async fn https_serves_local_cert_for_dns01_and_http01_sites() {
    let root = tempfile::tempdir().unwrap();
    let dns_cert = write_site(root.path(), "alpha", "tls.example.com", "dns-01");
    let http_cert = write_site(root.path(), "beta", "http01.example.com", "http-01");
    let https_addr = free_addr();
    let config = host_config(root.path(), free_addr(), https_addr, None);
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    for (host, expected) in [
        ("tls.example.com", dns_cert),
        ("http01.example.com", http_cert),
    ] {
        let (mut tls, leaf, alpn) = connect(https_addr, host, &[b"http/1.1"])
            .await
            .unwrap_or_else(|err| panic!("{host}: {err}"));
        assert_eq!(leaf, expected, "{host} certificate mismatch");
        assert_eq!(alpn.as_deref(), Some(b"http/1.1".as_slice()));
        let response = http_get(&mut tls, host, "/api/healthz").await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{host}: {response}");
    }

    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn https_shares_local_certificate_across_path_sites() {
    let root = tempfile::tempdir().unwrap();
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let captured_requests = upstream_requests.clone();
    let (upstream_stop_tx, mut upstream_stop_rx) = tokio::sync::oneshot::channel::<()>();
    let upstream_task = tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                _ = &mut upstream_stop_rx => break,
                accepted = upstream_listener.accept() => accepted,
            };
            let Ok((mut stream, _)) = accepted else {
                break;
            };
            let mut request = Vec::new();
            let mut buf = [0u8; 2048];
            loop {
                match stream.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        request.extend_from_slice(&buf[..read]);
                        if request
                            .windows(4)
                            .any(|window| window == b"\r\n\r\n".as_slice())
                            || request.len() >= 8192
                        {
                            break;
                        }
                    }
                }
            }
            let request_line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .unwrap_or_default()
                .trim()
                .to_string();
            captured_requests.lock().unwrap().push(request_line);
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\nadmin-tls-ok",
                )
                .await;
        }
    });
    let admin = root.path().join("sites").join("admin");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::write(
        admin.join("site.toml"),
        r#"base_url = "https://example.com/admin"
[[domains]]
host = "example.com"
path = "/admin"
certificate = "web"
[certificates.web]
zone = "example.com"
[certificates.web.dns]
type = "aliyun"
[certificates.web.deploy]
driver = "local"
"#,
    )
    .unwrap();
    std::fs::write(
        admin.join("index.js"),
        format!("app.proxy(\"/api/healthz\", {{ upstreams: [\"http://{upstream_addr}\"] }});"),
    )
    .unwrap();
    let cert = write_local_cert(
        &root
            .path()
            .join("data")
            .join("certs")
            .join("admin")
            .join("web"),
        &["example.com"],
    );

    let inkos = root.path().join("sites").join("inkos");
    std::fs::create_dir_all(&inkos).unwrap();
    std::fs::write(
        inkos.join("site.toml"),
        r#"base_url = "https://example.com/inkos"
[[domains]]
host = "example.com"
path = "/inkos"
"#,
    )
    .unwrap();
    std::fs::write(
        inkos.join("index.js"),
        "app.get(\"/hello\", function (ctx) { return ctx.text(200, \"inkos-tls-ok:\" + ctx.path); });",
    )
    .unwrap();

    let https_addr = free_addr();
    let config = host_config(root.path(), free_addr(), https_addr, None);
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    for (path, marker) in [
        ("/admin/api/healthz", "admin-tls-ok"),
        ("/inkos/hello", "inkos-tls-ok:/hello"),
    ] {
        let (mut tls, leaf, alpn) = connect(https_addr, "example.com", &[b"http/1.1"])
            .await
            .unwrap_or_else(|err| panic!("{path}: {err}"));
        assert_eq!(leaf, cert, "{path} certificate mismatch");
        assert_eq!(alpn.as_deref(), Some(b"http/1.1".as_slice()));
        let response = http_get(&mut tls, "example.com", path).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{path}: {response}");
        assert!(response.contains(marker), "{path}: {response}");
    }

    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let _ = upstream_stop_tx.send(());
    upstream_task.await.unwrap();
    let requests = upstream_requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request == "GET /api/healthz HTTP/1.1"),
        "upstream should receive the stripped mount path: {requests:?}"
    );
    assert!(
        requests
            .iter()
            .all(|request| !request.contains("/admin/api/healthz")),
        "upstream must not receive the mount prefix: {requests:?}"
    );
}

#[tokio::test]
async fn https_fails_handshake_for_mounted_site_without_certificate() {
    let root = tempfile::tempdir().unwrap();
    let inkos = root.path().join("sites").join("inkos");
    std::fs::create_dir_all(&inkos).unwrap();
    std::fs::write(
        inkos.join("site.toml"),
        r#"base_url = "https://example.com/inkos"
[[domains]]
host = "example.com"
path = "/inkos"
"#,
    )
    .unwrap();
    std::fs::write(
        inkos.join("index.js"),
        "app.get(\"/\", function () { return \"inkos\"; });",
    )
    .unwrap();

    let https_addr = free_addr();
    let config = host_config(root.path(), free_addr(), https_addr, None);
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    assert!(
        connect(https_addr, "example.com", &[b"http/1.1"])
            .await
            .is_err(),
        "mounted site without local certificate must fail handshake"
    );

    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn https_shutdown_waits_for_inflight_request() {
    let root = tempfile::tempdir().unwrap();
    let upstream_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let started_upstream = started.clone();
    let upstream_task = tokio::spawn(async move {
        let (mut stream, _) = upstream_listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf).await.unwrap();
        started_upstream.notify_one();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nslow")
            .await;
    });

    let site = root.path().join("sites").join("slow");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("site.toml"),
        r#"base_url = "https://tls.example.com"
[[domains]]
host = "tls.example.com"
certificate = "web"
[certificates.web]
zone = "example.com"
[certificates.web.dns]
type = "aliyun"
[certificates.web.deploy]
driver = "local"
"#,
    )
    .unwrap();
    std::fs::write(
        site.join("index.js"),
        format!(r#"app.proxy("/slow", {{ upstreams: ["http://{upstream_addr}"] }});"#),
    )
    .unwrap();
    write_local_cert(
        &root
            .path()
            .join("data")
            .join("certs")
            .join("slow")
            .join("web"),
        &["tls.example.com"],
    );

    let https_addr = free_addr();
    let config = host_config(root.path(), free_addr(), https_addr, None);
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let mut handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    let (mut tls, _, _) = connect(https_addr, "tls.example.com", &[b"http/1.1"])
        .await
        .unwrap();
    tls.write_all(b"GET /slow HTTP/1.1\r\nHost: tls.example.com\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("upstream request should start");
    let _ = shutdown_tx.send(());
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut handle)
            .await
            .is_err(),
        "serve returned before in-flight HTTPS request finished"
    );
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), tls.read_to_end(&mut response))
        .await
        .expect("response timeout")
        .unwrap();
    let text = String::from_utf8_lossy(&response);
    assert!(text.contains("200 OK") && text.contains("slow"), "{text}");
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("serve did not finish")
        .unwrap()
        .unwrap();
    upstream_task.await.unwrap();
}

#[tokio::test]
async fn https_wildcard_cert_and_unknown_sni() {
    let root = tempfile::tempdir().unwrap();
    let _ = write_site(root.path(), "wild", "a.wild.example.com", "http-01");
    // Replace the site config with a wildcard domain and wildcard certificate.
    let site = root.path().join("sites").join("wild");
    std::fs::write(
        site.join("site.toml"),
        r#"base_url = "https://a.wild.example.com"
[[domains]]
host = "*.wild.example.com"
certificate = "web"
[certificates.web]
zone = "wild.example.com"
[certificates.web.dns]
type = "aliyun"
[certificates.web.deploy]
driver = "local"
"#,
    )
    .unwrap();
    let wild_cert = write_local_cert(
        &root
            .path()
            .join("data")
            .join("certs")
            .join("wild")
            .join("web"),
        &["*.wild.example.com"],
    );
    let https_addr = free_addr();
    let config = host_config(root.path(), free_addr(), https_addr, None);
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    let (mut tls, leaf, _) = connect(https_addr, "a.wild.example.com", &[b"http/1.1"])
        .await
        .expect("wildcard SNI handshake");
    assert_eq!(leaf, wild_cert);
    let response = http_get(&mut tls, "a.wild.example.com", "/api/healthz")
        .await
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    assert!(
        connect(https_addr, "other.test", &[b"http/1.1"])
            .await
            .is_err()
    );
    assert!(
        connect(https_addr, "a.b.wild.example.com", &[b"http/1.1"])
            .await
            .is_err()
    );

    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

async fn wait_ready(addr: SocketAddr) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::net::TcpStream::connect(addr).await.is_err() {
        assert!(tokio::time::Instant::now() < deadline, "listener not ready");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn https_reloads_replaced_certificate_without_restart() {
    let root = tempfile::tempdir().unwrap();
    let first = write_site(root.path(), "alpha", "tls.example.com", "dns-01");
    let https_addr = free_addr();
    let config = host_config(root.path(), free_addr(), https_addr, None);
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    let (_, leaf1, _) = connect(https_addr, "tls.example.com", &[b"http/1.1"])
        .await
        .unwrap();
    assert_eq!(leaf1, first);

    let dir = root
        .path()
        .join("data")
        .join("certs")
        .join("alpha")
        .join("web");
    let second = write_local_cert(&dir, &["tls.example.com", "www.tls.example.com"]);
    let (_, leaf2, _) = connect(https_addr, "tls.example.com", &[b"http/1.1"])
        .await
        .unwrap();
    assert_eq!(leaf2, second);
    assert_ne!(leaf1, leaf2);

    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[derive(Debug)]
struct MapLookup {
    entries: Mutex<HashMap<String, [u8; 32]>>,
}

impl MapLookup {
    fn new(domain: &str, digest: [u8; 32]) -> Self {
        Self {
            entries: Mutex::new(HashMap::from([(domain.to_string(), digest)])),
        }
    }

    fn clear(&self, domain: &str) {
        self.entries.lock().unwrap().remove(domain);
    }
}

impl tessera_host::TlsAlpnChallengeLookup for MapLookup {
    fn lookup(&self, domain: &str) -> Option<[u8; 32]> {
        self.entries
            .lock()
            .unwrap()
            .get(&domain.trim().trim_end_matches('.').to_ascii_lowercase())
            .copied()
    }
}

#[tokio::test]
async fn tls_alpn01_serves_acme_challenge_cert_and_fails_when_inactive() {
    let root = tempfile::tempdir().unwrap();
    let local_cert = write_site(root.path(), "alpha", "tls.example.com", "tls-alpn-01");
    let digest = [42u8; 32];
    let lookup = Arc::new(MapLookup::new("tls.example.com", digest));
    let https_addr = free_addr();
    let config = host_config(
        root.path(),
        free_addr(),
        https_addr,
        Some(lookup.clone() as Arc<dyn tessera_host::TlsAlpnChallengeLookup>),
    );
    let host = tessera_host::build_host(config).unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        host.serve(async move {
            let _ = shutdown_rx.await;
        })
        .await
    });
    wait_ready(https_addr).await;

    let (_tls, leaf, alpn) = connect(https_addr, "tls.example.com", &[b"acme-tls/1"])
        .await
        .expect("tls-alpn-01 handshake");
    assert_eq!(alpn.as_deref(), Some(b"acme-tls/1".as_slice()));
    assert_ne!(leaf, local_cert, "must serve ephemeral challenge cert");
    let (_, cert) = X509Certificate::from_der(&leaf).unwrap();
    let ext = cert
        .extensions()
        .iter()
        .find(|ext| ext.oid.to_id_string() == "1.3.6.1.5.5.7.1.31")
        .expect("acmeIdentifier extension");
    assert!(ext.critical);
    assert_eq!(ext.value.len(), 34);
    assert_eq!(ext.value[0], 0x04);
    assert_eq!(ext.value[1], 0x20);
    assert_eq!(&ext.value[2..], &digest);
    let san = cert
        .subject_alternative_name()
        .unwrap()
        .expect("SAN extension");
    assert!(san.value.general_names.iter().any(|name| {
        matches!(name, GeneralName::DNSName(value) if *value == "tls.example.com")
    }));

    lookup.clear("tls.example.com");
    assert!(
        connect(https_addr, "tls.example.com", &[b"acme-tls/1"])
            .await
            .is_err(),
        "inactive tls-alpn-01 must fail handshake"
    );

    let (mut tls, leaf, _) = connect(https_addr, "tls.example.com", &[b"http/1.1"])
        .await
        .expect("normal https still works");
    assert_eq!(leaf, local_cert);
    let response = http_get(&mut tls, "tls.example.com", "/api/healthz")
        .await
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    let _ = shutdown_tx.send(());
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
