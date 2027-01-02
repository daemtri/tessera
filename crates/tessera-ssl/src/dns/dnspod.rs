// Consumed by the DNS provider factory and ACME issuer in later tasks; keep
// the module's crate-visible surface stable while it is not yet wired in.
#![allow(dead_code)]

use std::time::Duration;

use async_trait::async_trait;
use hmac::{Hmac, Mac};
use reqwest::header::CONTENT_TYPE;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use url::Url;

use crate::dns::DnsProvider;
use crate::{SslError, SslTarget};

const DEFAULT_ENDPOINT: &str = "https://dnspod.tencentcloudapi.com";
const API_VERSION: &str = "2021-03-23";
const DEFAULT_TTL: u32 = 600;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_ERROR_MESSAGE_CHARS: usize = 200;

pub(crate) fn dnspod_authorization(
    secret_id: &str,
    secret_key: &str,
    host: &str,
    path: &str,
    action: &str,
    timestamp: &str,
    payload: &[u8],
) -> String {
    let date = timestamp
        .parse::<i64>()
        .ok()
        .and_then(|seconds| OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map(|time| {
            format!(
                "{:04}-{:02}-{:02}",
                time.year(),
                u8::from(time.month()),
                time.day()
            )
        })
        .unwrap_or_else(|| "1970-01-01".to_string());

    let canonical_request = format!(
        "POST\n{path}\n\ncontent-type:application/json; charset=utf-8\nhost:{host}\nx-tc-action:{}\n\ncontent-type;host;x-tc-action\n{}",
        action.to_ascii_lowercase(),
        sha256_hex(payload)
    );
    let credential_scope = format!("{date}/dnspod/tc3_request");
    let string_to_sign = format!(
        "TC3-HMAC-SHA256\n{timestamp}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let secret_date = hmac_sha256(format!("TC3{secret_key}").as_bytes(), date.as_bytes());
    let secret_service = hmac_sha256(&secret_date, b"dnspod");
    let secret_signing = hmac_sha256(&secret_service, b"tc3_request");
    let signature = hex_encode(&hmac_sha256(&secret_signing, string_to_sign.as_bytes()));

    format!(
        "TC3-HMAC-SHA256 Credential={secret_id}/{credential_scope}, SignedHeaders=content-type;host;x-tc-action, Signature={signature}"
    )
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key).expect("HMAC-SHA256 accepts keys of any length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&Sha256::digest(data))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) struct DnspodClient {
    secret_id: String,
    secret_key: String,
    endpoint: String,
    http: reqwest::Client,
    fixed_timestamp: Option<String>,
}

impl DnspodClient {
    pub(crate) fn new(
        secret_id: &str,
        secret_key: &str,
        endpoint: Option<&str>,
    ) -> Result<Self, SslError> {
        let endpoint = endpoint
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty())
            .unwrap_or(DEFAULT_ENDPOINT)
            .to_string();
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|err| {
                SslError::Dns(format!(
                    "failed to build DNSPod HTTP client: {}",
                    reqwest_error_kind(&err)
                ))
            })?;
        Ok(Self {
            secret_id: secret_id.to_string(),
            secret_key: secret_key.to_string(),
            endpoint,
            http,
            fixed_timestamp: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        secret_id: &str,
        secret_key: &str,
        endpoint: &str,
        timestamp: &str,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .expect("build test DNSPod HTTP client");
        Self {
            secret_id: secret_id.to_string(),
            secret_key: secret_key.to_string(),
            endpoint: endpoint.to_string(),
            http,
            fixed_timestamp: Some(timestamp.to_string()),
        }
    }

    async fn call(&self, action: &str, payload: &Value) -> Result<Map<String, Value>, SslError> {
        let (url, host, path) = request_parts(&self.endpoint)?;
        let timestamp = self
            .fixed_timestamp
            .clone()
            .unwrap_or_else(|| OffsetDateTime::now_utc().unix_timestamp().to_string());
        let body = serde_json::to_vec(payload)
            .map_err(|_| SslError::Dns(format!("dnspod {action} failed to serialize request")))?;
        let authorization = dnspod_authorization(
            &self.secret_id,
            &self.secret_key,
            &host,
            &path,
            action,
            &timestamp,
            &body,
        );

        let response = self
            .http
            .post(url)
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .header("X-TC-Action", action)
            .header("X-TC-Version", API_VERSION)
            .header("X-TC-Timestamp", &timestamp)
            .header("Authorization", &authorization)
            .body(body)
            .send()
            .await
            .map_err(|err| {
                SslError::Dns(format!(
                    "dnspod {action} request failed: {}",
                    reqwest_error_kind(&err)
                ))
            })?;

        let status = response.status();
        let body = read_limited_body(response, action).await?;
        let status_code = status.as_u16();
        if body.is_empty() {
            return Err(SslError::Dns(format!(
                "dnspod {action} returned empty response (HTTP {status_code})"
            )));
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|_| {
            SslError::Dns(format!(
                "dnspod {action} returned invalid JSON (HTTP {status_code})"
            ))
        })?;
        let Some(root) = parsed.as_object() else {
            return Err(SslError::Dns(format!(
                "dnspod {action} returned non-object JSON response (HTTP {status_code})"
            )));
        };
        let response_object = root.get("Response").and_then(Value::as_object);
        let response_request_id = response_object
            .and_then(|response| response.get("RequestId"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();

        if let Some(error) = response_object
            .and_then(|response| response.get("Error"))
            .and_then(Value::as_object)
        {
            let code = error
                .get("Code")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let message = error
                .get("Message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let request_id = error
                .get("RequestId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|request_id| !request_id.is_empty())
                .unwrap_or(response_request_id);
            return Err(SslError::Dns(summarize_dnspod_error(
                action,
                status_code,
                code,
                request_id,
                message,
            )));
        }

        if !status.is_success() {
            return Err(SslError::Dns(summarize_dnspod_error(
                action,
                status_code,
                "",
                response_request_id,
                "",
            )));
        }

        let Some(response_object) = response_object else {
            return Err(SslError::Dns(format!(
                "dnspod {action} response missing Response (HTTP {status_code})"
            )));
        };
        Ok(response_object.clone())
    }

    pub(crate) async fn create_record(
        &self,
        zone: &str,
        rr: &str,
        value: &str,
        ttl: u32,
    ) -> Result<String, SslError> {
        let payload = json!({
            "Domain": zone,
            "SubDomain": rr,
            "RecordType": "TXT",
            "RecordLine": "默认",
            "Value": value,
            "TTL": ttl,
        });
        let response = self.call("CreateRecord", &payload).await?;
        match response.get("RecordId") {
            Some(Value::Number(record_id)) => Ok(record_id.to_string()),
            Some(Value::String(record_id)) if !record_id.trim().is_empty() => {
                Ok(record_id.trim().to_string())
            }
            _ => Err(SslError::Dns(
                "dnspod CreateRecord response missing RecordId".to_string(),
            )),
        }
    }

    pub(crate) async fn delete_record(&self, zone: &str, record_id: &str) -> Result<(), SslError> {
        let record_id: u64 = record_id
            .trim()
            .parse()
            .ok()
            .filter(|record_id| *record_id > 0)
            .ok_or_else(|| {
                SslError::Dns(
                    "dnspod DeleteRecord requires a positive integer RecordId".to_string(),
                )
            })?;
        let payload = json!({
            "Domain": zone,
            "RecordId": record_id,
        });
        self.call("DeleteRecord", &payload).await?;
        Ok(())
    }

    pub(crate) async fn describe_domain_servers(
        &self,
        zone: &str,
    ) -> Result<Vec<String>, SslError> {
        let payload = json!({
            "Type": "ALL",
            "Keyword": zone,
            "Limit": 100,
            "Offset": 0,
        });
        let response = self.call("DescribeDomainList", &payload).await?;
        let domains = response
            .get("DomainList")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                SslError::Dns("dnspod DescribeDomainList response missing DomainList".to_string())
            })?;
        let wanted = normalize_domain(zone);
        for domain in domains {
            let Some(domain) = domain.as_object() else {
                continue;
            };
            let Some(name) = domain.get("Name").and_then(Value::as_str) else {
                continue;
            };
            if normalize_domain(name) != wanted {
                continue;
            }
            let servers = domain
                .get("EffectiveDNS")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    SslError::Dns(
                        "dnspod DescribeDomainList response missing EffectiveDNS".to_string(),
                    )
                })?;
            let mut authoritative = Vec::new();
            for server in servers {
                let server = server.as_str().ok_or_else(|| {
                    SslError::Dns(
                        "dnspod DescribeDomainList response has invalid EffectiveDNS entry"
                            .to_string(),
                    )
                })?;
                let server = server.trim().trim_end_matches('.');
                if !server.is_empty() {
                    authoritative.push(server.to_string());
                }
            }
            if authoritative.is_empty() {
                return Err(SslError::Dns(
                    "dnspod DescribeDomainList response missing EffectiveDNS".to_string(),
                ));
            }
            return Ok(authoritative);
        }
        Err(SslError::Dns(
            "dnspod DescribeDomainList response missing matching domain".to_string(),
        ))
    }
}

fn request_parts(endpoint: &str) -> Result<(Url, String, String), SslError> {
    let parsed = Url::parse(endpoint.trim())
        .map_err(|_| SslError::Dns("invalid DNSPod endpoint URL".to_string()))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| SslError::Dns("DNSPod endpoint missing host".to_string()))?;
    let host = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let trimmed_path = parsed.path().trim_end_matches('/');
    let path = if trimmed_path.is_empty() {
        "/".to_string()
    } else {
        format!("{trimmed_path}/")
    };
    let mut url = parsed;
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok((url, host, path))
}

fn normalize_domain(domain: &str) -> String {
    domain.trim().trim_end_matches('.').to_ascii_lowercase()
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
            "dnspod {action} response read failed: {}",
            reqwest_error_kind(&err)
        ))
    })? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err(SslError::Dns(format!(
                "dnspod {action} response exceeds 1 MiB limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn summarize_dnspod_error(
    action: &str,
    status: u16,
    code: &str,
    request_id: &str,
    message: &str,
) -> String {
    let code = if code.is_empty() { "<none>" } else { code };
    let message: String = message.chars().take(MAX_ERROR_MESSAGE_CHARS).collect();
    format!(
        "dnspod {action} failed (HTTP {status}): Code={code} RequestId={request_id} Message={message}"
    )
}

pub(crate) struct DnspodProvider {
    client: DnspodClient,
    ttl: u32,
}

impl DnspodProvider {
    pub fn from_target(target: &SslTarget) -> Result<Self, SslError> {
        let tessera_config::CertificateChallenge::Dns01 { dns, .. } = &target.challenge else {
            return Err(SslError::Dns(
                "http-01 targets do not use a DNS provider".to_string(),
            ));
        };
        if !dns.provider.trim().eq_ignore_ascii_case("dnspod") {
            return Err(SslError::Dns(format!(
                "unsupported DNS provider for dnspod: {}",
                dns.provider.trim()
            )));
        }
        let secret_id = dns.secret_id.trim();
        let secret_key = dns.secret_key.trim();
        if secret_id.is_empty() || secret_key.is_empty() {
            return Err(SslError::Dns(
                "dnspod DNS provider requires secret_id and secret_key".to_string(),
            ));
        }
        let endpoint = dns
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty());
        let client = DnspodClient::new(secret_id, secret_key, endpoint)?;
        let ttl = if dns.ttl == 0 { DEFAULT_TTL } else { dns.ttl };
        Ok(Self { client, ttl })
    }

    fn effective_ttl(&self, ttl: u32) -> u32 {
        if ttl == 0 { self.ttl } else { ttl }
    }
}

#[async_trait]
impl DnsProvider for DnspodProvider {
    async fn add_txt(
        &self,
        zone: &str,
        rr: &str,
        value: &str,
        ttl: u32,
    ) -> Result<String, SslError> {
        self.client
            .create_record(zone, rr, value, self.effective_ttl(ttl))
            .await
    }

    async fn delete_record(&self, zone: &str, record_id: &str) -> Result<(), SslError> {
        self.client.delete_record(zone, record_id).await
    }

    async fn authoritative_servers(&self, zone: &str) -> Result<Vec<String>, SslError> {
        self.client.describe_domain_servers(zone).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::Router;
    use axum::extract::{OriginalUri, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use serde_json::{Value, json};

    use super::*;
    use crate::SslTarget;
    use crate::dns::DnsProvider;
    use crate::test_support::spawn_http;
    use tessera_config::{DeployConfig, DnsConfig};

    #[derive(Clone, Debug)]
    struct CapturedRequest {
        path: String,
        headers: HeaderMap,
        body: String,
    }

    type CapturedRequests = Arc<Mutex<Vec<CapturedRequest>>>;

    fn header_value(headers: &HeaderMap, name: &str) -> String {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string()
    }

    async fn capture_request(
        State(requests): State<CapturedRequests>,
        OriginalUri(uri): OriginalUri,
        headers: HeaderMap,
        body: String,
    ) -> Json<Value> {
        let action = header_value(&headers, "x-tc-action");
        requests.lock().unwrap().push(CapturedRequest {
            path: uri.path().to_string(),
            headers,
            body: body.clone(),
        });
        let payload: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let response = match action.as_str() {
            "CreateRecord" => json!({"Response": {"RecordId": 99, "RequestId": "req-create"}}),
            "DeleteRecord" => json!({"Response": {"RequestId": "req-delete"}}),
            "DescribeDomainList" => {
                let keyword = payload
                    .get("Keyword")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if keyword == "normalize.example" {
                    json!({
                        "Response": {
                            "DomainList": [
                                {"Name": "other.example", "EffectiveDNS": ["ns0.invalid"]},
                                {
                                    "Name": "Normalize.Example.",
                                    "EffectiveDNS": [
                                        "ns1.dnspod.net.",
                                        " ns2.dnspod.net ",
                                        ""
                                    ]
                                }
                            ],
                            "RequestId": "req-list"
                        }
                    })
                } else if keyword == "missing.example" {
                    json!({
                        "Response": {
                            "DomainList": [
                                {"Name": "missing.example", "EffectiveDNS": [""]}
                            ],
                            "RequestId": "req-list"
                        }
                    })
                } else {
                    json!({
                        "Response": {
                            "DomainList": [
                                {"Name": "other.com", "EffectiveDNS": ["ns0.dnspod.net"]},
                                {
                                    "Name": "example.com",
                                    "EffectiveDNS": ["ns1.dnspod.net", "ns2.dnspod.net"]
                                }
                            ],
                            "RequestId": "req-list"
                        }
                    })
                }
            }
            _ => json!({
                "Response": {
                    "Error": {"Code": "InvalidAction", "Message": "unknown action"},
                    "RequestId": "req-unknown"
                }
            }),
        };
        Json(response)
    }

    fn make_target(
        provider: &str,
        endpoint: Option<&str>,
        ttl: u32,
        secret_id: &str,
        secret_key: &str,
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
                    access_key_id: String::new(),
                    access_key_secret: String::new(),
                    secret_id: secret_id.to_string(),
                    secret_key: secret_key.to_string(),
                    endpoint: endpoint.map(str::to_string),
                    ttl,
                },
            },
            deploy: DeployConfig::Local,
        }
    }

    #[test]
    fn tc3_authorization_matches_fixed_vector() {
        let auth = dnspod_authorization(
            "test-secret-id",
            "test-secret-key",
            "dnspod.tencentcloudapi.com",
            "/",
            "DeleteRecord",
            "1767323045",
            br#"{"Domain":"example.com","RecordId":123}"#,
        );
        assert_eq!(
            auth,
            "TC3-HMAC-SHA256 Credential=test-secret-id/2026-01-02/dnspod/tc3_request, SignedHeaders=content-type;host;x-tc-action, Signature=f3ec4bb363f1a676828d4ccd1e24bbfb310a6b9a33e7a4cc9169956853207459"
        );
    }

    #[tokio::test]
    async fn dnspod_client_sends_headers_and_parses_actions() {
        let requests: CapturedRequests = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .fallback(capture_request)
            .with_state(requests.clone());
        let (base, handle) = spawn_http(router).await;
        let endpoint = format!("{base}/api");

        let client =
            DnspodClient::for_test("test-secret-id", "test-secret-key", &endpoint, "1767323045");
        assert_eq!(
            client
                .create_record("example.com", "_acme-challenge", "token-value", 600)
                .await
                .expect("CreateRecord should succeed"),
            "99"
        );
        client
            .delete_record("example.com", "99")
            .await
            .expect("DeleteRecord should succeed");
        assert_eq!(
            client
                .describe_domain_servers("example.com")
                .await
                .expect("DescribeDomainList should succeed"),
            vec!["ns1.dnspod.net".to_string(), "ns2.dnspod.net".to_string()]
        );
        handle.abort();

        let captured = requests.lock().unwrap().clone();
        assert_eq!(captured.len(), 3);
        let expected_host = base.trim_start_matches("http://").to_string();
        for request in &captured {
            assert_eq!(request.path, "/api/");
            assert_eq!(
                header_value(&request.headers, "content-type"),
                "application/json; charset=utf-8"
            );
            assert_eq!(header_value(&request.headers, "x-tc-version"), "2021-03-23");
            assert_eq!(
                header_value(&request.headers, "x-tc-timestamp"),
                "1767323045"
            );
            assert_eq!(header_value(&request.headers, "host"), expected_host);
            let action = header_value(&request.headers, "x-tc-action");
            let expected_auth = dnspod_authorization(
                "test-secret-id",
                "test-secret-key",
                &expected_host,
                "/api/",
                &action,
                "1767323045",
                request.body.as_bytes(),
            );
            assert_eq!(
                header_value(&request.headers, "authorization"),
                expected_auth
            );
        }

        assert_eq!(
            header_value(&captured[0].headers, "x-tc-action"),
            "CreateRecord"
        );
        let create_body: Value =
            serde_json::from_str(&captured[0].body).expect("create body is JSON");
        assert_eq!(create_body["Domain"], "example.com");
        assert_eq!(create_body["SubDomain"], "_acme-challenge");
        assert_eq!(create_body["RecordType"], "TXT");
        assert_eq!(create_body["RecordLine"], "默认");
        assert_eq!(create_body["Value"], "token-value");
        assert_eq!(create_body["TTL"], 600);

        assert_eq!(
            header_value(&captured[1].headers, "x-tc-action"),
            "DeleteRecord"
        );
        let delete_body: Value =
            serde_json::from_str(&captured[1].body).expect("delete body is JSON");
        assert_eq!(delete_body["Domain"], "example.com");
        assert_eq!(delete_body["RecordId"], 99);

        assert_eq!(
            header_value(&captured[2].headers, "x-tc-action"),
            "DescribeDomainList"
        );
        let list_body: Value = serde_json::from_str(&captured[2].body).expect("list body is JSON");
        assert_eq!(list_body["Type"], "ALL");
        assert_eq!(list_body["Keyword"], "example.com");
        assert_eq!(list_body["Limit"], 100);
        assert_eq!(list_body["Offset"], 0);
    }

    #[tokio::test]
    async fn dnspod_client_maps_error_envelope_without_secrets() {
        let router = Router::new().route(
            "/",
            post(|| async {
                Json(json!({
                    "Response": {
                        "Error": {
                            "Code": "AuthFailure.SecretIdNotFound",
                            "Message": "bad credentials"
                        },
                        "RequestId": "req-err"
                    }
                }))
            }),
        );
        let (base, handle) = spawn_http(router).await;
        let client =
            DnspodClient::for_test("test-secret-id", "test-secret-key", &base, "1767323045");
        let err = client
            .create_record("example.com", "_acme-challenge", "token-value", 600)
            .await
            .expect_err("Response.Error must fail");
        assert!(matches!(&err, SslError::Dns(_)));
        let message = err.to_string();
        assert!(message.contains("AuthFailure.SecretIdNotFound"));
        assert!(message.contains("req-err"));
        assert!(message.contains("CreateRecord"));
        assert!(message.contains("200"));
        assert!(!message.contains("test-secret-id"));
        assert!(!message.contains("test-secret-key"));
        assert!(!message.contains("token-value"));
        handle.abort();
    }

    #[tokio::test]
    async fn dnspod_client_rejects_http_errors_missing_response_and_oversized_body() {
        let error_router = Router::new().route(
            "/",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({
                        "Response": {
                            "Error": {"Code": "InternalError", "Message": "boom"},
                            "RequestId": "req-500"
                        }
                    })),
                )
            }),
        );
        let (error_base, error_handle) = spawn_http(error_router).await;
        let error_client = DnspodClient::for_test(
            "test-secret-id",
            "test-secret-key",
            &error_base,
            "1767323045",
        );
        let err = error_client
            .create_record("example.com", "_acme-challenge", "value", 600)
            .await
            .expect_err("HTTP 500 must fail");
        let message = err.to_string();
        assert!(message.contains("InternalError"));
        assert!(message.contains("req-500"));
        assert!(message.contains("500"));
        assert!(!message.contains("test-secret-key"));
        error_handle.abort();

        let missing_router =
            Router::new().route("/", post(|| async { Json(json!({"Unexpected": true})) }));
        let (missing_base, missing_handle) = spawn_http(missing_router).await;
        let missing_client = DnspodClient::for_test(
            "test-secret-id",
            "test-secret-key",
            &missing_base,
            "1767323045",
        );
        let err = missing_client
            .create_record("example.com", "_acme-challenge", "value", 600)
            .await
            .expect_err("missing Response must fail");
        assert!(err.to_string().contains("Response"));
        missing_handle.abort();

        let oversized_router = Router::new().route(
            "/",
            post(|| async { (StatusCode::OK, "x".repeat(1024 * 1024 + 1)) }),
        );
        let (oversized_base, oversized_handle) = spawn_http(oversized_router).await;
        let oversized_client = DnspodClient::for_test(
            "test-secret-id",
            "test-secret-key",
            &oversized_base,
            "1767323045",
        );
        let err = oversized_client
            .create_record("example.com", "_acme-challenge", "value", 600)
            .await
            .expect_err("oversized response must fail");
        let message = err.to_string();
        assert!(message.contains("1 MiB"));
        assert!(!message.contains("test-secret-key"));
        oversized_handle.abort();
    }

    #[tokio::test]
    async fn dnspod_provider_requires_credentials_and_custom_endpoint_ttl() {
        for (id, key) in [
            ("", "test-secret-key"),
            ("   ", "test-secret-key"),
            ("test-secret-id", ""),
            ("test-secret-id", "  "),
        ] {
            let target = make_target("dnspod", None, 0, id, key);
            match DnspodProvider::from_target(&target) {
                Err(SslError::Dns(message)) => assert_eq!(
                    message,
                    "dnspod DNS provider requires secret_id and secret_key"
                ),
                Ok(_) => panic!("empty credentials must be rejected"),
                Err(other) => panic!("unexpected error variant: {other}"),
            }
        }
        let non_dnspod = make_target("aliyun", None, 0, "test-secret-id", "test-secret-key");
        assert!(matches!(
            DnspodProvider::from_target(&non_dnspod),
            Err(SslError::Dns(_))
        ));

        let requests: CapturedRequests = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .fallback(capture_request)
            .with_state(requests.clone());
        let (base, handle) = spawn_http(router).await;
        let endpoint = format!("{base}/api");

        let provider = DnspodProvider::from_target(&make_target(
            "DNSPod",
            Some(&endpoint),
            0,
            "test-secret-id",
            "test-secret-key",
        ))
        .expect("provider should construct");
        assert_eq!(
            provider
                .add_txt("example.com", "_acme-challenge", "v1", 0)
                .await
                .expect("default TTL add should succeed"),
            "99"
        );
        assert_eq!(
            provider
                .add_txt("example.com", "_acme-challenge", "v2", 900)
                .await
                .expect("custom TTL add should succeed"),
            "99"
        );
        provider
            .delete_record("example.com", "99")
            .await
            .expect("delete should succeed");
        assert_eq!(
            provider
                .authoritative_servers("example.com")
                .await
                .expect("authoritative servers should succeed"),
            vec!["ns1.dnspod.net".to_string(), "ns2.dnspod.net".to_string()]
        );
        assert_eq!(
            provider
                .authoritative_servers("normalize.example")
                .await
                .expect("normalized domain match should succeed"),
            vec!["ns1.dnspod.net".to_string(), "ns2.dnspod.net".to_string()]
        );

        let configured = DnspodProvider::from_target(&make_target(
            "dnspod",
            Some(&endpoint),
            300,
            "test-secret-id",
            "test-secret-key",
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

        let captured = requests.lock().unwrap().clone();
        assert_eq!(captured.len(), 7);
        for request in &captured {
            assert_eq!(request.path, "/api/");
            let authorization = header_value(&request.headers, "authorization");
            assert!(authorization.starts_with("TC3-HMAC-SHA256 Credential=test-secret-id/"));
            assert!(!authorization.contains("test-secret-key"));
            assert!(!request.body.contains("test-secret-key"));
        }
        let ttl_of = |index: usize| -> i64 {
            let body: Value = serde_json::from_str(&captured[index].body).unwrap();
            body["TTL"].as_i64().expect("TTL is numeric")
        };
        assert_eq!(ttl_of(0), 600);
        assert_eq!(ttl_of(1), 900);
        assert_eq!(ttl_of(5), 300);
        assert_eq!(ttl_of(6), 1200);
    }

    #[tokio::test]
    async fn dnspod_provider_reports_invalid_delete_id_and_missing_servers() {
        let router = Router::new()
            .fallback(capture_request)
            .with_state(Arc::new(Mutex::new(Vec::<CapturedRequest>::new())));
        let (base, handle) = spawn_http(router).await;
        let provider = DnspodProvider::from_target(&make_target(
            "dnspod",
            Some(&base),
            0,
            "test-secret-id",
            "test-secret-key",
        ))
        .expect("provider should construct");

        for invalid in ["", "0", "-1", "abc", "1.5"] {
            let err = provider
                .delete_record("example.com", invalid)
                .await
                .expect_err("invalid RecordId must fail");
            assert!(err.to_string().contains("RecordId"));
        }
        let err = provider
            .authoritative_servers("missing.example")
            .await
            .expect_err("missing EffectiveDNS must fail");
        assert!(matches!(&err, SslError::Dns(_)));
        assert!(err.to_string().contains("EffectiveDNS"));
        handle.abort();
    }
}
