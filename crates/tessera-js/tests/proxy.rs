use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderMap, Method};
use tessera_js::{JsConfig, JsError, spawn_js_runtime};
use tessera_runtime::{RuntimeRequest, SiteRuntime};

fn spawn_site(
    source: &str,
    settings: serde_json::Map<String, serde_json::Value>,
) -> (tempfile::TempDir, Result<Arc<dyn SiteRuntime>, JsError>) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.js"), source).unwrap();
    let config = JsConfig {
        site_id: "testsite".to_string(),
        site_dir: dir.path().to_path_buf(),
        base_url: "https://test.example.com".to_string(),
        asset_version: "v1".to_string(),
        settings,
        runtime_timeout: Duration::from_secs(2),
        max_request_body: 1 << 20,
        max_response_body: 16 << 20,
        databases: BTreeMap::new(),
        sites: None,
    };
    (dir, spawn_js_runtime(config))
}

fn spawn_ok(source: &str) -> (tempfile::TempDir, Arc<dyn SiteRuntime>) {
    let (dir, result) = spawn_site(source, serde_json::Map::new());
    (dir, result.expect("js runtime should load"))
}

fn load_error(source: &str) -> String {
    let (_dir, result) = spawn_site(source, serde_json::Map::new());
    match result {
        Ok(_) => panic!("expected load error"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn registers_proxy_table_and_matches() {
    let (_dir, runtime) = spawn_ok(r#"app.proxy("/api", {upstreams:["http://127.0.0.1:9"]});"#);
    let table = runtime.proxy_table().expect("proxy table");
    assert_eq!(
        table
            .match_request(&Method::GET, "/api/x")
            .expect("matches /api/x")
            .pattern(),
        "/api"
    );
    assert!(table.match_request(&Method::GET, "/api2").is_none());
}

#[test]
fn accepts_frozen_settings_proxy_config() {
    let settings = serde_json::json!({
        "proxy": {"upstreams": ["http://127.0.0.1:9"]}
    });
    let settings = settings.as_object().unwrap().clone();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"app.proxy("/api", app.settings.proxy);"#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(JsConfig {
        site_id: "testsite".to_string(),
        site_dir: dir.path().to_path_buf(),
        base_url: "https://test.example.com".to_string(),
        asset_version: "v1".to_string(),
        settings,
        runtime_timeout: Duration::from_secs(2),
        max_request_body: 1 << 20,
        max_response_body: 16 << 20,
        databases: BTreeMap::new(),
        sites: None,
    })
    .expect("frozen settings proxy");
    let table = runtime.proxy_table().expect("proxy table");
    assert_eq!(
        table
            .match_request(&Method::GET, "/api/x")
            .expect("matches")
            .pattern(),
        "/api"
    );
}

#[test]
fn accepts_basic_auth_from_frozen_settings() {
    let settings = serde_json::json!({
        "proxy": {
            "upstreams": ["http://127.0.0.1:9"],
            "basicAuth": {
                "realm": "Admin Area",
                "users": {"alice": "secret"}
            }
        }
    });
    let (_dir, result) = spawn_site(
        r#"app.proxy("/admin", app.settings.proxy);"#,
        settings.as_object().unwrap().clone(),
    );
    let runtime = result.expect("settings with basicAuth should load");
    let table = runtime.proxy_table().expect("proxy table");
    assert_eq!(
        table
            .match_request(&Method::GET, "/admin/x")
            .expect("matches")
            .pattern(),
        "/admin"
    );
}

#[test]
fn rejects_invalid_proxy_registrations_at_load() {
    let cases: [(&str, &str, &[&str]); 10] = [
        (
            "bad pattern",
            r#"app.proxy("api", {upstreams:["http://127.0.0.1:9"]});"#,
            &["pattern"],
        ),
        (
            "unknown field",
            r#"app.proxy("/api", {upstreams:["http://127.0.0.1:9"], nope: 1});"#,
            &["未知字段"],
        ),
        (
            "missing upstreams",
            r#"app.proxy("/api", {});"#,
            &["upstreams"],
        ),
        (
            "function value",
            r#"app.proxy("/api", {upstreams: [function(){}]});"#,
            &["不支持"],
        ),
        (
            "cyclic config",
            r#"var c = {upstreams:["http://127.0.0.1:9"]}; c.self = c; app.proxy("/api", c);"#,
            &["循环"],
        ),
        (
            "duplicate pattern",
            r#"var c = {upstreams:["http://127.0.0.1:9"]}; app.proxy("/api", c); app.proxy("/api", c);"#,
            &["重复"],
        ),
        (
            "bigint value",
            r#"app.proxy("/api", {upstreams:[1n]});"#,
            &["不支持"],
        ),
        (
            "undefined value",
            r#"app.proxy("/api", {upstreams: undefined});"#,
            &["不支持"],
        ),
        (
            "symbol value",
            r#"app.proxy("/api", {upstreams: [Symbol("x")]});"#,
            &["不支持"],
        ),
        (
            "invalid CA PEM",
            r#"app.proxy("/api", {upstreams:["https://example.test"], tls:{caPem:"SECRET_CA_PEM"}});"#,
            &["caPem"],
        ),
    ];
    for (name, script, wants) in cases {
        let err = load_error(script);
        for want in wants {
            assert!(err.contains(want), "{name}: {err:?} missing {want:?}");
        }
        assert!(!err.contains("SECRET_CA_PEM"), "{name}: leaked secret: {err}");
    }
}

#[tokio::test]
async fn runtime_registration_throws_load_phase_error() {
    let script = r#"
app.get("/reg", function () {
  try {
    app.proxy("/late", { upstreams: ["http://127.0.0.1:9"] });
    return { err: "" };
  } catch (e) {
    return { err: String(e) };
  }
});
"#;
    let (_dir, runtime) = spawn_ok(script);
    let response = runtime
        .handle(RuntimeRequest {
            method: Method::GET,
            uri: "/reg".parse().unwrap(),
            host: "test.local".to_string(),
            headers: HeaderMap::new(),
            body: bytes::Bytes::new(),
        })
        .await
        .expect("runtime response");
    let body = String::from_utf8_lossy(&response.body);
    assert!(body.contains("加载阶段"), "body = {body}");
}

#[tokio::test]
async fn js_handle_background_methods_are_safe_without_proxy() {
    let (_dir, runtime) = spawn_ok(r#"app.get("/", function () { return "ok"; });"#);
    if let Some(table) = runtime.proxy_table() {
        assert!(table.match_request(&Method::GET, "/").is_none());
        runtime.start_background(&tokio::runtime::Handle::current());
        runtime.stop_background();
    } else {
        runtime.start_background(&tokio::runtime::Handle::current());
        runtime.stop_background();
    }
}
