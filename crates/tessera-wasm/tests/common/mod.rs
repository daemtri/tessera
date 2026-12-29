#![allow(dead_code)]

use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use tessera_runtime::RuntimeRequest;

pub fn write_fixture(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("index.wasm"),
        include_bytes!("../fixtures/wasi_http_guest.wasm"),
    )
    .unwrap();
}

pub fn get(uri: &str) -> RuntimeRequest {
    req(Method::GET, uri, "")
}

pub fn post(uri: &str, body: &str) -> RuntimeRequest {
    req(Method::POST, uri, body)
}

pub fn req(method: Method, uri: &str, body: &str) -> RuntimeRequest {
    RuntimeRequest {
        method,
        uri: uri.parse::<Uri>().unwrap(),
        host: "wasm.example.com".into(),
        headers: HeaderMap::new(),
        body: Bytes::from(body.to_string()),
    }
}

pub fn cfg(dir: &std::path::Path, timeout_ms: u64) -> tessera_wasm::WasmConfig {
    tessera_wasm::WasmConfig {
        site_id: "wasm".into(),
        site_dir: dir.to_path_buf(),
        data_dir: dir.join("data"),
        wasm: Default::default(),
        settings: Default::default(),
        databases: Default::default(),
        shared_kv_host: None,
        runtime_timeout: std::time::Duration::from_millis(timeout_ms),
        max_request_body: 1 << 20,
        max_response_body: 16 << 20,
    }
}
