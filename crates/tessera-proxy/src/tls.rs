//! TLS client configuration for proxy routes.

use std::fmt;
use std::io::Cursor;
use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme};

use crate::config::ProxyError;

pub(crate) struct TlsRuntime {
    pub(crate) server_name: Option<ServerName<'static>>,
    pub(crate) client_config: Arc<ClientConfig>,
}

impl fmt::Debug for TlsRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsRuntime")
            .field("server_name", &self.server_name)
            .field("client_config", &"<redacted>")
            .finish()
    }
}

impl TlsRuntime {
    #[allow(deprecated)]
    pub(crate) fn compile(
        insecure_skip_verify: bool,
        server_name: &str,
        ca_pem: &str,
        client_cert_pem: &str,
        client_key_pem: &str,
    ) -> Result<Self, ProxyError> {
        let server_name = if server_name.is_empty() {
            None
        } else {
            Some(parse_server_name(server_name)?)
        };

        let roots = if ca_pem.is_empty() {
            let mut roots = RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            roots
        } else {
            let certs = parse_certs(ca_pem)
                .map_err(|_| ProxyError::new("tls.caPem 不是有效 PEM 证书"))?;
            if certs.is_empty() {
                return Err(ProxyError::new("tls.caPem 不是有效 PEM 证书"));
            }
            let mut roots = RootCertStore::empty();
            for cert in certs {
                roots
                    .add(cert)
                    .map_err(|_| ProxyError::new("tls.caPem 不是有效 PEM 证书"))?;
            }
            roots
        };

        let has_cert = !client_cert_pem.is_empty();
        let has_key = !client_key_pem.is_empty();
        if has_cert != has_key {
            return Err(ProxyError::new(
                "tls.clientCertPem 与 tls.clientKeyPem 必须成对提供",
            ));
        }
        let client_auth = if has_cert {
            let certs = parse_certs(client_cert_pem)
                .map_err(|_| ProxyError::new("tls 客户端证书或私钥无效"))?;
            if certs.is_empty() {
                return Err(ProxyError::new("tls 客户端证书或私钥无效"));
            }
            let key = parse_private_key(client_key_pem)
                .map_err(|_| ProxyError::new("tls 客户端证书或私钥无效"))?
                .ok_or_else(|| ProxyError::new("tls 客户端证书或私钥无效"))?;
            Some((certs, key))
        } else {
            None
        };

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|_| ProxyError::new("tls 客户端配置无效"))?;
        let client_config = if insecure_skip_verify {
            let builder = builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerifier::new(provider)));
            finish_client_auth(builder, client_auth)?
        } else {
            let builder = builder.with_root_certificates(roots);
            finish_client_auth(builder, client_auth)?
        };

        Ok(Self {
            server_name,
            client_config: Arc::new(client_config),
        })
    }

    pub(crate) fn h1_config(&self) -> Arc<ClientConfig> {
        let mut config = (*self.client_config).clone();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Arc::new(config)
    }
}

fn finish_client_auth(
    builder: rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert>,
    auth: Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>,
) -> Result<ClientConfig, ProxyError> {
    match auth {
        Some((certs, key)) => builder
            .with_client_auth_cert(certs, key)
            .map_err(|_| ProxyError::new("tls 客户端证书或私钥无效")),
        None => Ok(builder.with_no_client_auth()),
    }
}

fn parse_certs(pem: &str) -> Result<Vec<CertificateDer<'static>>, ()> {
    let mut reader = Cursor::new(pem.as_bytes());
    let certs: Result<Vec<_>, _> = rustls_pemfile::certs(&mut reader).collect();
    certs.map_err(|_| ())
}

fn parse_private_key(pem: &str) -> Result<Option<PrivateKeyDer<'static>>, ()> {
    let mut reader = Cursor::new(pem.as_bytes());
    rustls_pemfile::private_key(&mut reader).map_err(|_| ())
}

pub(crate) fn parse_server_name(raw: &str) -> Result<ServerName<'static>, ProxyError> {
    ServerName::try_from(raw.to_string())
        .map_err(|_| ProxyError::new("tls.serverName 无效"))
}

#[derive(Debug)]
struct NoVerifier {
    provider: Arc<CryptoProvider>,
}

impl NoVerifier {
    fn new(provider: Arc<CryptoProvider>) -> Self {
        Self { provider }
    }
}

impl ServerCertVerifier for NoVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_name_accepts_dns_and_ip_and_rejects_invalid() {
        let dns = parse_server_name("backend.internal").expect("dns name");
        assert!(matches!(dns, rustls::pki_types::ServerName::DnsName(_)));
        let ip = parse_server_name("127.0.0.1").expect("ip name");
        assert!(matches!(ip, rustls::pki_types::ServerName::IpAddress(_)));
        assert!(parse_server_name("bad name").is_err());
        assert!(parse_server_name("http://x").is_err());
    }

    #[test]
    fn h1_config_sets_http11_alpn_only() {
        let tls = TlsRuntime::compile(false, "", "", "", "").expect("default tls");
        assert!(tls.client_config.alpn_protocols.is_empty());
        let h1 = tls.h1_config();
        assert_eq!(h1.alpn_protocols, vec![b"http/1.1".to_vec()]);
    }
}
