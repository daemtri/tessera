mod common;

use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use common::*;
use tessera_js::spawn_js_runtime;

#[derive(Clone)]
struct SharedWriter(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn http_jwt_and_crypto_failures_do_not_leak_secrets() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let closed_base = format!("http://{addr}");

    let buffer = Arc::new(Mutex::new(Vec::new()));
    let writer = SharedWriter(buffer.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber)
        .expect("test tracing subscriber must install");

    let source = r#"
      var http = require("http");
      var jwt = require("jwt");
      var crypto = require("crypto");
      var failUrl = __FAIL_URL__;
      var syncFailUrl = __SYNC_FAIL_URL__;

      app.get("/http-fail", async function () {
        await http.post(failUrl, {
          headers: {
            "Authorization": "Bearer SECRET_AUTH_MARKER",
            "X-Secret": "SECRET_HEADER_MARKER"
          },
          body: "SECRET_BODY_MARKER"
        });
      });

      app.get("/http-sync-fail", function () {
        http.get(syncFailUrl);
      });

      app.get("/http-tls-fail", function () {
        http.get("https://127.0.0.1:1/", {
          tls: {
            caPem: "-----BEGIN CERTIFICATE-----\nSECRET_HTTP_PEM_MARKER\n-----END CERTIFICATE-----"
          }
        });
      });

      app.get("/jwt-fail", function () {
        jwt.verify("SECRET_JWT_TOKEN_MARKER.e30.SECRET_SIG_MARKER", "SECRET_JWT_KEY_MARKER");
      });

      app.get("/jwt-key-fail", function () {
        jwt.sign(
          { a: 1 },
          "-----BEGIN PRIVATE KEY-----\nSECRET_JWT_PEM_MARKER\n-----END PRIVATE KEY-----",
          { algorithm: "RS256" }
        );
      });

      app.get("/crypto-fail", function () {
        crypto.rsa.sign({
          privateKeyPem: "-----BEGIN PRIVATE KEY-----\nSECRET_CRYPTO_PEM_MARKER\n-----END PRIVATE KEY-----",
          data: "SECRET_CRYPTO_DATA_MARKER"
        });
      });

      app.get("/crypto-aes-fail", function () {
        crypto.aes.gcm.decrypt({
          key: "SECRET_AES_KEY_MARKER",
          nonce: "AAAAAAAAAAAAAAAA",
          ciphertext: "SECRET_AES_CIPHERTEXT_MARKER",
          tag: "AAAAAAAAAAAAAAAAAAAAAA=="
        });
      });
    "#
    .replace(
        "__FAIL_URL__",
        &serde_json::to_string(&format!(
            "{closed_base}/fail?token=SECRET_URL_TOKEN_MARKER"
        ))
        .unwrap(),
    )
    .replace(
        "__SYNC_FAIL_URL__",
        &serde_json::to_string(&format!(
            "http://user:SECRET_USERINFO_MARKER@{addr}/x?token=SECRET_SYNC_QUERY_MARKER"
        ))
        .unwrap(),
    );

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.js"), source).unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 3000)).unwrap();

    for route in [
        "/http-fail",
        "/http-sync-fail",
        "/http-tls-fail",
        "/jwt-fail",
        "/jwt-key-fail",
        "/crypto-fail",
        "/crypto-aes-fail",
    ] {
        let response = runtime.handle(get(runtime.as_ref(), route)).await.unwrap();
        assert_eq!(
            response.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "route {route} should fail with 500"
        );
    }
    runtime.shutdown();

    let logs = String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned();
    assert!(
        logs.contains("js handler failed"),
        "expected safe handler failure summary in logs: {logs}"
    );
    assert!(
        logs.contains("network error"),
        "expected safe HTTP error summary in logs: {logs}"
    );
    assert!(
        logs.contains("JWT token is malformed"),
        "expected safe JWT error summary in logs: {logs}"
    );
    assert!(
        logs.contains("invalid PEM encoding") || logs.contains("invalid"),
        "expected safe crypto error summary in logs: {logs}"
    );

    let secret_markers = [
        "SECRET_URL_TOKEN_MARKER",
        "SECRET_AUTH_MARKER",
        "SECRET_HEADER_MARKER",
        "SECRET_BODY_MARKER",
        "SECRET_USERINFO_MARKER",
        "SECRET_SYNC_QUERY_MARKER",
        "SECRET_HTTP_PEM_MARKER",
        "SECRET_JWT_TOKEN_MARKER",
        "SECRET_SIG_MARKER",
        "SECRET_JWT_KEY_MARKER",
        "SECRET_JWT_PEM_MARKER",
        "SECRET_CRYPTO_PEM_MARKER",
        "SECRET_CRYPTO_DATA_MARKER",
        "SECRET_AES_KEY_MARKER",
        "SECRET_AES_CIPHERTEXT_MARKER",
        "BEGIN PRIVATE KEY",
        "BEGIN CERTIFICATE",
    ];
    for marker in secret_markers {
        assert!(!logs.contains(marker), "logs leaked {marker}: {logs}");
    }
}
