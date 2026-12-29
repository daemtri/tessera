//! Async HTTP client primitives for the JS `http` builtin.

// The JS `http` module wires these primitives into the runtime in the next task.
#![allow(dead_code)]

use std::convert::Infallible;
use std::fmt;
use std::io::{self, Cursor, Write};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use bytes::Bytes;
use flate2::write::GzDecoder;
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Method, Request, Uri};
use http_body_util::BodyExt;
use hyper::body::{Body as HyperBody, Frame, Incoming, SizeHint};
use hyper_rustls::{FixedServerNameResolver, HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    ClientConfig, DigitallySignedStruct, Error as RustlsError, RootCertStore, SignatureScheme,
};
use tokio_util::sync::CancellationToken;
use url::Url;

const SAFE_TIMEOUT_MESSAGE: &str = "request timed out";
const SAFE_CANCELLED_MESSAGE: &str = "request cancelled";
const SAFE_NETWORK_MESSAGE: &str = "network error";
const SAFE_TLS_MESSAGE: &str = "TLS error";
const SAFE_REDIRECT_MESSAGE: &str = "redirect error";
const SAFE_TOO_LARGE_MESSAGE: &str = "response exceeds size limit";
const SAFE_PROTOCOL_MESSAGE: &str = "HTTP protocol error";
const SAFE_BUSY_MESSAGE: &str = "too many in-flight requests";

/// TLS options supplied for a single `http` call.
#[derive(Clone, Default)]
pub(crate) struct TlsSettings {
    pub(crate) insecure_skip_verify: bool,
    pub(crate) server_name: String,
    pub(crate) ca_pem: String,
    pub(crate) client_cert_pem: String,
    pub(crate) client_key_pem: String,
}

impl fmt::Debug for TlsSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsSettings")
            .field("insecure_skip_verify", &self.insecure_skip_verify)
            .field("server_name", &self.server_name)
            .field("ca_pem", &redacted_presence(&self.ca_pem))
            .field("client_cert_pem", &redacted_presence(&self.client_cert_pem))
            .field("client_key_pem", &redacted_presence(&self.client_key_pem))
            .finish()
    }
}

fn redacted_presence(value: &str) -> &'static str {
    if value.is_empty() {
        "<empty>"
    } else {
        "<redacted>"
    }
}

impl TlsSettings {
    /// Compile the options into a rustls client configuration.
    ///
    /// Error messages are fixed safe summaries and never include PEM input.
    #[allow(deprecated)]
    pub(crate) fn compile(&self) -> Result<CompiledTls, String> {
        let server_name = if self.server_name.is_empty() {
            None
        } else {
            Some(
                ServerName::try_from(self.server_name.clone())
                    .map_err(|_| "invalid TLS server name".to_string())?,
            )
        };

        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        if !self.ca_pem.is_empty() {
            let certs =
                parse_certs(&self.ca_pem).map_err(|_| "invalid TLS CA certificate".to_string())?;
            if certs.is_empty() {
                return Err("invalid TLS CA certificate".to_string());
            }
            for cert in certs {
                roots
                    .add(cert)
                    .map_err(|_| "invalid TLS CA certificate".to_string())?;
            }
        }

        let has_cert = !self.client_cert_pem.is_empty();
        let has_key = !self.client_key_pem.is_empty();
        if has_cert != has_key {
            return Err("TLS client certificate and key must be provided together".to_string());
        }
        let client_auth = if has_cert {
            let certs = parse_certs(&self.client_cert_pem)
                .map_err(|_| "invalid TLS client certificate or key".to_string())?;
            if certs.is_empty() {
                return Err("invalid TLS client certificate or key".to_string());
            }
            let key = parse_private_key(&self.client_key_pem)
                .map_err(|_| "invalid TLS client certificate or key".to_string())?
                .ok_or_else(|| "invalid TLS client certificate or key".to_string())?;
            Some((certs, key))
        } else {
            None
        };

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|_| "invalid TLS configuration".to_string())?;
        let client_config = if self.insecure_skip_verify {
            let builder = builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerifier::new(provider)));
            finish_client_auth(builder, client_auth)?
        } else {
            let builder = builder.with_root_certificates(roots);
            finish_client_auth(builder, client_auth)?
        };

        Ok(CompiledTls {
            client_config: Arc::new(client_config),
            server_name,
        })
    }
}

fn finish_client_auth(
    builder: rustls::ConfigBuilder<ClientConfig, rustls::client::WantsClientCert>,
    auth: Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>,
) -> Result<ClientConfig, String> {
    match auth {
        Some((certs, key)) => builder
            .with_client_auth_cert(certs, key)
            .map_err(|_| "invalid TLS client certificate or key".to_string()),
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

/// Compiled TLS client configuration with redacted `Debug`.
#[derive(Clone)]
pub(crate) struct CompiledTls {
    client_config: Arc<ClientConfig>,
    server_name: Option<ServerName<'static>>,
}

impl fmt::Debug for CompiledTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompiledTls")
            .field("server_name", &self.server_name)
            .field("client_config", &"<redacted>")
            .finish()
    }
}

fn default_tls() -> Result<CompiledTls, HttpTaskError> {
    static DEFAULT_TLS: OnceLock<Result<CompiledTls, String>> = OnceLock::new();
    DEFAULT_TLS
        .get_or_init(|| TlsSettings::default().compile())
        .clone()
        .map_err(|_| HttpTaskError::new(HttpErrorCode::Tls))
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponseType {
    Text,
    Base64,
}

pub(crate) struct HttpRequestSpec {
    pub(crate) url: String,
    pub(crate) method: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<Vec<u8>>,
    pub(crate) timeout: Option<Duration>,
    pub(crate) follow_redirects: bool,
    pub(crate) max_redirects: usize,
    pub(crate) max_response_bytes: usize,
    pub(crate) decompress: bool,
    pub(crate) response_type: ResponseType,
    pub(crate) tls: Option<CompiledTls>,
}

#[derive(Clone)]
pub(crate) struct HttpResponseData {
    pub(crate) status: u16,
    pub(crate) ok: bool,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: String,
    pub(crate) bytes: usize,
}

impl fmt::Debug for HttpResponseData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpResponseData")
            .field("status", &self.status)
            .field("ok", &self.ok)
            .field("url", &"<redacted>")
            .field("headers", &"<redacted>")
            .field("body", &"<redacted>")
            .field("bytes", &self.bytes)
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HttpErrorCode {
    Timeout,
    Cancelled,
    Network,
    Tls,
    Redirect,
    TooLarge,
    Protocol,
    Busy,
}

impl HttpErrorCode {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Timeout => "HTTP_TIMEOUT",
            Self::Cancelled => "HTTP_CANCELLED",
            Self::Network => "HTTP_NETWORK",
            Self::Tls => "HTTP_TLS",
            Self::Redirect => "HTTP_REDIRECT",
            Self::TooLarge => "HTTP_TOO_LARGE",
            Self::Protocol => "HTTP_PROTOCOL",
            Self::Busy => "HTTP_BUSY",
        }
    }

    fn message(&self) -> &'static str {
        match self {
            Self::Timeout => SAFE_TIMEOUT_MESSAGE,
            Self::Cancelled => SAFE_CANCELLED_MESSAGE,
            Self::Network => SAFE_NETWORK_MESSAGE,
            Self::Tls => SAFE_TLS_MESSAGE,
            Self::Redirect => SAFE_REDIRECT_MESSAGE,
            Self::TooLarge => SAFE_TOO_LARGE_MESSAGE,
            Self::Protocol => SAFE_PROTOCOL_MESSAGE,
            Self::Busy => SAFE_BUSY_MESSAGE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HttpTaskError {
    pub(crate) code: HttpErrorCode,
    pub(crate) message: &'static str,
}

impl HttpTaskError {
    pub(crate) fn new(code: HttpErrorCode) -> Self {
        Self {
            code,
            message: code.message(),
        }
    }
}

impl fmt::Display for HttpTaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for HttpTaskError {}

fn protocol_error() -> HttpTaskError {
    HttpTaskError::new(HttpErrorCode::Protocol)
}

fn redirect_error() -> HttpTaskError {
    HttpTaskError::new(HttpErrorCode::Redirect)
}

fn too_large_error() -> HttpTaskError {
    HttpTaskError::new(HttpErrorCode::TooLarge)
}

fn timeout_error() -> HttpTaskError {
    HttpTaskError::new(HttpErrorCode::Timeout)
}

fn tls_error() -> HttpTaskError {
    HttpTaskError::new(HttpErrorCode::Tls)
}

/// Execute one HTTP request, including redirects, gzip decoding and limits.
pub(crate) async fn execute(
    spec: HttpRequestSpec,
    cancel: CancellationToken,
) -> Result<HttpResponseData, HttpTaskError> {
    let timeout = spec.timeout;
    let run = execute_inner(&spec);
    match timeout {
        Some(duration) => {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(HttpTaskError::new(HttpErrorCode::Cancelled)),
                outcome = tokio::time::timeout(duration, run) => match outcome {
                    Ok(result) => result,
                    Err(_) => Err(timeout_error()),
                },
            }
        }
        None => {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => Err(HttpTaskError::new(HttpErrorCode::Cancelled)),
                result = run => result,
            }
        }
    }
}

async fn execute_inner(spec: &HttpRequestSpec) -> Result<HttpResponseData, HttpTaskError> {
    let mut url = parse_http_url(&spec.url).ok_or_else(protocol_error)?;
    let method_text = spec.method.to_ascii_uppercase();
    let mut method = Method::from_bytes(method_text.as_bytes()).map_err(|_| protocol_error())?;
    let compiled_tls = match &spec.tls {
        Some(tls) => tls.clone(),
        None => default_tls()?,
    };
    let mut headers = spec.headers.clone();
    let mut body = spec.body.clone();
    let mut redirects = 0usize;

    loop {
        if spec.decompress
            && !headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("accept-encoding"))
        {
            headers.push(("accept-encoding".to_string(), "gzip".to_string()));
        }

        let response =
            send_request(&url, &method, &headers, body.as_deref(), &compiled_tls).await?;
        let status = response.status();
        let status_code = status.as_u16();

        if spec.follow_redirects && matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            if redirects >= spec.max_redirects {
                return Err(redirect_error());
            }
            let location = response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(redirect_error)?;
            let joined = url.join(location).map_err(|_| redirect_error())?;
            let next_url = parse_http_url(joined.as_str()).ok_or_else(redirect_error)?;

            if matches!(status_code, 301 | 302 | 303) && method != Method::HEAD {
                method = Method::GET;
                body = None;
                headers.retain(|(name, _)| {
                    !name.eq_ignore_ascii_case("content-length")
                        && !name.eq_ignore_ascii_case("content-type")
                });
            }
            if !same_origin(&url, &next_url) {
                headers.retain(|(name, _)| !is_sensitive_header(name));
            }
            redirects += 1;
            url = next_url;
            continue;
        }

        let response_headers = collect_headers(response.headers());
        let gzip_encoded = spec.decompress
            && response
                .headers()
                .get(http::header::CONTENT_ENCODING)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.trim().eq_ignore_ascii_case("gzip"))
                .unwrap_or(false);
        let raw = read_body(response.into_body(), spec.max_response_bytes, gzip_encoded).await?;
        let bytes = raw.len();
        let body_text = match spec.response_type {
            ResponseType::Text => String::from_utf8_lossy(&raw).into_owned(),
            ResponseType::Base64 => base64::engine::general_purpose::STANDARD.encode(&raw),
        };
        return Ok(HttpResponseData {
            status: status_code,
            ok: (200..=299).contains(&status_code),
            url: url.to_string(),
            headers: response_headers,
            body: body_text,
            bytes,
        });
    }
}

fn parse_http_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let after_scheme = url
        .as_str()
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    if after_scheme[..authority_end].contains('@') {
        return None;
    }
    Some(url)
}

fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("proxy-authorization")
}

fn collect_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut collected: Vec<(String, String)> = Vec::new();
    for (name, value) in headers.iter() {
        let key = name.as_str().to_ascii_lowercase();
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        if let Some((_, existing)) = collected
            .iter_mut()
            .find(|(existing_key, _)| *existing_key == key)
        {
            existing.push_str(", ");
            existing.push_str(&value);
        } else {
            collected.push((key, value));
        }
    }
    collected
}

type HttpClient = Client<HttpsConnector<HttpConnector>, RequestBody>;

enum RequestBody {
    Fixed(Bytes),
    Empty,
}

impl HyperBody for RequestBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            RequestBody::Fixed(bytes) => {
                if bytes.is_empty() {
                    Poll::Ready(None)
                } else {
                    let data = std::mem::take(bytes);
                    Poll::Ready(Some(Ok(Frame::data(data))))
                }
            }
            RequestBody::Empty => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            RequestBody::Fixed(bytes) => bytes.is_empty(),
            RequestBody::Empty => true,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            RequestBody::Fixed(bytes) => SizeHint::with_exact(bytes.len() as u64),
            RequestBody::Empty => SizeHint::default(),
        }
    }
}

async fn send_request(
    url: &Url,
    method: &Method,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    tls: &CompiledTls,
) -> Result<hyper::Response<Incoming>, HttpTaskError> {
    let mut uri_url = url.clone();
    uri_url.set_fragment(None);
    let uri: Uri = uri_url.as_str().parse().map_err(|_| protocol_error())?;
    let mut builder = Request::builder().method(method.clone()).uri(uri);
    for (name, value) in headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| protocol_error())?;
        let value = HeaderValue::from_str(value).map_err(|_| protocol_error())?;
        builder = builder.header(name, value);
    }
    let request_body = match body {
        Some(bytes) => RequestBody::Fixed(Bytes::copy_from_slice(bytes)),
        None if matches!(*method, Method::GET | Method::HEAD | Method::CONNECT) => {
            RequestBody::Empty
        }
        None => RequestBody::Fixed(Bytes::new()),
    };
    let request = builder.body(request_body).map_err(|_| protocol_error())?;

    let mut http = HttpConnector::new();
    http.enforce_http(false);
    let mut connector_builder = HttpsConnectorBuilder::new()
        .with_tls_config((*tls.client_config).clone())
        .https_or_http();
    if let Some(server_name) = tls.server_name.clone() {
        connector_builder =
            connector_builder.with_server_name_resolver(FixedServerNameResolver::new(server_name));
    }
    let connector = connector_builder
        .enable_http1()
        .enable_http2()
        .wrap_connector(http);
    let client: HttpClient = Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .build(connector);
    client.request(request).await.map_err(classify_client_error)
}

fn error_chain_has_tls(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(item) = current {
        if item.downcast_ref::<RustlsError>().is_some() {
            return true;
        }
        if let Some(io_error) = item.downcast_ref::<io::Error>() {
            if let Some(inner) = io_error.get_ref() {
                if error_chain_has_tls(inner) {
                    return true;
                }
            }
        }
        current = item.source();
    }
    false
}

fn error_chain_has_wrapped_io(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(item) = current {
        if let Some(io_error) = item.downcast_ref::<io::Error>() {
            if io_error.kind() == io::ErrorKind::Other && io_error.get_ref().is_some() {
                return true;
            }
            if let Some(inner) = io_error.get_ref() {
                if error_chain_has_wrapped_io(inner) {
                    return true;
                }
            }
        }
        current = item.source();
    }
    false
}

fn classify_client_error(error: hyper_util::client::legacy::Error) -> HttpTaskError {
    if error_chain_has_tls(&error) {
        return tls_error();
    }
    if error.is_connect() {
        // `hyper-rustls` wraps TLS handshake failures in `io::Error::other`,
        // which keeps the underlying error as the custom payload.
        if error_chain_has_wrapped_io(&error) {
            return tls_error();
        }
        return HttpTaskError::new(HttpErrorCode::Network);
    }
    let mut current: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(&error);
    while let Some(item) = current {
        if let Some(hyper_error) = item.downcast_ref::<hyper::Error>() {
            return classify_hyper_error(hyper_error);
        }
        if let Some(io_error) = item.downcast_ref::<io::Error>() {
            if io_error.kind() == io::ErrorKind::TimedOut {
                return timeout_error();
            }
            if io_error.kind() == io::ErrorKind::InvalidData {
                return protocol_error();
            }
            return HttpTaskError::new(HttpErrorCode::Network);
        }
        current = item.source();
    }
    HttpTaskError::new(HttpErrorCode::Network)
}

fn classify_hyper_error(error: &hyper::Error) -> HttpTaskError {
    if error_chain_has_tls(error) {
        return tls_error();
    }
    if error.is_parse() || error.is_incomplete_message() || error.is_user() {
        return protocol_error();
    }
    if error.is_timeout() {
        return timeout_error();
    }
    let mut current: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(error);
    while let Some(item) = current {
        if item.downcast_ref::<RustlsError>().is_some() {
            return tls_error();
        }
        if let Some(io_error) = item.downcast_ref::<io::Error>() {
            if io_error.kind() == io::ErrorKind::TimedOut {
                return timeout_error();
            }
            if io_error.kind() == io::ErrorKind::InvalidData {
                return protocol_error();
            }
            return HttpTaskError::new(HttpErrorCode::Network);
        }
        current = item.source();
    }
    if error.is_closed() || error.is_canceled() {
        HttpTaskError::new(HttpErrorCode::Network)
    } else {
        protocol_error()
    }
}

fn classify_body_error(error: hyper::Error) -> HttpTaskError {
    classify_hyper_error(&error)
}

async fn read_body(
    mut body: Incoming,
    max_bytes: usize,
    gzip_encoded: bool,
) -> Result<Vec<u8>, HttpTaskError> {
    if !gzip_encoded {
        let mut output = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(classify_body_error)?;
            if let Ok(data) = frame.into_data() {
                let Some(new_len) = output.len().checked_add(data.len()) else {
                    return Err(too_large_error());
                };
                if new_len > max_bytes {
                    return Err(too_large_error());
                }
                output.extend_from_slice(&data);
            }
        }
        return Ok(output);
    }

    let exceeded = Arc::new(AtomicBool::new(false));
    let mut decoder = GzDecoder::new(LimitedWriter::new(max_bytes, exceeded.clone()));
    let mut saw_raw = false;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(classify_body_error)?;
        if let Ok(data) = frame.into_data() {
            if data.is_empty() {
                continue;
            }
            saw_raw = true;
            if decoder.write_all(&data).is_err() {
                if exceeded.load(Ordering::Relaxed) {
                    return Err(too_large_error());
                }
                return Err(protocol_error());
            }
        }
    }
    if !saw_raw {
        return Ok(Vec::new());
    }
    match decoder.finish() {
        Ok(writer) => {
            if exceeded.load(Ordering::Relaxed) {
                Err(too_large_error())
            } else {
                Ok(writer.buf)
            }
        }
        Err(_) => {
            if exceeded.load(Ordering::Relaxed) {
                Err(too_large_error())
            } else {
                Err(protocol_error())
            }
        }
    }
}

struct LimitedWriter {
    buf: Vec<u8>,
    limit: usize,
    exceeded: Arc<AtomicBool>,
}

impl LimitedWriter {
    fn new(limit: usize, exceeded: Arc<AtomicBool>) -> Self {
        Self {
            buf: Vec::new(),
            limit,
            exceeded,
        }
    }
}

impl Write for LimitedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(new_len) = self.buf.len().checked_add(data.len()) else {
            self.exceeded.store(true, Ordering::Relaxed);
            return Err(io::Error::other("response size limit exceeded"));
        };
        if new_len > self.limit {
            self.exceeded.store(true, Ordering::Relaxed);
            return Err(io::Error::other("response size limit exceeded"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::convert::Infallible;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{HeaderName, HeaderValue, Request as AxumRequest, StatusCode};
    use axum::response::Response;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use http_body_util::Full;
    use hyper::body::Incoming;
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    use rustls::RootCertStore;
    use rustls::ServerConfig;
    #[allow(deprecated)]
    use rustls::crypto::ring::default_provider;
    use rustls::pki_types::PrivateKeyDer;
    use rustls::server::WebPkiClientVerifier;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use tokio_util::sync::CancellationToken;

    #[derive(Clone, Debug)]
    struct RecordedRequest {
        method: String,
        path: String,
        #[allow(dead_code)]
        query: Option<String>,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl RecordedRequest {
        fn header(&self, name: &str) -> Option<String> {
            let values: Vec<&str> = self
                .headers
                .iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
                .collect();
            if values.is_empty() {
                None
            } else {
                Some(values.join(", "))
            }
        }
    }

    #[derive(Clone)]
    struct TestResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        delay: Option<Duration>,
    }

    impl TestResponse {
        fn ok(body: impl Into<Vec<u8>>) -> Self {
            Self {
                status: 200,
                headers: Vec::new(),
                body: body.into(),
                delay: None,
            }
        }

        fn status(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: Vec::new(),
                delay: None,
            }
        }

        fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
            self.body = body.into();
            self
        }

        fn header(mut self, name: &str, value: &str) -> Self {
            self.headers.push((name.to_string(), value.to_string()));
            self
        }

        fn delay(mut self, delay: Duration) -> Self {
            self.delay = Some(delay);
            self
        }

        fn redirect(status: u16, location: &str) -> Self {
            Self::status(status).header("location", location)
        }
    }

    struct TestState {
        requests: Mutex<Vec<RecordedRequest>>,
        handler: Box<dyn Fn(&RecordedRequest) -> TestResponse + Send + Sync>,
    }

    struct TestServer {
        base: String,
        state: Arc<TestState>,
    }

    impl TestServer {
        fn url(&self, path: &str) -> String {
            format!("{}{}", self.base, path)
        }

        fn requests(&self) -> Vec<RecordedRequest> {
            self.state.requests.lock().unwrap().clone()
        }

        fn last_request(&self) -> RecordedRequest {
            self.state
                .requests
                .lock()
                .unwrap()
                .last()
                .cloned()
                .expect("server should have recorded a request")
        }
    }

    async fn handle_test_request(
        State(state): State<Arc<TestState>>,
        request: AxumRequest<Body>,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let bytes = axum::body::to_bytes(body, 64 * 1024 * 1024)
            .await
            .unwrap_or_default();
        let recorded = RecordedRequest {
            method: parts.method.to_string(),
            path: parts.uri.path().to_string(),
            query: parts.uri.query().map(ToOwned::to_owned),
            headers: parts
                .headers
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().to_string(),
                        String::from_utf8_lossy(value.as_bytes()).into_owned(),
                    )
                })
                .collect(),
            body: bytes.to_vec(),
        };
        state.requests.lock().unwrap().push(recorded.clone());
        let response = (state.handler)(&recorded);
        if let Some(delay) = response.delay {
            tokio::time::sleep(delay).await;
        }
        let mut result = Response::new(Body::from(response.body));
        *result.status_mut() = StatusCode::from_u16(response.status).unwrap();
        for (name, value) in response.headers {
            let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
            let value = HeaderValue::from_str(&value).unwrap();
            result.headers_mut().append(name, value);
        }
        result
    }

    async fn spawn_server(
        handler: impl Fn(&RecordedRequest) -> TestResponse + Send + Sync + 'static,
    ) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(TestState {
            requests: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        });
        let app = Router::new()
            .fallback(handle_test_request)
            .with_state(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        TestServer {
            base: format!("http://{addr}"),
            state,
        }
    }

    fn spec(url: impl Into<String>) -> HttpRequestSpec {
        HttpRequestSpec {
            url: url.into(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            timeout: Some(Duration::from_secs(5)),
            follow_redirects: true,
            max_redirects: 5,
            max_response_bytes: 1024 * 1024,
            decompress: true,
            response_type: ResponseType::Text,
            tls: None,
        }
    }

    async fn run(spec: HttpRequestSpec) -> Result<HttpResponseData, HttpTaskError> {
        execute(spec, CancellationToken::new()).await
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    async fn spawn_raw_server(response: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket.write_all(response).await;
                });
            }
        });
        format!("http://{addr}/")
    }

    async fn spawn_eof_tls_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = socket.read(&mut buf).await;
                    drop(socket);
                });
            }
        });
        format!("https://{addr}")
    }

    async fn spawn_delayed_body_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = socket.read(&mut buf).await;
                    let _ = socket
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nab")
                        .await;
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let _ = socket.write_all(b"cdefghij").await;
                });
            }
        });
        format!("http://{addr}/")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn methods_headers_body_and_non_2xx() {
        let server = spawn_server(|req| match req.path.as_str() {
            "/echo" => TestResponse::ok(req.body.clone())
                .header("x-multi", "one")
                .header("x-multi", "two")
                .header("X-Case", "Value"),
            "/binary" => TestResponse::ok(vec![0xff, 0x00, b'A']),
            "/notfound" => TestResponse::status(404).body("gone"),
            _ => TestResponse::status(500),
        })
        .await;

        let cases: [(&str, Option<&[u8]>); 6] = [
            ("GET", Some(b"get-body")),
            ("POST", Some(b"post\x00body")),
            ("PUT", Some(b"put-body")),
            ("PATCH", Some(b"patch-body")),
            ("DELETE", None),
            ("OPTIONS", None),
        ];
        for (method, body) in cases {
            let mut request = spec(server.url("/echo"));
            request.method = method.to_string();
            request.body = body.map(ToOwned::to_owned);
            request
                .headers
                .push(("x-custom".to_string(), "value".to_string()));
            if body.is_some() {
                request.headers.push((
                    "content-type".to_string(),
                    "application/octet-stream".to_string(),
                ));
            }
            let response = run(request).await.expect("request should succeed");
            assert_eq!(response.status, 200);
            assert!(response.ok);
            assert_eq!(response.body.as_bytes(), body.unwrap_or(&[]));
            assert_eq!(response.bytes, body.map_or(0, <[u8]>::len));
            let last = server.last_request();
            assert_eq!(last.method, method);
            assert_eq!(last.header("x-custom").as_deref(), Some("value"));
            assert_eq!(last.body, body.unwrap_or(&[]));
        }

        let response = run(spec(server.url("/echo"))).await.unwrap();
        let multi = response
            .headers
            .iter()
            .find(|(key, _)| key == "x-multi")
            .map(|(_, value)| value.as_str());
        assert_eq!(multi, Some("one, two"));
        let cased = response
            .headers
            .iter()
            .find(|(key, _)| key == "x-case")
            .map(|(_, value)| value.as_str());
        assert_eq!(cased, Some("Value"));
        assert!(
            response
                .headers
                .iter()
                .all(|(key, _)| key == &key.to_ascii_lowercase())
        );

        let mut head = spec(server.url("/echo"));
        head.method = "HEAD".to_string();
        let response = run(head).await.expect("HEAD request should succeed");
        assert_eq!(response.status, 200);
        assert!(response.ok);
        assert_eq!(server.last_request().method, "HEAD");

        let missing = run(spec(server.url("/notfound"))).await.unwrap();
        assert_eq!(missing.status, 404);
        assert!(!missing.ok);
        assert_eq!(missing.body, "gone");
        assert_eq!(missing.bytes, 4);
        assert_eq!(missing.url, server.url("/notfound"));

        let mut binary = spec(server.url("/binary"));
        binary.response_type = ResponseType::Base64;
        let encoded = run(binary).await.unwrap();
        assert_eq!(encoded.bytes, 3);
        assert_eq!(
            encoded.body,
            base64::engine::general_purpose::STANDARD.encode([0xff, 0x00, b'A'])
        );
        let text = run(spec(server.url("/binary"))).await.unwrap();
        assert_eq!(text.bytes, 3);
        assert_eq!(text.body, String::from_utf8_lossy(&[0xff, 0x00, b'A']));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn redirects_preserve_or_rewrite_and_strip_sensitive_headers() {
        let target = spawn_server(|req| match req.path.as_str() {
            "/echo" => TestResponse::ok(req.body.clone()),
            _ => TestResponse::status(404),
        })
        .await;
        let target_base = target.base.clone();
        let source = spawn_server(move |req| match req.path.as_str() {
            "/r302" => TestResponse::redirect(302, "/echo"),
            "/r303" => TestResponse::redirect(303, "/echo"),
            "/r307" => TestResponse::redirect(307, "/echo"),
            "/r308" => TestResponse::redirect(308, "/echo"),
            "/dir/r-rel" => TestResponse::redirect(302, "../echo"),
            "/r-cross" => TestResponse::redirect(302, &format!("{target_base}/echo")),
            "/r-cross-307" => TestResponse::redirect(307, &format!("{target_base}/echo")),
            "/r-missing" => TestResponse::status(302),
            "/r-bad-scheme" => TestResponse::redirect(302, "ftp://example.invalid/SECRET"),
            "/r-loop" => TestResponse::redirect(302, "/r-loop"),
            "/r-other" => TestResponse::status(300).header("location", "/echo"),
            "/echo" => TestResponse::ok(req.body.clone()),
            _ => TestResponse::status(404),
        })
        .await;

        let mut rewrite = spec(source.url("/r302"));
        rewrite.method = "POST".to_string();
        rewrite.body = Some(b"hello".to_vec());
        rewrite.headers = vec![
            ("content-type".to_string(), "text/plain".to_string()),
            ("content-length".to_string(), "5".to_string()),
            ("authorization".to_string(), "Bearer same".to_string()),
            ("cookie".to_string(), "a=b".to_string()),
            ("proxy-authorization".to_string(), "Basic same".to_string()),
            ("x-keep".to_string(), "yes".to_string()),
        ];
        let response = run(rewrite).await.unwrap();
        assert_eq!(response.body, "");
        assert_eq!(response.url, source.url("/echo"));
        let last = source.last_request();
        assert_eq!(last.method, "GET");
        assert!(last.body.is_empty());
        assert_eq!(last.header("content-type"), None);
        assert_eq!(last.header("content-length"), None);
        assert_eq!(last.header("authorization").as_deref(), Some("Bearer same"));
        assert_eq!(last.header("cookie").as_deref(), Some("a=b"));
        assert_eq!(
            last.header("proxy-authorization").as_deref(),
            Some("Basic same")
        );
        assert_eq!(last.header("x-keep").as_deref(), Some("yes"));

        let mut see_other = spec(source.url("/r303"));
        see_other.method = "POST".to_string();
        see_other.body = Some(b"see-other".to_vec());
        see_other
            .headers
            .push(("content-type".to_string(), "text/plain".to_string()));
        let response = run(see_other).await.unwrap();
        assert_eq!(response.body, "");
        let last = source.last_request();
        assert_eq!(last.method, "GET");
        assert!(last.body.is_empty());
        assert_eq!(last.header("content-type"), None);

        for path in ["/r307", "/r308"] {
            let mut preserve = spec(source.url(path));
            preserve.method = "POST".to_string();
            preserve.body = Some(b"payload".to_vec());
            preserve.headers = vec![
                ("content-type".to_string(), "text/plain".to_string()),
                ("authorization".to_string(), "Bearer same".to_string()),
            ];
            let response = run(preserve).await.unwrap();
            assert_eq!(response.body, "payload");
            let last = source.last_request();
            assert_eq!(last.method, "POST");
            assert_eq!(last.body, b"payload");
            assert_eq!(last.header("content-type").as_deref(), Some("text/plain"));
            assert_eq!(last.header("authorization").as_deref(), Some("Bearer same"));
        }

        let response = run(spec(source.url("/dir/r-rel"))).await.unwrap();
        assert_eq!(response.url, source.url("/echo"));
        assert_eq!(source.last_request().path, "/echo");

        let mut cross = spec(source.url("/r-cross"));
        cross.method = "POST".to_string();
        cross.body = Some(b"secret-body".to_vec());
        cross.headers = vec![
            ("content-type".to_string(), "text/plain".to_string()),
            ("authorization".to_string(), "Bearer secret".to_string()),
            ("cookie".to_string(), "session=secret".to_string()),
            (
                "proxy-authorization".to_string(),
                "Basic secret".to_string(),
            ),
            ("x-keep".to_string(), "yes".to_string()),
        ];
        let response = run(cross).await.unwrap();
        assert_eq!(response.url, format!("{}/echo", target.base));
        let last = target.last_request();
        assert_eq!(last.method, "GET");
        assert!(last.body.is_empty());
        assert_eq!(last.header("authorization"), None);
        assert_eq!(last.header("cookie"), None);
        assert_eq!(last.header("proxy-authorization"), None);
        assert_eq!(last.header("x-keep").as_deref(), Some("yes"));

        let mut cross_307 = spec(source.url("/r-cross-307"));
        cross_307.method = "POST".to_string();
        cross_307.body = Some(b"kept-body".to_vec());
        cross_307.headers = vec![
            ("content-type".to_string(), "text/plain".to_string()),
            ("authorization".to_string(), "Bearer secret".to_string()),
            ("cookie".to_string(), "session=secret".to_string()),
            (
                "proxy-authorization".to_string(),
                "Basic secret".to_string(),
            ),
        ];
        let response = run(cross_307).await.unwrap();
        assert_eq!(response.body, "kept-body");
        let last = target.last_request();
        assert_eq!(last.method, "POST");
        assert_eq!(last.body, b"kept-body");
        assert_eq!(last.header("content-type").as_deref(), Some("text/plain"));
        assert_eq!(last.header("authorization"), None);
        assert_eq!(last.header("cookie"), None);
        assert_eq!(last.header("proxy-authorization"), None);

        let before_no_follow = source.requests().len();
        let mut no_follow = spec(source.url("/r302"));
        no_follow.follow_redirects = false;
        let response = run(no_follow).await.unwrap();
        assert_eq!(response.status, 302);
        assert!(!response.ok);
        assert_eq!(response.url, source.url("/r302"));
        assert!(
            response
                .headers
                .iter()
                .any(|(key, value)| key == "location" && value == "/echo")
        );
        assert_eq!(source.requests().len(), before_no_follow + 1);

        let mut limited = spec(source.url("/r-loop"));
        limited.max_redirects = 2;
        let error = run(limited).await.unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Redirect);
        assert_eq!(error.code.as_str(), "HTTP_REDIRECT");

        assert_eq!(
            run(spec(source.url("/r-missing"))).await.unwrap_err().code,
            HttpErrorCode::Redirect
        );
        let bad_scheme = run(spec(source.url("/r-bad-scheme"))).await.unwrap_err();
        assert_eq!(bad_scheme.code, HttpErrorCode::Redirect);
        assert!(!bad_scheme.message.contains("SECRET"));
        assert!(!bad_scheme.message.contains("ftp://"));

        let other = run(spec(source.url("/r-other"))).await.unwrap();
        assert_eq!(other.status, 300);
        assert!(!other.ok);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gzip_empty_gzip_limits_and_decompress_false() {
        let gz_payload = b"hello gzip world".repeat(20);
        let gz_bytes = gzip(&gz_payload);
        let gz_bytes_for_server = gz_bytes.clone();
        let empty_gz = gzip(b"");
        let bomb = gzip(&vec![b'a'; 4096]);
        let server = spawn_server(move |req| match req.path.as_str() {
            "/gzip" => {
                TestResponse::ok(gz_bytes_for_server.clone()).header("content-encoding", "gzip")
            }
            "/gzip-case" => {
                TestResponse::ok(gz_bytes_for_server.clone()).header("content-encoding", "GZip")
            }
            "/empty-gzip" => TestResponse::ok(empty_gz.clone()).header("content-encoding", "gzip"),
            "/zero-gzip" => TestResponse::status(200).header("content-encoding", "gzip"),
            "/bomb" => TestResponse::ok(bomb.clone()).header("content-encoding", "gzip"),
            "/bad-gzip" => {
                TestResponse::ok(b"not gzip".to_vec()).header("content-encoding", "gzip")
            }
            "/plain-large" => TestResponse::ok(vec![b'x'; 200]),
            "/echo-accept" => TestResponse::ok(req.header("accept-encoding").unwrap_or_default()),
            _ => TestResponse::status(404),
        })
        .await;

        let response = run(spec(server.url("/gzip"))).await.unwrap();
        assert_eq!(response.body.as_bytes(), gz_payload.as_slice());
        assert_eq!(response.bytes, gz_payload.len());
        assert_eq!(
            server.last_request().header("accept-encoding").as_deref(),
            Some("gzip")
        );

        let response = run(spec(server.url("/gzip-case"))).await.unwrap();
        assert_eq!(response.body.as_bytes(), gz_payload.as_slice());
        assert_eq!(response.bytes, gz_payload.len());

        let response = run(spec(server.url("/empty-gzip"))).await.unwrap();
        assert_eq!(response.body, "");
        assert_eq!(response.bytes, 0);
        let response = run(spec(server.url("/zero-gzip"))).await.unwrap();
        assert_eq!(response.body, "");
        assert_eq!(response.bytes, 0);

        let mut bomb_request = spec(server.url("/bomb"));
        bomb_request.max_response_bytes = 1024;
        let error = run(bomb_request).await.unwrap_err();
        assert_eq!(error.code, HttpErrorCode::TooLarge);
        assert_eq!(error.code.as_str(), "HTTP_TOO_LARGE");

        let mut plain_large = spec(server.url("/plain-large"));
        plain_large.max_response_bytes = 100;
        assert_eq!(
            run(plain_large).await.unwrap_err().code,
            HttpErrorCode::TooLarge
        );

        let mut raw = spec(server.url("/gzip"));
        raw.decompress = false;
        raw.response_type = ResponseType::Base64;
        let response = run(raw).await.unwrap();
        assert_eq!(response.bytes, gz_bytes.len());
        assert_eq!(
            response.body,
            base64::engine::general_purpose::STANDARD.encode(&gz_bytes)
        );
        assert_eq!(server.last_request().header("accept-encoding"), None);

        let mut explicit = spec(server.url("/echo-accept"));
        explicit
            .headers
            .push(("accept-encoding".to_string(), "br".to_string()));
        let response = run(explicit).await.unwrap();
        assert_eq!(response.body, "br");

        let error = run(spec(server.url("/bad-gzip"))).await.unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Protocol);
        assert_eq!(error.code.as_str(), "HTTP_PROTOCOL");

        let malformed = spawn_raw_server(b"this is not http\r\n\r\n").await;
        assert_eq!(
            run(spec(malformed)).await.unwrap_err().code,
            HttpErrorCode::Protocol
        );
    }

    #[derive(Clone)]
    struct TlsFixtures {
        ca_pem: String,
        server_cert_pem: String,
        server_key_pem: String,
        client_cert_pem: String,
        client_key_pem: String,
    }

    fn generate_ca_fixtures(server_names: Vec<String>) -> TlsFixtures {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "Tessera Test CA");
        ca_params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::CrlSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);

        let server_key = KeyPair::generate().unwrap();
        let mut server_params = CertificateParams::new(server_names).unwrap();
        server_params
            .distinguished_name
            .push(DnType::CommonName, "test-server");
        server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let server_cert = server_params.signed_by(&server_key, &issuer).unwrap();

        let client_key = KeyPair::generate().unwrap();
        let mut client_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        client_params
            .distinguished_name
            .push(DnType::CommonName, "test-client");
        client_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let client_cert = client_params.signed_by(&client_key, &issuer).unwrap();

        TlsFixtures {
            ca_pem: ca_cert.pem(),
            server_cert_pem: server_cert.pem(),
            server_key_pem: server_key.serialize_pem(),
            client_cert_pem: client_cert.pem(),
            client_key_pem: client_key.serialize_pem(),
        }
    }

    fn generate_self_signed_fixtures() -> TlsFixtures {
        let key = KeyPair::generate().unwrap();
        let mut params =
            CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, "localhost");
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let cert = params.self_signed(&key).unwrap();
        TlsFixtures {
            ca_pem: String::new(),
            server_cert_pem: cert.pem(),
            server_key_pem: key.serialize_pem(),
            client_cert_pem: String::new(),
            client_key_pem: String::new(),
        }
    }

    fn parse_certs(pem: &str) -> Vec<rustls::pki_types::CertificateDer<'static>> {
        rustls_pemfile::certs(&mut std::io::Cursor::new(pem.as_bytes()))
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    fn parse_key(pem: &str) -> PrivateKeyDer<'static> {
        rustls_pemfile::private_key(&mut std::io::Cursor::new(pem.as_bytes()))
            .unwrap()
            .unwrap()
    }

    #[allow(deprecated)]
    fn build_tls_server_config(
        cert_pem: &str,
        key_pem: &str,
        client_ca_pem: Option<&str>,
    ) -> Arc<ServerConfig> {
        let provider = Arc::new(default_provider());
        let builder = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap();
        let builder = match client_ca_pem {
            Some(ca_pem) => {
                let mut roots = RootCertStore::empty();
                for cert in parse_certs(ca_pem) {
                    roots.add(cert).unwrap();
                }
                let verifier =
                    WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                        .build()
                        .unwrap();
                builder.with_client_cert_verifier(verifier)
            }
            None => builder.with_no_client_auth(),
        };
        Arc::new(
            builder
                .with_single_cert(parse_certs(cert_pem), parse_key(key_pem))
                .unwrap(),
        )
    }

    async fn spawn_tls_test_server(config: Arc<ServerConfig>, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let acceptor = TlsAcceptor::from(config);
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let tls = match acceptor.accept(tcp).into_fallible().await {
                        Ok(tls) => tls,
                        Err((_error, mut io)) => {
                            // Let the fatal TLS alert reach the client before closing.
                            let mut buf = [0u8; 1024];
                            let _ =
                                tokio::time::timeout(Duration::from_millis(200), io.read(&mut buf))
                                    .await;
                            let _ = io.shutdown().await;
                            return;
                        }
                    };
                    let io = TokioIo::new(tls);
                    let service = service_fn(move |_req: hyper::Request<Incoming>| async move {
                        Ok::<_, Infallible>(hyper::Response::new(Full::new(
                            bytes::Bytes::from_static(body.as_bytes()),
                        )))
                    });
                    let _ = http1::Builder::new().serve_connection(io, service).await;
                });
            }
        });
        format!("https://{addr}")
    }

    #[test]
    fn execute_future_is_send() {
        fn assert_send_future<F: std::future::Future + Send>(_: F) {}
        fn build(
            spec: HttpRequestSpec,
            cancel: CancellationToken,
        ) -> impl std::future::Future<Output = Result<HttpResponseData, HttpTaskError>> + Send
        {
            execute(spec, cancel)
        }
        let _ = assert_send_future(build(spec("http://127.0.0.1/"), CancellationToken::new()));
    }

    #[test]
    fn error_codes_have_stable_strings() {
        assert_eq!(HttpErrorCode::Timeout.as_str(), "HTTP_TIMEOUT");
        assert_eq!(HttpErrorCode::Cancelled.as_str(), "HTTP_CANCELLED");
        assert_eq!(HttpErrorCode::Network.as_str(), "HTTP_NETWORK");
        assert_eq!(HttpErrorCode::Tls.as_str(), "HTTP_TLS");
        assert_eq!(HttpErrorCode::Redirect.as_str(), "HTTP_REDIRECT");
        assert_eq!(HttpErrorCode::TooLarge.as_str(), "HTTP_TOO_LARGE");
        assert_eq!(HttpErrorCode::Protocol.as_str(), "HTTP_PROTOCOL");
        assert_eq!(HttpErrorCode::Busy.as_str(), "HTTP_BUSY");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timeout_cancel_and_error_codes() {
        let delay_server =
            spawn_server(|_| TestResponse::ok("late").delay(Duration::from_millis(800))).await;

        let mut timed = spec(delay_server.url("/slow?token=TOPSECRET"));
        timed.timeout = Some(Duration::from_millis(80));
        let error = run(timed).await.unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Timeout);
        assert_eq!(error.code.as_str(), "HTTP_TIMEOUT");
        assert!(!error.message.contains("TOPSECRET"));
        assert!(!error.message.contains("token"));

        let delayed_body_url = spawn_delayed_body_server().await;
        let mut body_timeout = spec(delayed_body_url);
        body_timeout.timeout = Some(Duration::from_millis(120));
        let error = run(body_timeout).await.unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Timeout);

        let cancel = CancellationToken::new();
        let mut cancellable = spec(delay_server.url("/slow"));
        cancellable.timeout = Some(Duration::from_secs(5));
        let token = cancel.clone();
        let task = tokio::spawn(async move { execute(cancellable, token).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
        let error = task.await.unwrap().unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Cancelled);
        assert_eq!(error.code.as_str(), "HTTP_CANCELLED");

        let pre_cancelled = CancellationToken::new();
        pre_cancelled.cancel();
        let error = execute(spec(delay_server.url("/slow")), pre_cancelled)
            .await
            .unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Cancelled);

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = listener.local_addr().unwrap();
        drop(listener);
        let error = run(spec(format!("http://{closed_addr}/path?token=SECRETVALUE")))
            .await
            .unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Network);
        assert_eq!(error.code.as_str(), "HTTP_NETWORK");
        assert!(!error.message.contains("SECRETVALUE"));
        assert!(!error.message.contains("token"));

        let self_signed = generate_self_signed_fixtures();
        let self_signed_config = build_tls_server_config(
            &self_signed.server_cert_pem,
            &self_signed.server_key_pem,
            None,
        );
        let self_signed_url = spawn_tls_test_server(self_signed_config, "tls-ok").await;
        let error = run(spec(self_signed_url.clone())).await.unwrap_err();
        assert_eq!(error.code, HttpErrorCode::Tls);
        assert_eq!(error.code.as_str(), "HTTP_TLS");

        let eof_tls_url = spawn_eof_tls_server().await;
        assert_eq!(
            run(spec(eof_tls_url)).await.unwrap_err().code,
            HttpErrorCode::Tls
        );

        let insecure = TlsSettings {
            insecure_skip_verify: true,
            ..Default::default()
        }
        .compile()
        .unwrap();
        let mut insecure_request = spec(self_signed_url);
        insecure_request.tls = Some(insecure);
        assert_eq!(run(insecure_request).await.unwrap().body, "tls-ok");

        let ca_fixtures = generate_ca_fixtures(vec!["localhost".to_string()]);
        let ca_config = build_tls_server_config(
            &ca_fixtures.server_cert_pem,
            &ca_fixtures.server_key_pem,
            None,
        );
        let ca_url = spawn_tls_test_server(ca_config, "ca-ok").await;
        assert_eq!(
            run(spec(ca_url.clone())).await.unwrap_err().code,
            HttpErrorCode::Tls
        );

        let wrong_name = TlsSettings {
            ca_pem: ca_fixtures.ca_pem.clone(),
            ..Default::default()
        }
        .compile()
        .unwrap();
        let mut wrong_name_request = spec(ca_url.clone());
        wrong_name_request.tls = Some(wrong_name);
        assert_eq!(
            run(wrong_name_request).await.unwrap_err().code,
            HttpErrorCode::Tls
        );

        let named = TlsSettings {
            ca_pem: ca_fixtures.ca_pem.clone(),
            server_name: "localhost".to_string(),
            ..Default::default()
        }
        .compile()
        .unwrap();
        let debug = format!("{named:?}");
        assert!(debug.contains("redacted"));
        assert!(!debug.contains("BEGIN CERTIFICATE"));
        let settings_debug = format!(
            "{:?}",
            TlsSettings {
                ca_pem: ca_fixtures.ca_pem.clone(),
                ..Default::default()
            }
        );
        assert!(!settings_debug.contains("BEGIN CERTIFICATE"));
        let mut named_request = spec(ca_url.clone());
        named_request.tls = Some(named);
        let response = run(named_request).await.unwrap();
        assert_eq!(response.body, "ca-ok");
        assert_eq!(response.url, format!("{ca_url}/"));

        let mtls_fixtures = generate_ca_fixtures(vec!["localhost".to_string()]);
        let mtls_config = build_tls_server_config(
            &mtls_fixtures.server_cert_pem,
            &mtls_fixtures.server_key_pem,
            Some(&mtls_fixtures.ca_pem),
        );
        let mtls_url = spawn_tls_test_server(mtls_config, "mtls-ok").await;
        let without_client_cert = TlsSettings {
            ca_pem: mtls_fixtures.ca_pem.clone(),
            server_name: "localhost".to_string(),
            ..Default::default()
        }
        .compile()
        .unwrap();
        let mut missing_client = spec(mtls_url.clone());
        missing_client.tls = Some(without_client_cert);
        assert_eq!(
            run(missing_client).await.unwrap_err().code,
            HttpErrorCode::Tls
        );

        let with_client_cert = TlsSettings {
            ca_pem: mtls_fixtures.ca_pem.clone(),
            server_name: "localhost".to_string(),
            client_cert_pem: mtls_fixtures.client_cert_pem.clone(),
            client_key_pem: mtls_fixtures.client_key_pem.clone(),
            ..Default::default()
        }
        .compile()
        .unwrap();
        let mut mtls_request = spec(mtls_url);
        mtls_request.tls = Some(with_client_cert);
        let response = run(mtls_request).await.unwrap();
        assert_eq!(response.body, "mtls-ok");

        let secret_ca =
            "-----BEGIN CERTIFICATE-----\nCA SECRET PAYLOAD\n-----END CERTIFICATE-----\n";
        let error = TlsSettings {
            ca_pem: secret_ca.to_string(),
            ..Default::default()
        }
        .compile()
        .unwrap_err();
        assert!(!error.contains("SECRET"));
        assert!(!error.contains("BEGIN"));
        assert!(error.contains("CA"));

        let secret_key =
            "-----BEGIN PRIVATE KEY-----\nKEY SECRET PAYLOAD\n-----END PRIVATE KEY-----\n";
        let error = TlsSettings {
            client_cert_pem: secret_ca.to_string(),
            client_key_pem: secret_key.to_string(),
            ..Default::default()
        }
        .compile()
        .unwrap_err();
        assert!(!error.contains("SECRET"));
        assert!(!error.contains("BEGIN"));

        let error = TlsSettings {
            client_cert_pem: "-----BEGIN CERTIFICATE-----\nSECRET\n-----END CERTIFICATE-----\n"
                .to_string(),
            ..Default::default()
        }
        .compile()
        .unwrap_err();
        assert!(!error.contains("SECRET"));
        assert!(!error.contains("BEGIN"));

        let mismatched_key = KeyPair::generate().unwrap().serialize_pem();
        let error = TlsSettings {
            client_cert_pem: ca_fixtures.client_cert_pem.clone(),
            client_key_pem: mismatched_key,
            ..Default::default()
        }
        .compile()
        .unwrap_err();
        assert!(!error.contains("BEGIN"));
        assert!(error.contains("client certificate"));

        let error = TlsSettings {
            server_name: "bad name".to_string(),
            ..Default::default()
        }
        .compile()
        .unwrap_err();
        assert!(error.contains("server name"));
    }
}
