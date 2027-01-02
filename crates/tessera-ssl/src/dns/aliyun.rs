// Consumed by the ACME issuer and ALB deployer in later tasks; keep the
// module's crate-visible surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use hmac::{Hmac, Mac};
use reqwest::header::CONTENT_TYPE;
use serde_json::{Map, Value};
use sha1::Sha1;
use time::OffsetDateTime;

use crate::dns::DnsProvider;
use crate::{SslError, SslTarget};

const ALIDNS_VERSION: &str = "2015-01-09";
const CAS_VERSION: &str = "2020-04-07";
const ALB_VERSION: &str = "2020-06-16";
const MAX_LIST_CERTIFICATES_PAGES: usize = 100;
const DEFAULT_ALIDNS_ENDPOINT: &str = "https://alidns.aliyuncs.com";
const DEFAULT_ALB_REGION: &str = "cn-hangzhou";
const DEFAULT_TTL: u32 = 600;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_ERROR_MESSAGE_CHARS: usize = 200;

#[derive(Clone, Debug)]
pub(crate) struct AliyunEndpoints {
    pub alidns: String,
    pub cas: String,
    pub alb: String,
}

impl AliyunEndpoints {
    fn new(region: &str, alidns_endpoint: Option<&str>) -> Self {
        let region = region.trim();
        let region = if region.is_empty() {
            DEFAULT_ALB_REGION
        } else {
            region
        };
        let alidns = alidns_endpoint
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty())
            .unwrap_or(DEFAULT_ALIDNS_ENDPOINT)
            .to_string();
        Self {
            alidns,
            cas: "https://cas.aliyuncs.com".to_string(),
            alb: format!("https://alb.{region}.aliyuncs.com"),
        }
    }
}

#[derive(Debug)]
pub(crate) struct ListenerCertificate {
    pub certificate_id: String,
    pub is_default: bool,
    pub status: String,
}

pub(crate) struct AliyunRpcClient {
    access_key_id: String,
    access_key_secret: String,
    endpoints: AliyunEndpoints,
    http: reqwest::Client,
    fixed_timestamp: Option<OffsetDateTime>,
    fixed_nonce: Option<String>,
}

impl AliyunRpcClient {
    pub(crate) fn new(
        access_key_id: &str,
        access_key_secret: &str,
        region: &str,
        alidns_endpoint: Option<&str>,
    ) -> Result<Self, SslError> {
        let http = build_http_client()
            .map_err(|kind| SslError::Dns(format!("failed to build Aliyun HTTP client: {kind}")))?;
        Ok(Self {
            access_key_id: access_key_id.to_string(),
            access_key_secret: access_key_secret.to_string(),
            endpoints: AliyunEndpoints::new(region, alidns_endpoint),
            http,
            fixed_timestamp: None,
            fixed_nonce: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        access_key_id: &str,
        access_key_secret: &str,
        endpoints: AliyunEndpoints,
        timestamp: OffsetDateTime,
        nonce: &str,
    ) -> Self {
        let http = build_http_client().expect("build test Aliyun HTTP client");
        Self {
            access_key_id: access_key_id.to_string(),
            access_key_secret: access_key_secret.to_string(),
            endpoints,
            http,
            fixed_timestamp: Some(timestamp),
            fixed_nonce: Some(nonce.to_string()),
        }
    }

    pub(crate) fn endpoints(&self) -> &AliyunEndpoints {
        &self.endpoints
    }

    pub(crate) async fn call_rpc(
        &self,
        endpoint: &str,
        version: &str,
        action: &str,
        mut params: BTreeMap<String, String>,
    ) -> Result<Map<String, Value>, SslError> {
        let timestamp = self.fixed_timestamp.unwrap_or_else(OffsetDateTime::now_utc);
        let nonce = self.fixed_nonce.clone().unwrap_or_else(generate_nonce);

        params.insert("Action".to_string(), action.to_string());
        params.insert("Version".to_string(), version.to_string());
        params.insert("Format".to_string(), "JSON".to_string());
        params.insert("AccessKeyId".to_string(), self.access_key_id.clone());
        params.insert("SignatureMethod".to_string(), "HMAC-SHA1".to_string());
        params.insert("SignatureVersion".to_string(), "1.0".to_string());
        params.insert("SignatureNonce".to_string(), nonce);
        params.insert("Timestamp".to_string(), format_timestamp(timestamp));

        let signature = sign_rpc("POST", &self.access_key_secret, &params);
        params.insert("Signature".to_string(), signature);

        let body = canonical_query(&params);
        let url = format!("{}/", endpoint.trim_end_matches('/'));
        let response = self
            .http
            .post(&url)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|err| {
                SslError::Dns(format!(
                    "aliyun {action} request failed: {}",
                    reqwest_error_kind(&err)
                ))
            })?;

        let status = response.status();
        let body = read_limited_body(response, action).await?;
        let status_code = status.as_u16();

        if body.is_empty() {
            return Err(SslError::Dns(format!(
                "aliyun {action} returned empty response (HTTP {status_code})"
            )));
        }

        let parsed: Value = serde_json::from_slice(&body).map_err(|_| {
            SslError::Dns(format!(
                "aliyun {action} returned invalid JSON (HTTP {status_code})"
            ))
        })?;
        let Some(object) = parsed.as_object() else {
            return Err(SslError::Dns(format!(
                "aliyun {action} returned non-object JSON response (HTTP {status_code})"
            )));
        };

        let code = object
            .get("Code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let request_id = object
            .get("RequestId")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let message = object
            .get("Message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if !status.is_success() || !code.is_empty() {
            return Err(SslError::Dns(summarize_rpc_error(
                action,
                status_code,
                code,
                request_id,
                message,
            )));
        }

        Ok(object.clone())
    }

    pub(crate) async fn add_domain_record(
        &self,
        domain: &str,
        rr: &str,
        record_type: &str,
        value: &str,
        ttl: u32,
    ) -> Result<String, SslError> {
        let mut params = BTreeMap::new();
        params.insert("DomainName".to_string(), domain.to_string());
        params.insert("RR".to_string(), rr.to_string());
        params.insert("Type".to_string(), record_type.to_string());
        params.insert("Value".to_string(), value.to_string());
        params.insert("TTL".to_string(), ttl.to_string());
        let response = self
            .call_rpc(
                &self.endpoints.alidns,
                ALIDNS_VERSION,
                "AddDomainRecord",
                params,
            )
            .await?;
        match response.get("RecordId") {
            Some(Value::String(record_id)) if !record_id.trim().is_empty() => {
                Ok(record_id.trim().to_string())
            }
            Some(Value::Number(record_id)) => Ok(record_id.to_string()),
            _ => Err(SslError::Dns(
                "aliyun AddDomainRecord response missing RecordId".to_string(),
            )),
        }
    }

    pub(crate) async fn delete_domain_record(&self, record_id: &str) -> Result<(), SslError> {
        let mut params = BTreeMap::new();
        params.insert("RecordId".to_string(), record_id.to_string());
        self.call_rpc(
            &self.endpoints.alidns,
            ALIDNS_VERSION,
            "DeleteDomainRecord",
            params,
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn describe_domain_info(&self, domain: &str) -> Result<Vec<String>, SslError> {
        let mut params = BTreeMap::new();
        params.insert("DomainName".to_string(), domain.to_string());
        let response = self
            .call_rpc(
                &self.endpoints.alidns,
                ALIDNS_VERSION,
                "DescribeDomainInfo",
                params,
            )
            .await?;
        let servers = response
            .get("DnsServers")
            .and_then(Value::as_object)
            .and_then(|servers| servers.get("DnsServer"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SslError::Dns(
                    "aliyun DescribeDomainInfo response missing DnsServers.DnsServer".to_string(),
                )
            })?;

        let mut authoritative = Vec::new();
        for server in servers {
            let server = server.as_str().ok_or_else(|| {
                SslError::Dns(
                    "aliyun DescribeDomainInfo response has invalid DnsServers.DnsServer entry"
                        .to_string(),
                )
            })?;
            let server = server.trim();
            if !server.is_empty() {
                authoritative.push(server.to_string());
            }
        }
        if authoritative.is_empty() {
            return Err(SslError::Dns(
                "aliyun DescribeDomainInfo response missing DnsServers.DnsServer".to_string(),
            ));
        }
        Ok(authoritative)
    }

    pub async fn upload_user_certificate(
        &self,
        name: &str,
        cert_pem: &str,
        key_pem: &str,
    ) -> Result<String, SslError> {
        let mut params = BTreeMap::new();
        params.insert("Name".to_string(), name.to_string());
        params.insert("Cert".to_string(), cert_pem.to_string());
        params.insert("Key".to_string(), key_pem.to_string());
        let response = self
            .call_rpc(
                &self.endpoints.cas,
                CAS_VERSION,
                "UploadUserCertificate",
                params,
            )
            .await?;
        let cert_id = match response.get("CertId") {
            Some(Value::String(cert_id)) if !cert_id.trim().is_empty() => cert_id.trim(),
            Some(Value::Number(cert_id)) => return Ok(format!("{cert_id}-cn-hangzhou")),
            _ => {
                return Err(SslError::Dns(
                    "aliyun UploadUserCertificate response missing CertId".to_string(),
                ));
            }
        };
        Ok(format!("{cert_id}-cn-hangzhou"))
    }

    pub async fn list_listener_certificates(
        &self,
        listener_id: &str,
    ) -> Result<Vec<ListenerCertificate>, SslError> {
        let mut certificates = Vec::new();
        let mut next_token: Option<String> = None;
        for _ in 0..MAX_LIST_CERTIFICATES_PAGES {
            let mut params = BTreeMap::new();
            params.insert("ListenerId".to_string(), listener_id.to_string());
            params.insert("MaxResults".to_string(), "100".to_string());
            if let Some(token) = next_token.as_deref() {
                params.insert("NextToken".to_string(), token.to_string());
            }
            let response = self
                .call_rpc(
                    &self.endpoints.alb,
                    ALB_VERSION,
                    "ListListenerCertificates",
                    params,
                )
                .await?;
            let entries = response
                .get("Certificates")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    SslError::Dns(
                        "aliyun ListListenerCertificates response missing Certificates".to_string(),
                    )
                })?;
            for entry in entries {
                let object = entry.as_object().ok_or_else(|| {
                    SslError::Dns(
                        "aliyun ListListenerCertificates response has invalid Certificates entry"
                            .to_string(),
                    )
                })?;
                let certificate_id = match object.get("CertificateId") {
                    Some(Value::String(id)) if !id.trim().is_empty() => id.trim().to_string(),
                    _ => {
                        return Err(SslError::Dns(
                            "aliyun ListListenerCertificates response missing CertificateId"
                                .to_string(),
                        ));
                    }
                };
                let is_default = match object.get("IsDefault") {
                    None => false,
                    Some(Value::Bool(is_default)) => *is_default,
                    Some(_) => {
                        return Err(SslError::Dns(
                            "aliyun ListListenerCertificates response has invalid IsDefault"
                                .to_string(),
                        ));
                    }
                };
                let status = match object.get("Status") {
                    None => String::new(),
                    Some(Value::String(status)) => status.clone(),
                    Some(_) => {
                        return Err(SslError::Dns(
                            "aliyun ListListenerCertificates response has invalid Status"
                                .to_string(),
                        ));
                    }
                };
                certificates.push(ListenerCertificate {
                    certificate_id,
                    is_default,
                    status,
                });
            }
            let token = response
                .get("NextToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if token.is_empty() {
                return Ok(certificates);
            }
            next_token = Some(token.to_string());
        }
        Err(SslError::Dns(
            "aliyun ListListenerCertificates exceeded 100 page limit".to_string(),
        ))
    }

    pub async fn update_listener_attribute(
        &self,
        listener_id: &str,
        cert_id: &str,
    ) -> Result<(), SslError> {
        let mut params = BTreeMap::new();
        params.insert("ListenerId".to_string(), listener_id.to_string());
        params.insert(
            "Certificates.1.CertificateId".to_string(),
            cert_id.to_string(),
        );
        self.call_rpc(
            &self.endpoints.alb,
            ALB_VERSION,
            "UpdateListenerAttribute",
            params,
        )
        .await?;
        Ok(())
    }

    pub async fn associate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
    ) -> Result<(), SslError> {
        self.mutate_additional_certificates(
            listener_id,
            cert_ids,
            "AssociateAdditionalCertificatesWithListener",
        )
        .await
    }

    pub async fn dissociate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
    ) -> Result<(), SslError> {
        self.mutate_additional_certificates(
            listener_id,
            cert_ids,
            "DissociateAdditionalCertificatesFromListener",
        )
        .await
    }

    async fn mutate_additional_certificates(
        &self,
        listener_id: &str,
        cert_ids: &[String],
        action: &str,
    ) -> Result<(), SslError> {
        if cert_ids.is_empty() {
            return Ok(());
        }
        let mut params = BTreeMap::new();
        params.insert("ListenerId".to_string(), listener_id.to_string());
        for (index, cert_id) in cert_ids.iter().enumerate() {
            params.insert(
                format!("Certificates.{}.CertificateId", index + 1),
                cert_id.clone(),
            );
        }
        self.call_rpc(&self.endpoints.alb, ALB_VERSION, action, params)
            .await?;
        Ok(())
    }
}

pub(crate) struct AliyunDnsProvider {
    client: AliyunRpcClient,
    ttl: u32,
}

impl AliyunDnsProvider {
    pub fn from_target(target: &SslTarget) -> Result<Self, SslError> {
        let tessera_config::CertificateChallenge::Dns01 { dns, .. } = &target.challenge else {
            return Err(SslError::Dns(
                "http-01 targets do not use a DNS provider".to_string(),
            ));
        };
        if !dns.provider.eq_ignore_ascii_case("aliyun") {
            return Err(SslError::Dns(format!(
                "unsupported DNS provider for aliyun: {}",
                dns.provider.trim()
            )));
        }
        let access_key_id = dns.access_key_id.trim();
        let access_key_secret = dns.access_key_secret.trim();
        if access_key_id.is_empty() || access_key_secret.is_empty() {
            return Err(SslError::Dns(
                "aliyun DNS provider requires access_key_id and access_key_secret".to_string(),
            ));
        }
        let client = AliyunRpcClient::new(
            access_key_id,
            access_key_secret,
            DEFAULT_ALB_REGION,
            dns.endpoint.as_deref(),
        )?;
        let ttl = if dns.ttl == 0 { DEFAULT_TTL } else { dns.ttl };
        Ok(Self { client, ttl })
    }

    fn effective_ttl(&self, ttl: u32) -> u32 {
        if ttl == 0 { self.ttl } else { ttl }
    }
}

#[async_trait]
impl DnsProvider for AliyunDnsProvider {
    async fn add_txt(
        &self,
        zone: &str,
        rr: &str,
        value: &str,
        ttl: u32,
    ) -> Result<String, SslError> {
        self.client
            .add_domain_record(zone, rr, "TXT", value, self.effective_ttl(ttl))
            .await
    }

    async fn delete_record(&self, _zone: &str, record_id: &str) -> Result<(), SslError> {
        self.client.delete_domain_record(record_id).await
    }

    async fn authoritative_servers(&self, zone: &str) -> Result<Vec<String>, SslError> {
        self.client.describe_domain_info(zone).await
    }
}

fn build_http_client() -> Result<reqwest::Client, &'static str> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|err| reqwest_error_kind(&err))
}

fn reqwest_error_kind(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connection error"
    } else if err.is_body() {
        "body error"
    } else {
        "request error"
    }
}

async fn read_limited_body(
    mut response: reqwest::Response,
    action: &str,
) -> Result<Vec<u8>, SslError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| {
        SslError::Dns(format!(
            "aliyun {action} response read failed: {}",
            reqwest_error_kind(&err)
        ))
    })? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(SslError::Dns(format!(
                "aliyun {action} response exceeds 1 MiB limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn summarize_rpc_error(
    action: &str,
    status: u16,
    code: &str,
    request_id: &str,
    message: &str,
) -> String {
    let code = if code.is_empty() { "<none>" } else { code };
    let message: String = message.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
    format!(
        "aliyun {action} failed (HTTP {status}): Code={code} RequestId={request_id} Message={message}"
    )
}

fn format_timestamp(timestamp: OffsetDateTime) -> String {
    let timestamp = timestamp.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        timestamp.year(),
        u8::from(timestamp.month()),
        timestamp.day(),
        timestamp.hour(),
        timestamp.minute(),
        timestamp.second()
    )
}

fn generate_nonce() -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes: [u8; 16] = rand::random();
    let mut nonce = String::with_capacity(32);
    for byte in bytes {
        nonce.push(HEX[(byte >> 4) as usize] as char);
        nonce.push(HEX[(byte & 0x0f) as usize] as char);
    }
    nonce
}

fn sign_rpc(method: &str, secret: &str, params: &BTreeMap<String, String>) -> String {
    let canonical = params
        .iter()
        .filter(|(key, _)| key.as_str() != "Signature")
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let string_to_sign = format!(
        "{}&%2F&{}",
        method.to_ascii_uppercase(),
        percent_encode(&canonical)
    );
    let mut mac = Hmac::<Sha1>::new_from_slice(format!("{secret}&").as_bytes())
        .expect("HMAC-SHA1 accepts keys of any length");
    mac.update(string_to_sign.as_bytes());
    BASE64_STANDARD.encode(mac.finalize().into_bytes())
}

fn canonical_query(params: &BTreeMap<String, String>) -> String {
    params
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::{Arc, Mutex};

    use axum::extract::{Form, State};
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use serde_json::{Value, json};
    use time::OffsetDateTime;

    use super::*;
    use crate::SslTarget;
    use crate::dns::DnsProvider;
    use crate::test_support::spawn_http;
    use tessera_config::{DeployConfig, DnsConfig};

    type CapturedForm = Arc<Mutex<Option<BTreeMap<String, String>>>>;
    type CapturedForms = Arc<Mutex<Vec<BTreeMap<String, String>>>>;

    fn fixed_timestamp() -> OffsetDateTime {
        let date = time::Date::from_calendar_date(2026, time::Month::January, 2).unwrap();
        let clock = time::Time::from_hms(3, 4, 5).unwrap();
        time::PrimitiveDateTime::new(date, clock).assume_utc()
    }

    fn test_endpoints(base: &str) -> AliyunEndpoints {
        AliyunEndpoints {
            alidns: base.to_string(),
            cas: base.to_string(),
            alb: base.to_string(),
        }
    }

    fn add_record_params() -> BTreeMap<String, String> {
        let mut params = BTreeMap::new();
        params.insert("DomainName".to_string(), "example.com".to_string());
        params.insert("RR".to_string(), "_acme-challenge".to_string());
        params.insert("TTL".to_string(), "600".to_string());
        params.insert("Type".to_string(), "TXT".to_string());
        params.insert("Value".to_string(), "token-value".to_string());
        params
    }

    fn make_target(
        provider: &str,
        endpoint: Option<&str>,
        ttl: u32,
        access_key_id: &str,
        access_key_secret: &str,
    ) -> SslTarget {
        SslTarget {
            id: "site/cert".to_string(),
            site_id: "site".to_string(),
            name: "cert".to_string(),
            domains: vec!["example.com".to_string()],
            challenge: tessera_config::CertificateChallenge::Dns01 {
                zone: "example.com".to_string(),
                dns: DnsConfig {
                    provider: provider.to_string(),
                    access_key_id: access_key_id.to_string(),
                    access_key_secret: access_key_secret.to_string(),
                    secret_id: String::new(),
                    secret_key: String::new(),
                    endpoint: endpoint.map(str::to_string),
                    ttl,
                },
            },
            deploy: DeployConfig::Local,
        }
    }

    async fn capture_success(
        State(captured): State<CapturedForm>,
        Form(form): Form<BTreeMap<String, String>>,
    ) -> Json<Value> {
        *captured.lock().unwrap() = Some(form);
        Json(json!({"RequestId": "req-ok", "RecordId": "rec-1"}))
    }

    async fn provider_handler(
        State(forms): State<CapturedForms>,
        Form(form): Form<BTreeMap<String, String>>,
    ) -> Json<Value> {
        let action = form.get("Action").cloned().unwrap_or_default();
        forms.lock().unwrap().push(form);
        let body = match action.as_str() {
            "AddDomainRecord" => json!({"RequestId": "r1", "RecordId": "rec-1"}),
            "DescribeDomainInfo" => json!({
                "RequestId": "r2",
                "DnsServers": {"DnsServer": ["ns1.example.com", "ns2.example.com"]}
            }),
            "DeleteDomainRecord" => json!({"RequestId": "r3"}),
            _ => json!({"Code": "InvalidAction", "Message": "unknown action"}),
        };
        Json(body)
    }

    #[test]
    fn rpc_signature_matches_fixed_vector() {
        let params: BTreeMap<String, String> = [
            ("AccessKeyId", "test-key"),
            ("Action", "AddDomainRecord"),
            ("DomainName", "example.com"),
            ("Format", "JSON"),
            ("RR", "_acme-challenge"),
            ("SignatureMethod", "HMAC-SHA1"),
            ("SignatureNonce", "fixed-nonce"),
            ("SignatureVersion", "1.0"),
            ("TTL", "600"),
            ("Timestamp", "2026-01-02T03:04:05Z"),
            ("Type", "TXT"),
            ("Value", "token-value"),
            ("Version", "2015-01-09"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();

        assert_eq!(
            sign_rpc("POST", "test-secret", &params),
            "KSuSF/+/qrKYbTPHBcWYrJY0Gsg="
        );
    }

    #[test]
    fn percent_encoding_encodes_space_star_slash_only_as_rfc3986() {
        assert_eq!(percent_encode("a b*~/"), "a%20b%2A~%2F");
        assert_eq!(
            percent_encode("AZaz09-_.~:/?#[]@!$&'()+,;="),
            "AZaz09-_.~%3A%2F%3F%23%5B%5D%40%21%24%26%27%28%29%2B%2C%3B%3D"
        );
        assert_eq!(percent_encode("é"), "%C3%A9");
        assert_eq!(percent_encode("a+b"), "a%2Bb");
    }

    #[tokio::test]
    async fn rpc_call_signs_form_and_maps_errors_without_secrets() {
        let captured: CapturedForm = Arc::new(Mutex::new(None));
        let router = Router::new()
            .route("/", post(capture_success))
            .with_state(captured.clone());
        let (base, handle) = spawn_http(router).await;

        let client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let response = client
            .call_rpc(&base, "2015-01-09", "AddDomainRecord", add_record_params())
            .await
            .expect("RPC call should succeed");
        assert_eq!(
            response.get("RecordId").and_then(Value::as_str),
            Some("rec-1")
        );

        let form = captured
            .lock()
            .unwrap()
            .take()
            .expect("fake server should capture the form body");
        let form_map: HashMap<_, _> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(form_map.get("Action"), Some(&"AddDomainRecord"));
        assert_eq!(form_map.get("Version"), Some(&"2015-01-09"));
        assert_eq!(form_map.get("Format"), Some(&"JSON"));
        assert_eq!(form_map.get("AccessKeyId"), Some(&"test-key"));
        assert_eq!(form_map.get("SignatureMethod"), Some(&"HMAC-SHA1"));
        assert_eq!(form_map.get("SignatureVersion"), Some(&"1.0"));
        assert_eq!(form_map.get("SignatureNonce"), Some(&"fixed-nonce"));
        assert_eq!(form_map.get("Timestamp"), Some(&"2026-01-02T03:04:05Z"));
        assert_eq!(form_map.get("TTL"), Some(&"600"));
        assert_eq!(form_map.get("Value"), Some(&"token-value"));
        assert_eq!(
            form_map.get("Signature"),
            Some(&"KSuSF/+/qrKYbTPHBcWYrJY0Gsg=")
        );
        handle.abort();

        let error_router = Router::new().route(
            "/",
            post(|| async {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "Code": "InvalidDomainName.NoExist",
                        "RequestId": "req-1",
                        "Message": "bad"
                    })),
                )
            }),
        );
        let (error_base, error_handle) = spawn_http(error_router).await;
        let error_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&error_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = error_client
            .call_rpc(
                &error_base,
                "2015-01-09",
                "AddDomainRecord",
                add_record_params(),
            )
            .await
            .expect_err("HTTP error must fail");
        assert!(matches!(err, SslError::Dns(_)));
        let message = err.to_string();
        assert!(message.contains("InvalidDomainName.NoExist"));
        assert!(message.contains("req-1"));
        assert!(message.contains("AddDomainRecord"));
        assert!(message.contains("400"));
        assert!(!message.contains("test-secret"));
        assert!(!message.contains("test-key"));
        assert!(!message.contains("token-value"));
        assert!(!message.contains("Signature"));
        error_handle.abort();
    }

    #[tokio::test]
    async fn rpc_call_rejects_json_error_envelope_with_http_200() {
        let router = Router::new().route(
            "/",
            post(|| async {
                Json(json!({
                    "Code": "Throttling.User",
                    "RequestId": "req-2",
                    "Message": "slow down"
                }))
            }),
        );
        let (base, handle) = spawn_http(router).await;
        let client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = client
            .call_rpc(&base, "2015-01-09", "AddDomainRecord", add_record_params())
            .await
            .expect_err("JSON Code envelope must fail even with HTTP 200");
        let message = err.to_string();
        assert!(message.contains("Throttling.User"));
        assert!(message.contains("req-2"));
        assert!(!message.contains("test-secret"));
        handle.abort();
    }

    #[tokio::test]
    async fn rpc_call_rejects_empty_and_oversized_responses() {
        let empty_router = Router::new().route("/", post(|| async { StatusCode::OK }));
        let (empty_base, empty_handle) = spawn_http(empty_router).await;
        let empty_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&empty_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = empty_client
            .call_rpc(
                &empty_base,
                "2015-01-09",
                "AddDomainRecord",
                add_record_params(),
            )
            .await
            .expect_err("empty response must fail");
        assert!(err.to_string().contains("empty response"));
        empty_handle.abort();

        let oversized_router = Router::new().route(
            "/",
            post(|| async { (StatusCode::OK, "x".repeat(1024 * 1024 + 1)) }),
        );
        let (oversized_base, oversized_handle) = spawn_http(oversized_router).await;
        let oversized_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&oversized_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = oversized_client
            .call_rpc(
                &oversized_base,
                "2015-01-09",
                "AddDomainRecord",
                add_record_params(),
            )
            .await
            .expect_err("oversized response must fail");
        let message = err.to_string();
        assert!(message.contains("1 MiB"));
        assert!(message.len() < 500);
        oversized_handle.abort();
    }

    #[tokio::test]
    async fn aliyun_dns_provider_handles_add_delete_and_authoritative_servers() {
        let forms: CapturedForms = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .route("/", post(provider_handler))
            .with_state(forms.clone());
        let (base, handle) = spawn_http(router).await;

        let provider = AliyunDnsProvider::from_target(&make_target(
            "Aliyun",
            Some(&base),
            0,
            "test-key",
            "test-secret",
        ))
        .expect("provider should construct");
        assert_eq!(
            provider
                .add_txt("example.com", "_acme-challenge", "token-value", 0)
                .await
                .expect("default TTL add should succeed"),
            "rec-1"
        );
        assert_eq!(
            provider
                .add_txt("example.com", "_acme-challenge", "token-value", 900)
                .await
                .expect("custom TTL add should succeed"),
            "rec-1"
        );
        provider
            .delete_record("example.com", "rec-1")
            .await
            .expect("delete should succeed");
        assert_eq!(
            provider
                .authoritative_servers("example.com")
                .await
                .expect("authoritative servers should succeed"),
            vec!["ns1.example.com".to_string(), "ns2.example.com".to_string()]
        );

        let configured = AliyunDnsProvider::from_target(&make_target(
            "aliyun",
            Some(&base),
            300,
            "test-key",
            "test-secret",
        ))
        .expect("provider should construct");
        configured
            .add_txt("example.com", "_acme-challenge", "configured-ttl", 0)
            .await
            .expect("configured TTL add should succeed");
        configured
            .add_txt("example.com", "_acme-challenge", "override-ttl", 1200)
            .await
            .expect("override TTL add should succeed");
        handle.abort();

        let recorded = forms.lock().unwrap().clone();
        assert_eq!(recorded.len(), 6);
        assert_eq!(
            recorded[0].get("Action").map(String::as_str),
            Some("AddDomainRecord")
        );
        assert_eq!(recorded[0].get("TTL").map(String::as_str), Some("600"));
        assert_eq!(
            recorded[0].get("DomainName").map(String::as_str),
            Some("example.com")
        );
        assert_eq!(
            recorded[0].get("RR").map(String::as_str),
            Some("_acme-challenge")
        );
        assert_eq!(recorded[0].get("Type").map(String::as_str), Some("TXT"));
        assert_eq!(
            recorded[0].get("Value").map(String::as_str),
            Some("token-value")
        );
        assert_eq!(
            recorded[0].get("Version").map(String::as_str),
            Some("2015-01-09")
        );
        assert_eq!(
            recorded[0].get("AccessKeyId").map(String::as_str),
            Some("test-key")
        );
        assert!(recorded[0].contains_key("Signature"));
        assert_eq!(recorded[1].get("TTL").map(String::as_str), Some("900"));
        assert_eq!(
            recorded[2].get("Action").map(String::as_str),
            Some("DeleteDomainRecord")
        );
        assert_eq!(
            recorded[2].get("RecordId").map(String::as_str),
            Some("rec-1")
        );
        assert_eq!(
            recorded[3].get("Action").map(String::as_str),
            Some("DescribeDomainInfo")
        );
        assert_eq!(
            recorded[3].get("DomainName").map(String::as_str),
            Some("example.com")
        );
        assert_eq!(recorded[4].get("TTL").map(String::as_str), Some("300"));
        assert_eq!(recorded[5].get("TTL").map(String::as_str), Some("1200"));
    }

    #[tokio::test]
    async fn aliyun_dns_provider_rejects_missing_response_fields() {
        let router = Router::new().route("/", post(|| async { Json(json!({"RequestId": "r1"})) }));
        let (base, handle) = spawn_http(router).await;
        let provider = AliyunDnsProvider::from_target(&make_target(
            "aliyun",
            Some(&base),
            0,
            "test-key",
            "test-secret",
        ))
        .expect("provider should construct");

        let err = provider
            .add_txt("example.com", "_acme-challenge", "value", 0)
            .await
            .expect_err("missing RecordId must fail");
        assert!(err.to_string().contains("RecordId"));

        let err = provider
            .authoritative_servers("example.com")
            .await
            .expect_err("missing DnsServers must fail");
        assert!(err.to_string().contains("DnsServers"));
        handle.abort();
    }

    #[test]
    fn aliyun_dns_provider_requires_aliyun_and_credentials() {
        for (id, secret) in [
            ("", "test-secret"),
            ("   ", "test-secret"),
            ("test-key", ""),
            ("test-key", "  "),
        ] {
            let target = make_target("aliyun", None, 0, id, secret);
            match AliyunDnsProvider::from_target(&target) {
                Err(SslError::Dns(message)) => assert_eq!(
                    message,
                    "aliyun DNS provider requires access_key_id and access_key_secret"
                ),
                Ok(_) => panic!("empty credentials must be rejected"),
                Err(other) => panic!("unexpected error variant: {other}"),
            }
        }

        let target = make_target("dnspod", None, 0, "test-key", "test-secret");
        match AliyunDnsProvider::from_target(&target) {
            Err(SslError::Dns(_)) => {}
            Ok(_) => panic!("non-aliyun provider must be rejected"),
            Err(other) => panic!("unexpected error variant: {other}"),
        }
    }

    async fn cas_alb_handler(
        State(forms): State<CapturedForms>,
        Form(form): Form<BTreeMap<String, String>>,
    ) -> Json<Value> {
        let action = form.get("Action").cloned().unwrap_or_default();
        forms.lock().unwrap().push(form);
        let body = match action.as_str() {
            "UploadUserCertificate" => json!({"RequestId": "r1", "CertId": "123"}),
            "UpdateListenerAttribute" => json!({"RequestId": "r2"}),
            "AssociateAdditionalCertificatesWithListener" => json!({"RequestId": "r3"}),
            "DissociateAdditionalCertificatesFromListener" => json!({"RequestId": "r4"}),
            _ => json!({"Code": "InvalidAction", "Message": "unknown action"}),
        };
        Json(body)
    }

    async fn list_certs_handler(
        State(forms): State<CapturedForms>,
        Form(form): Form<BTreeMap<String, String>>,
    ) -> Json<Value> {
        let next_token = form.get("NextToken").cloned();
        forms.lock().unwrap().push(form);
        match next_token.as_deref() {
            None => Json(json!({
                "RequestId": "r1",
                "Certificates": [
                    {"CertificateId": "cert-1", "IsDefault": true, "Status": "Associated"}
                ],
                "NextToken": "page-2"
            })),
            Some("page-2") => Json(json!({
                "RequestId": "r2",
                "Certificates": [
                    {"CertificateId": "cert-2"}
                ]
            })),
            _ => Json(json!({"Code": "InvalidParameter", "Message": "bad token"})),
        }
    }

    #[tokio::test]
    async fn upload_user_certificate_appends_region_suffix_and_sends_cert_pem() {
        let forms: CapturedForms = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .route("/", post(cas_alb_handler))
            .with_state(forms.clone());
        let (base, handle) = spawn_http(router).await;
        let client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&base),
            fixed_timestamp(),
            "fixed-nonce",
        );

        let cert_id = client
            .upload_user_certificate("alpha-web-20260102T030405Z", "CERT-PEM", "KEY-PEM")
            .await
            .expect("upload should succeed");
        assert_eq!(cert_id, "123-cn-hangzhou");
        handle.abort();

        let recorded = forms.lock().unwrap().clone();
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            recorded[0].get("Action").map(String::as_str),
            Some("UploadUserCertificate")
        );
        assert_eq!(
            recorded[0].get("Version").map(String::as_str),
            Some("2020-04-07")
        );
        assert_eq!(
            recorded[0].get("Name").map(String::as_str),
            Some("alpha-web-20260102T030405Z")
        );
        assert_eq!(
            recorded[0].get("Cert").map(String::as_str),
            Some("CERT-PEM")
        );
        assert_eq!(recorded[0].get("Key").map(String::as_str), Some("KEY-PEM"));

        let missing_router =
            Router::new().route("/", post(|| async { Json(json!({"RequestId": "r1"})) }));
        let (missing_base, missing_handle) = spawn_http(missing_router).await;
        let missing_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&missing_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = missing_client
            .upload_user_certificate("name", "CERT-PEM", "KEY-PEM")
            .await
            .expect_err("missing CertId must fail");
        assert!(err.to_string().contains("CertId"));
        assert!(!err.to_string().contains("CERT-PEM"));
        assert!(!err.to_string().contains("KEY-PEM"));
        missing_handle.abort();
    }

    #[tokio::test]
    async fn list_listener_certificates_follows_next_token_and_parses_entries() {
        let forms: CapturedForms = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .route("/", post(list_certs_handler))
            .with_state(forms.clone());
        let (base, handle) = spawn_http(router).await;
        let client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&base),
            fixed_timestamp(),
            "fixed-nonce",
        );

        let certificates = client
            .list_listener_certificates("listener-1")
            .await
            .expect("list should succeed");
        handle.abort();

        assert_eq!(certificates.len(), 2);
        assert_eq!(certificates[0].certificate_id, "cert-1");
        assert!(certificates[0].is_default);
        assert_eq!(certificates[0].status, "Associated");
        assert_eq!(certificates[1].certificate_id, "cert-2");
        assert!(!certificates[1].is_default);
        assert_eq!(certificates[1].status, "");

        let recorded = forms.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2);
        for form in &recorded {
            assert_eq!(
                form.get("Action").map(String::as_str),
                Some("ListListenerCertificates")
            );
            assert_eq!(form.get("Version").map(String::as_str), Some("2020-06-16"));
            assert_eq!(
                form.get("ListenerId").map(String::as_str),
                Some("listener-1")
            );
            assert_eq!(form.get("MaxResults").map(String::as_str), Some("100"));
        }
        assert!(!recorded[0].contains_key("NextToken"));
        assert_eq!(
            recorded[1].get("NextToken").map(String::as_str),
            Some("page-2")
        );

        let missing_router =
            Router::new().route("/", post(|| async { Json(json!({"RequestId": "r1"})) }));
        let (missing_base, missing_handle) = spawn_http(missing_router).await;
        let missing_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&missing_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = missing_client
            .list_listener_certificates("listener-1")
            .await
            .expect_err("missing Certificates must fail");
        assert!(err.to_string().contains("Certificates"));
        missing_handle.abort();

        let non_array_router = Router::new().route(
            "/",
            post(|| async { Json(json!({"Certificates": "oops"})) }),
        );
        let (non_array_base, non_array_handle) = spawn_http(non_array_router).await;
        let non_array_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&non_array_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = non_array_client
            .list_listener_certificates("listener-1")
            .await
            .expect_err("non-array Certificates must fail");
        assert!(err.to_string().contains("Certificates"));
        non_array_handle.abort();

        let missing_id_router = Router::new().route(
            "/",
            post(|| async { Json(json!({"Certificates": [{"IsDefault": true}]})) }),
        );
        let (missing_id_base, missing_id_handle) = spawn_http(missing_id_router).await;
        let missing_id_client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&missing_id_base),
            fixed_timestamp(),
            "fixed-nonce",
        );
        let err = missing_id_client
            .list_listener_certificates("listener-1")
            .await
            .expect_err("missing CertificateId must fail");
        assert!(err.to_string().contains("CertificateId"));
        missing_id_handle.abort();
    }

    #[tokio::test]
    async fn alb_mutation_actions_send_indexed_certificate_params() {
        let forms: CapturedForms = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .route("/", post(cas_alb_handler))
            .with_state(forms.clone());
        let (base, handle) = spawn_http(router).await;
        let client = AliyunRpcClient::for_test(
            "test-key",
            "test-secret",
            test_endpoints(&base),
            fixed_timestamp(),
            "fixed-nonce",
        );

        client
            .update_listener_attribute("listener-1", "cert-1")
            .await
            .expect("update should succeed");
        client
            .associate_additional_certificates(
                "listener-1",
                &["cert-1".to_string(), "cert-2".to_string()],
            )
            .await
            .expect("associate should succeed");
        client
            .dissociate_additional_certificates("listener-1", &["cert-3".to_string()])
            .await
            .expect("dissociate should succeed");
        client
            .associate_additional_certificates("listener-1", &[])
            .await
            .expect("empty associate should be a no-op");
        client
            .dissociate_additional_certificates("listener-1", &[])
            .await
            .expect("empty dissociate should be a no-op");
        handle.abort();

        let recorded = forms.lock().unwrap().clone();
        assert_eq!(recorded.len(), 3);

        assert_eq!(
            recorded[0].get("Action").map(String::as_str),
            Some("UpdateListenerAttribute")
        );
        assert_eq!(
            recorded[0].get("Version").map(String::as_str),
            Some("2020-06-16")
        );
        assert_eq!(
            recorded[0].get("ListenerId").map(String::as_str),
            Some("listener-1")
        );
        assert_eq!(
            recorded[0]
                .get("Certificates.1.CertificateId")
                .map(String::as_str),
            Some("cert-1")
        );

        assert_eq!(
            recorded[1].get("Action").map(String::as_str),
            Some("AssociateAdditionalCertificatesWithListener")
        );
        assert_eq!(
            recorded[1]
                .get("Certificates.1.CertificateId")
                .map(String::as_str),
            Some("cert-1")
        );
        assert_eq!(
            recorded[1]
                .get("Certificates.2.CertificateId")
                .map(String::as_str),
            Some("cert-2")
        );

        assert_eq!(
            recorded[2].get("Action").map(String::as_str),
            Some("DissociateAdditionalCertificatesFromListener")
        );
        assert_eq!(
            recorded[2]
                .get("Certificates.1.CertificateId")
                .map(String::as_str),
            Some("cert-3")
        );
        assert!(!recorded[2].contains_key("Certificates.2.CertificateId"));
    }
}
