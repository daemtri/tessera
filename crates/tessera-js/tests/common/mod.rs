use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use std::time::Duration;
use tessera_js::{JsConfig, JsDatabaseConfig};
use tessera_runtime::RuntimeRequest;

pub fn cfg(dir: &std::path::Path, timeout_ms: u64) -> JsConfig {
    JsConfig {
        site_id: "demo".into(),
        site_dir: dir.to_path_buf(),
        base_url: "https://demo.example.com".into(),
        asset_version: "v1".into(),
        settings: serde_json::json!({"k":"v"}).as_object().unwrap().clone(),
        runtime_timeout: Duration::from_millis(timeout_ms),
        max_request_body: 1 << 20,
        max_response_body: 16 << 20,
        database: None,
    }
}

#[allow(dead_code)]
pub fn cfg_with_db(dir: &std::path::Path, timeout_ms: u64, driver: &str, dsn: &str) -> JsConfig {
    let mut config = cfg(dir, timeout_ms);
    config.database = Some(JsDatabaseConfig {
        driver: driver.into(),
        dsn: dsn.into(),
    });
    config
}

pub fn get(rt: &dyn tessera_runtime::SiteRuntime, uri: &str) -> RuntimeRequest {
    let _ = rt;
    RuntimeRequest {
        method: Method::GET,
        uri: uri.parse::<Uri>().unwrap(),
        host: "demo.example.com".into(),
        headers: HeaderMap::new(),
        body: Bytes::new(),
    }
}

#[allow(dead_code)]
pub fn rt(method: Method, uri: &str, body: &str) -> RuntimeRequest {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    RuntimeRequest {
        method,
        uri: uri.parse::<Uri>().unwrap(),
        host: "demo.example.com".into(),
        headers,
        body: Bytes::from(body.to_string()),
    }
}
