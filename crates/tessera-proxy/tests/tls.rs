mod support;

use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use serde_json::json;
use support::{
    body_bytes, build_table, call_proxy,
    tls::{spawn_ca_tls_upstream, spawn_self_signed_tls_upstream},
};
use tessera_proxy::ProxyTableBuilder;

#[tokio::test]
async fn self_signed_rejected_by_default() {
    let upstream = spawn_self_signed_tls_upstream("tls-ok").await;
    let table = build_table(
        "site",
        &[("/api", json!({"upstreams": [upstream.as_str()]}))],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(body_bytes(response).await.as_ref(), b"Bad Gateway");
}

#[tokio::test]
async fn insecure_skip_verify_allows_self_signed() {
    let upstream = spawn_self_signed_tls_upstream("tls-ok").await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [upstream.as_str()],
                "tls": {"insecureSkipVerify": true}
            }),
        )],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await.as_ref(), b"tls-ok");
}

#[tokio::test]
async fn custom_ca_and_server_name_validation() {
    let (upstream, fixtures) = spawn_ca_tls_upstream(false, "tls-ok").await;
    let table = build_table(
        "site",
        &[
            (
                "/api",
                json!({
                    "upstreams": [upstream.as_str()],
                    "tls": {"caPem": fixtures.ca_pem}
                }),
            ),
            (
                "/wrong",
                json!({
                    "upstreams": [upstream.as_str()],
                    "tls": {"caPem": fixtures.ca_pem, "serverName": "wrong.invalid"}
                }),
            ),
        ],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await.as_ref(), b"tls-ok");

    let response = call_proxy(
        &table,
        "GET",
        "/wrong/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(body_bytes(response).await.as_ref(), b"Bad Gateway");
}

#[tokio::test]
async fn mutual_tls_requires_valid_client_cert() {
    let (upstream, fixtures) = spawn_ca_tls_upstream(true, "mtls-ok").await;
    let table = build_table(
        "site",
        &[
            (
                "/api",
                json!({
                    "upstreams": [upstream.as_str()],
                    "tls": {
                        "caPem": fixtures.ca_pem,
                        "serverName": "localhost",
                        "clientCertPem": fixtures.client_cert_pem,
                        "clientKeyPem": fixtures.client_key_pem
                    }
                }),
            ),
            (
                "/no-client",
                json!({
                    "upstreams": [upstream.as_str()],
                    "tls": {"caPem": fixtures.ca_pem, "serverName": "localhost"}
                }),
            ),
        ],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await.as_ref(), b"mtls-ok");

    let response = call_proxy(
        &table,
        "GET",
        "/no-client/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(body_bytes(response).await.as_ref(), b"Bad Gateway");
}

#[tokio::test]
async fn tls_server_name_overrides_upstream_hostname() {
    let (upstream, fixtures) = spawn_ca_tls_upstream(false, "tls-ok").await;
    let table = build_table(
        "site",
        &[(
            "/api",
            json!({
                "upstreams": [upstream.as_str()],
                "tls": {"caPem": fixtures.ca_pem, "serverName": "localhost"}
            }),
        )],
    );
    let response = call_proxy(
        &table,
        "GET",
        "/api/x",
        HeaderMap::new(),
        Body::empty(),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_bytes(response).await.as_ref(), b"tls-ok");
}

#[test]
fn tls_invalid_config_fails_load_without_secret_in_error() {
    let mut builder = ProxyTableBuilder::new("site");
    let err = builder
        .register(
            "/api",
            json!({
                "upstreams": ["https://example.test"],
                "tls": {"caPem": "SECRET_CA_PEM"}
            }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("caPem"), "{err}");
    assert!(!err.contains("SECRET_CA_PEM"), "{err}");

    let err = builder
        .register(
            "/other",
            json!({
                "upstreams": ["https://example.test"],
                "tls": {
                    "clientCertPem": "SECRET_CLIENT_CERT",
                    "clientKeyPem": "SECRET_CLIENT_KEY"
                }
            }),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("客户端证书"), "{err}");
    assert!(!err.contains("SECRET_CLIENT_CERT"), "{err}");
    assert!(!err.contains("SECRET_CLIENT_KEY"), "{err}");
}
