use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use sha2::{Digest, Sha256};
use tower::ServiceExt;

fn host_config(
    root: &std::path::Path,
    sites: std::path::PathBuf,
    base_url: Option<&str>,
) -> tessera_host::HostConfig {
    tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        base_url: base_url.map(str::to_string),
        sites_root: sites,
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
    }
}

fn write_site(dir: &std::path::Path, toml: &str, entry_name: &str, entry: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("site.toml"), toml).unwrap();
    std::fs::write(dir.join(entry_name), entry).unwrap();
}

fn request(host: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("host", host)
        .body(Body::empty())
        .unwrap()
}

fn request_with(
    host: &str,
    method: &str,
    uri: &str,
    body: Body,
    headers: &[(&str, &str)],
) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(body).unwrap()
}

async fn body_bytes(resp: axum::response::Response) -> bytes::Bytes {
    axum::body::to_bytes(resp.into_body(), 32 << 20)
        .await
        .unwrap()
}

fn json_error(msg: &str, body: &[u8]) -> bool {
    let v: serde_json::Value = serde_json::from_slice(body).unwrap();
    v["ok"] == serde_json::Value::Bool(false) && v["error"] == serde_json::Value::String(msg.into())
}

#[tokio::test]
async fn routes_sites_default_healthz_redirect_and_errors() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let a = sites.join("sitea");
    let b = sites.join("siteb");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(
        a.join("site.toml"),
        "id=\"sitea\"\nbase_url=\"https://a.example.com\"\ndefault=true\n[[domains]]\nhost=\"a.example.com\"\n",
    )
    .unwrap();
    std::fs::write(
        a.join("index.js"),
        "app.get(\"/api/who\", function(){ return { site: \"a\" }; }); app.notFound(function(ctx){ return ctx.text(404, \"nf\"); });",
    )
    .unwrap();
    std::fs::write(
        b.join("site.toml"),
        "id=\"siteb\"\nbase_url=\"https://b.example.com\"\n[[domains]]\nhost=\"b.example.com\"\n",
    )
    .unwrap();
    std::fs::write(
        b.join("index.js"),
        "app.get(\"/\", function(){ return \"b\"; });",
    )
    .unwrap();
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        Some("https://a.example.com"),
    ))
    .unwrap();
    let app = host.router();
    let resp = app
        .clone()
        .oneshot(request("a.example.com", "/api/who"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let bytes = body_bytes(resp).await;
    assert_eq!(&bytes[..], br#"{"site":"a"}"#);
    let resp = app
        .clone()
        .oneshot(request("a.example.com", "/api/healthz"))
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    assert_eq!(v["service"], "tessera");
    assert_eq!(v["version"], "2.0.0");
    let resp = app
        .clone()
        .oneshot(request("unknown.example.com", "/api/who"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200); // default sitea
    let mut req = request("a.example.com", "/api/who");
    req.headers_mut()
        .insert("x-forwarded-proto", "http".parse().unwrap());
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 301);
    assert_eq!(
        resp.headers().get("location").unwrap(),
        "https://a.example.com/api/who"
    );
    let resp = app
        .clone()
        .oneshot(request("a.example.com", "/api/nope"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    assert_eq!(
        resp.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    host.shutdown();
}

#[tokio::test]
async fn wildcard_host_routes_through_router_with_https_redirect() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites.join("wild"),
        "id=\"wild\"\nbase_url=\"https://go.example.com\"\n[[domains]]\nhost=\"go.example.com\"\n[[domains]]\nhost=\"*.go.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(ctx){ return \"wild:\" + ctx.host; });",
    );
    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();

    let resp = app
        .clone()
        .oneshot(request("abc.go.example.com", "/"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        &body_bytes(resp).await[..],
        br#""wild:abc.go.example.com""#
    );

    let resp = app
        .clone()
        .oneshot(request("a.b.go.example.com", "/"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);

    let resp = app
        .clone()
        .oneshot(request_with(
            "abc.go.example.com",
            "GET",
            "/",
            Body::empty(),
            &[("x-forwarded-proto", "http")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 301);
    assert_eq!(
        resp.headers().get("location").unwrap(),
        "https://go.example.com/"
    );
    host.shutdown();
}

#[tokio::test]
async fn healthz_methods_and_redirect_bypass() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    std::fs::create_dir_all(&sites).unwrap();
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        Some("https://base.example.com"),
    ))
    .unwrap();
    let app = host.router();

    let resp = app
        .clone()
        .oneshot(request("anything.example.com", "/api/healthz"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    assert_eq!(resp.headers().get("x-frame-options").unwrap(), "SAMEORIGIN");
    assert_eq!(
        resp.headers().get("referrer-policy").unwrap(),
        "strict-origin-when-cross-origin"
    );
    let raw = body_bytes(resp).await;
    let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["service"], "tessera");
    assert_eq!(v["version"], "2.0.0");
    let time = v["time"].as_str().unwrap();
    assert!(time.ends_with('Z'));
    assert_eq!(time.len(), 20, "RFC3339 UTC timestamp: {time}");
    // Raw key order matches the documented shape.
    let text = String::from_utf8(raw.to_vec()).unwrap();
    assert!(text.starts_with(r#"{"ok":true,"service":"tessera","version":"2.0.0","time":"#));

    let resp = app
        .clone()
        .oneshot(request_with(
            "anything.example.com",
            "HEAD",
            "/api/healthz",
            Body::empty(),
            &[("x-forwarded-proto", "http")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(body_bytes(resp).await.is_empty());

    let resp = app
        .clone()
        .oneshot(request_with(
            "anything.example.com",
            "POST",
            "/api/healthz",
            Body::empty(),
            &[],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 405);
    assert_eq!(resp.headers().get("allow").unwrap(), "GET, HEAD");
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );

    // Healthz is handled before the HTTPS redirect.
    let resp = app
        .clone()
        .oneshot(request_with(
            "anything.example.com",
            "GET",
            "/api/healthz",
            Body::empty(),
            &[("x-forwarded-proto", "http")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    host.shutdown();
}

#[tokio::test]
async fn redirect_rules_use_config_then_site_base_url_and_method_status() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites.join("secure"),
        "id=\"secure\"\nbase_url=\"https://secure.example.com\"\n[[domains]]\nhost=\"secure.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"secure\"; });",
    );
    write_site(
        &sites.join("plain"),
        "id=\"plain\"\nbase_url=\"http://plain.example.com\"\n[[domains]]\nhost=\"plain.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"plain\"; });",
    );

    // No global base_url: fall back to matched site's https base_url.
    let host = tessera_host::build_host(host_config(root.path(), sites.clone(), None)).unwrap();
    let app = host.router();
    let resp = app
        .clone()
        .oneshot(request_with(
            "secure.example.com",
            "POST",
            "/x?y=1",
            Body::empty(),
            &[("x-forwarded-proto", "http")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 308);
    assert_eq!(
        resp.headers().get("location").unwrap(),
        "https://secure.example.com/x?y=1"
    );
    // Non-https site base_url disables redirect.
    let resp = app
        .clone()
        .oneshot(request_with(
            "plain.example.com",
            "GET",
            "/",
            Body::empty(),
            &[("x-forwarded-proto", "http")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(body_bytes(resp).await, "\"plain\"");
    // No header: no redirect.
    let resp = app
        .clone()
        .oneshot(request("secure.example.com", "/"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    host.shutdown();

    // Global base_url wins over the matched site's base_url.
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        Some("https://global.example.com/"),
    ))
    .unwrap();
    let app = host.router();
    let resp = app
        .clone()
        .oneshot(request_with(
            "plain.example.com",
            "GET",
            "/a",
            Body::empty(),
            &[("x-forwarded-proto", "http")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 301);
    assert_eq!(
        resp.headers().get("location").unwrap(),
        "https://global.example.com/a"
    );
    host.shutdown();
}

#[tokio::test]
async fn duplicate_ids_hosts_and_extra_default_rejected_deterministically() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites.join("a"),
        "id=\"a\"\nbase_url=\"https://shared.example.com\"\n[[domains]]\nhost=\"shared.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"a\"; });",
    );
    // Same host as a: rejected because sorted earlier directory wins.
    write_site(
        &sites.join("b"),
        "id=\"b\"\nbase_url=\"https://shared.example.com\"\n[[domains]]\nhost=\"shared.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"b\"; });",
    );
    // Multiple domains where one conflicts: whole site is rejected.
    write_site(
        &sites.join("c"),
        "id=\"c\"\nbase_url=\"https://c.example.com\"\n[[domains]]\nhost=\"c.example.com\"\n[[domains]]\nhost=\"shared.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"c\"; });",
    );
    write_site(
        &sites.join("d"),
        "id=\"d\"\nbase_url=\"https://d.example.com\"\ndefault=true\n[[domains]]\nhost=\"d.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"d\"; });",
    );
    write_site(
        &sites.join("e"),
        "id=\"e\"\nbase_url=\"https://e.example.com\"\ndefault=true\n[[domains]]\nhost=\"e.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"e\"; });",
    );
    // Invalid config: skipped entirely.
    write_site(
        &sites.join("f"),
        "id=\"f\"\nbase_url=\"https://f.example.com\"\nunknown_field=1\n[[domains]]\nhost=\"f.example.com\"\n",
        "index.js",
        b"app.get(\"/\", function(){ return \"f\"; });",
    );

    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();
    let get = |hostname: &'static str| {
        let app = app.clone();
        async move { app.oneshot(request(hostname, "/")).await.unwrap() }
    };

    assert_eq!(body_bytes(get("shared.example.com").await).await, "\"a\"");
    // c was rejected for the conflicting host, so its other host is not routed.
    assert_eq!(body_bytes(get("c.example.com").await).await, "\"d\"");
    assert_eq!(body_bytes(get("d.example.com").await).await, "\"d\"");
    // e is rejected (second default), so its host falls back to default d.
    assert_eq!(body_bytes(get("e.example.com").await).await, "\"d\"");
    // f was invalid, so it also falls back to default d.
    assert_eq!(body_bytes(get("f.example.com").await).await, "\"d\"");
    host.shutdown();
}

#[tokio::test]
async fn runtime_failure_keeps_host_route_returning_503() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites.join("badjs"),
        "id=\"badjs\"\nbase_url=\"https://bad.example.com\"\n[[domains]]\nhost=\"bad.example.com\"\n",
        "index.js",
        b"app.get(",
    );
    write_site(
        &sites.join("badwasm"),
        "id=\"badwasm\"\nbase_url=\"https://wasm.example.com\"\n[[domains]]\nhost=\"wasm.example.com\"\n",
        "index.wasm",
        b"not a wasm component",
    );
    write_site(
        &sites.join("good"),
        "id=\"good\"\nbase_url=\"https://good.example.com\"\n[[domains]]\nhost=\"good.example.com\"\n",
        "index.js",
        b"app.get(\"/api/ok\", function(){ return { ok: true }; }); app.get(\"/\", function(){ return \"good\"; });",
    );

    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();

    let resp = app
        .clone()
        .oneshot(request("bad.example.com", "/api/anything"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    assert!(json_error("服务不可用", &body_bytes(resp).await));

    let resp = app
        .clone()
        .oneshot(request("wasm.example.com", "/page"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    let resp = app
        .clone()
        .oneshot(request("good.example.com", "/"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(body_bytes(resp).await, "\"good\"");

    host.shutdown();
    host.shutdown();
    let resp = app
        .clone()
        .oneshot(request("good.example.com", "/"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
}

#[tokio::test]
async fn wasm_site_routes_and_receives_settings_and_data_dir() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("wasmsite");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("site.toml"),
        "id=\"wasmsite\"\nbase_url=\"https://wasm.example.com\"\n[settings]\napiBase=\"https://api.example.com\"\n[wasm.fs]\nmounts=[{ guest=\"/data\", path=\"data:cache\", writable=true }]\n[[domains]]\nhost=\"wasm.example.com\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("index.wasm"),
        include_bytes!("../../tessera-wasm/tests/fixtures/wasi_http_guest.wasm"),
    )
    .unwrap();

    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();
    let resp = app
        .clone()
        .oneshot(request("wasm.example.com", "/hello"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(body_bytes(resp).await, "hello from wasm");

    let resp = app
        .clone()
        .oneshot(request("wasm.example.com", "/settings?key=apiBase"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(String::from_utf8_lossy(&body_bytes(resp).await).contains("https://api.example.com"));
    assert!(root.path().join("data/sites/wasmsite").is_dir());
    host.shutdown();
}

#[tokio::test]
async fn request_error_bodies_limits_and_security_headers() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites.join("app"),
        "id=\"app\"\nbase_url=\"https://app.example.com\"\nruntime_timeout=\"1s\"\n[[domains]]\nhost=\"app.example.com\"\n",
        "index.js",
        br#"
app.post("/api/echo", function(ctx){ return { len: ctx.bodyText.length }; });
app.post("/echo", function(ctx){ return { len: ctx.bodyText.length }; });
app.get("/api/boom", function(){ throw new Error("secret internal detail"); });
app.get("/boom", function(){ throw new Error("secret internal detail"); });
app.get("/api/slow", function(){ while (true) {} });
app.get("/slow", function(){ while (true) {} });
app.get("/api/fail", function(ctx){ return ctx.text(200, "ok", { "x-frame-options": "DENY" }); });
"#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();

    // Oversized request body is rejected before calling the runtime.
    let big = vec![b'a'; (1 << 20) + 1];
    for (uri, is_api) in [("/api/echo", true), ("/echo", false)] {
        let resp = app
            .clone()
            .oneshot(request_with(
                "app.example.com",
                "POST",
                uri,
                Body::from(big.clone()),
                &[],
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), 413);
        let ct = resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap();
        if is_api {
            assert_eq!(ct, "application/json; charset=utf-8");
            assert!(json_error("请求体过大", &body_bytes(resp).await));
        } else {
            assert_eq!(ct, "text/plain; charset=utf-8");
            assert_eq!(body_bytes(resp).await, "Payload Too Large");
        }
    }

    // Exactly 1 MiB is accepted.
    let max_body = vec![b'b'; 1 << 20];
    let resp = app
        .clone()
        .oneshot(request_with(
            "app.example.com",
            "POST",
            "/api/echo",
            Body::from(max_body),
            &[("content-type", "text/plain")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let v: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    assert_eq!(v["len"], 1 << 20);

    // Handler error maps to generic 500 without leaking details.
    let resp = app
        .clone()
        .oneshot(request("app.example.com", "/api/boom"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 500);
    let bytes = body_bytes(resp).await;
    assert!(json_error("接口处理失败", &bytes));
    assert!(!String::from_utf8_lossy(&bytes).contains("secret"));

    let resp = app
        .clone()
        .oneshot(request("app.example.com", "/boom"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 500);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    assert_eq!(
        resp.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    let bytes = body_bytes(resp).await;
    assert!(!String::from_utf8_lossy(&bytes).contains("secret"));

    // Timeout maps to 504 JSON/text.
    let resp = app
        .clone()
        .oneshot(request("app.example.com", "/api/slow"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 504);
    assert!(json_error("处理超时", &body_bytes(resp).await));
    let resp = app
        .clone()
        .oneshot(request("app.example.com", "/slow"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 504);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );

    // Runtime-provided security header is not overwritten.
    let resp = app
        .clone()
        .oneshot(request("app.example.com", "/api/fail"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-frame-options").unwrap(), "DENY");
    assert_eq!(
        resp.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(
        resp.headers().get("referrer-policy").unwrap(),
        "strict-origin-when-cross-origin"
    );

    // Unknown host, no default: API JSON 404 and plain text 404.
    let resp = app
        .clone()
        .oneshot(request("unknown.example.com", "/api/nope"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    assert_eq!(
        resp.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert!(json_error("接口不存在", &body_bytes(resp).await));
    let resp = app
        .clone()
        .oneshot(request("unknown.example.com", "/nope"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    host.shutdown();
}

#[tokio::test]
async fn gzip_compresses_text_responses_when_requested() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites.join("gz"),
        "id=\"gz\"\nbase_url=\"https://gz.example.com\"\n[[domains]]\nhost=\"gz.example.com\"\n",
        "index.js",
        br#"app.get("/text", function(ctx){ return ctx.text(200, "hello world ".repeat(20)); });"#,
    );
    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();

    let resp = app
        .clone()
        .oneshot(request_with(
            "gz.example.com",
            "GET",
            "/text",
            Body::empty(),
            &[("accept-encoding", "gzip")],
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-encoding").unwrap(), "gzip");
    assert_eq!(
        resp.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    let bytes = body_bytes(resp).await;
    assert!(bytes.len() >= 2);
    assert_eq!(&bytes[..2], &[0x1f, 0x8b]);

    let resp = app
        .clone()
        .oneshot(request("gz.example.com", "/text"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers().get("content-encoding").is_none());
    assert_eq!(body_bytes(resp).await, "hello world ".repeat(20).as_bytes());
    host.shutdown();
}

#[tokio::test]
async fn js_site_gets_asset_version_and_settings() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("assets");
    std::fs::create_dir_all(dir.join("public/static")).unwrap();
    std::fs::write(dir.join("public/app.js"), "abc").unwrap();
    std::fs::write(dir.join("public/static/a.css"), "xyz").unwrap();
    std::fs::write(
        dir.join("site.toml"),
        "id=\"assets\"\nbase_url=\"https://assets.example.com\"\n[settings]\nname=\"demo\"\ncount=2\n[[domains]]\nhost=\"assets.example.com\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("index.js"),
        br#"app.get("/info", function(){ return { v: app.assetVersion, name: app.settings.name, count: app.settings.count }; });"#,
    )
    .unwrap();
    // Second site without a public directory.
    write_site(
        &sites.join("nopublic"),
        "id=\"nopublic\"\nbase_url=\"https://nopublic.example.com\"\n[[domains]]\nhost=\"nopublic.example.com\"\n",
        "index.js",
        br#"app.get("/info", function(){ return { v: app.assetVersion }; });"#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();
    let resp = app
        .clone()
        .oneshot(request("assets.example.com", "/info"))
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let v: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    let expected = {
        let mut hasher = Sha256::new();
        hasher.update(b"abc");
        hasher.update(b"xyz");
        let digest = hasher.finalize();
        digest[..8]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    assert_eq!(v["v"], expected);
    assert_eq!(v["v"].as_str().unwrap().len(), 16);
    assert_eq!(v["name"], "demo");
    assert_eq!(v["count"], 2);

    let resp = app
        .clone()
        .oneshot(request("nopublic.example.com", "/info"))
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&body_bytes(resp).await).unwrap();
    assert_eq!(v["v"], "");
    host.shutdown();
}

#[test]
fn normalize_host_variants() {
    assert_eq!(
        tessera_host::normalize_host("Example.COM:8080"),
        "example.com"
    );
    assert_eq!(tessera_host::normalize_host("example.com."), "example.com");
    assert_eq!(
        tessera_host::normalize_host("  EXAMPLE.com.  "),
        "example.com"
    );
    assert_eq!(tessera_host::normalize_host("[::1]:8080"), "[::1]");
    assert_eq!(
        tessera_host::normalize_host("[2001:DB8::1]"),
        "[2001:db8::1]"
    );
    assert_eq!(tessera_host::normalize_host(""), "");
    assert_eq!(tessera_host::normalize_host("bad host"), "");
    assert_eq!(tessera_host::normalize_host("example.com:notaport"), "");
    assert_eq!(tessera_host::normalize_host("http://example.com"), "");
    assert_eq!(tessera_host::normalize_host("a..b"), "");
}

#[derive(Clone)]
struct SharedWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn malformed_site_toml_does_not_log_secret_values() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dsn_dir = sites.join("dsnleak");
    std::fs::create_dir_all(&dsn_dir).unwrap();
    std::fs::write(
        dsn_dir.join("index.js"),
        "app.get(\"/\", function(){ return 1; });",
    )
    .unwrap();
    std::fs::write(
        dsn_dir.join("site.toml"),
        "id = \"dsnleak\"\nbase_url = \"https://dsnleak.example.com\"\n[[domains]]\nhost = \"dsnleak.example.com\"\ndsn = \"postgres://user:S3CR3T-DSN@db.example.com/app\n",
    )
    .unwrap();
    let key_dir = sites.join("keyleak");
    std::fs::create_dir_all(&key_dir).unwrap();
    std::fs::write(
        key_dir.join("index.js"),
        "app.get(\"/\", function(){ return 1; });",
    )
    .unwrap();
    std::fs::write(
        key_dir.join("site.toml"),
        "id = \"keyleak\"\nbase_url = \"https://keyleak.example.com\"\n[[domains]]\nhost = \"keyleak.example.com\"\naccess_key_secret = \"S3CR3T-KEY\n",
    )
    .unwrap();
    let mismatch_dir = sites.join("typemismatch");
    std::fs::create_dir_all(&mismatch_dir).unwrap();
    std::fs::write(
        mismatch_dir.join("index.js"),
        "app.get(\"/\", function(){ return 1; });",
    )
    .unwrap();
    std::fs::write(
        mismatch_dir.join("site.toml"),
        "id = \"typemismatch\"\nbase_url = \"https://typemismatch.example.com\"\n[[domains]]\nhost = \"typemismatch.example.com\"\n[databases.main]\ndriver = \"postgres\"\ndsn = \"postgres://u:OTHER@db/app\"\nread_dsns = \"postgres://user:S3CR3T-TYPE@db/app\"\n",
    )
    .unwrap();
    let legacy_dir = sites.join("legacyfmt");
    std::fs::create_dir_all(&legacy_dir).unwrap();
    std::fs::write(
        legacy_dir.join("index.js"),
        "app.get(\"/\", function(){ return 1; });",
    )
    .unwrap();
    std::fs::write(
        legacy_dir.join("site.toml"),
        "[site]\nid = \"legacyfmt\"\nbase_url = \"https://legacyfmt.example.com\"\n[[site.domains]]\nhost = \"legacyfmt.example.com\"\n",
    )
    .unwrap();

    let buffer = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let writer_buffer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || SharedWriter(writer_buffer.clone()))
        .finish();
    let host = tracing::subscriber::with_default(subscriber, || {
        tessera_host::build_host(host_config(root.path(), sites, None))
    })
    .unwrap();
    host.shutdown();

    let logs = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("skipping site with invalid config"),
        "expected ERROR log for invalid site config, got: {logs}"
    );
    assert!(!logs.contains("S3CR3T"), "secret leaked into logs: {logs}");
    assert!(
        !logs.contains("postgres://user"),
        "DSN leaked into logs: {logs}"
    );
    assert!(
        logs.contains("TOML 解析失败"),
        "safe TOML error category expected in logs: {logs}"
    );
    assert!(
        logs.contains("[site]") && logs.contains("扁平格式"),
        "legacy format hint expected in logs: {logs}"
    );
}

#[tokio::test]
async fn build_host_reports_missing_sites_root_and_serve_bind_error() {
    let root = tempfile::tempdir().unwrap();
    let err =
        match tessera_host::build_host(host_config(root.path(), root.path().join("missing"), None))
        {
            Ok(_) => panic!("expected missing sites root to fail"),
            Err(err) => err,
        };
    assert!(matches!(err, tessera_host::HostError::Io(_)));

    let sites = root.path().join("sites");
    std::fs::create_dir_all(&sites).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut cfg = host_config(root.path(), sites, None);
    cfg.listen = addr;
    let host = tessera_host::build_host(cfg).unwrap();
    let err = host.serve(async {}).await.unwrap_err();
    assert!(matches!(err, tessera_host::HostError::Bind(_)));
    drop(listener);
}
