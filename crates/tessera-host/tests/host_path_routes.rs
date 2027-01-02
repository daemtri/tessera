use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use bytes::Bytes;
use tower::ServiceExt;

struct Fixture {
    root: tempfile::TempDir,
    sites: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let sites = root.path().join("sites");
        std::fs::create_dir_all(&sites).unwrap();
        Self { root, sites }
    }

    fn add_site(&self, id: &str, host: &str, path: &str, base_url: &str, js: &str) {
        let dir = self.sites.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let toml =
            format!("base_url = {base_url:?}\n[[domains]]\nhost = {host:?}\npath = {path:?}\n");
        std::fs::write(dir.join("site.toml"), toml).unwrap();
        std::fs::write(dir.join("index.js"), js).unwrap();
    }

    fn add_public(&self, id: &str, relative: &str, content: &str) {
        let path = self.sites.join(id).join("public").join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn config(&self) -> tessera_host::HostConfig {
        self.config_with_acme(None)
    }

    fn config_with_acme(
        &self,
        tokens: Option<HashMap<String, String>>,
    ) -> tessera_host::HostConfig {
        let acme_challenges = tokens.map(|entries| {
            Arc::new(TestLookup(entries)) as Arc<dyn tessera_host::AcmeChallengeLookup>
        });
        tessera_host::HostConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            base_url: None,
            sites_root: self.sites.clone(),
            data_dir: self.root.path().join("data"),
            trust_proxy: false,
            version: "2.0.0".into(),
            watch_debounce: Duration::from_millis(50),
            capabilities: Default::default(),
            acme_challenges,
            https_listen: None,
            tls_alpn_challenges: None,
        }
    }
}

#[derive(Debug)]
struct TestLookup(HashMap<String, String>);

impl tessera_host::AcmeChallengeLookup for TestLookup {
    fn lookup(&self, token: &str) -> Option<String> {
        self.0.get(token).cloned()
    }
}

fn get(host: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("host", host)
        .body(Body::empty())
        .unwrap()
}

fn get_forwarded_http(host: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("host", host)
        .header("x-forwarded-proto", "http")
        .body(Body::empty())
        .unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Bytes) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = axum::body::to_bytes(resp.into_body(), 16 << 20)
        .await
        .unwrap();
    (status, headers, body)
}

async fn get_text(app: &Router, host: &str, uri: &str) -> (StatusCode, String) {
    let (status, _headers, body) = send(app, get(host, uri)).await;
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn routes_by_path_and_isolates_static_files() {
    let fixture = Fixture::new();
    fixture.add_site(
        "main",
        "example.com",
        "/",
        "https://example.com",
        r#"
app.static("/static", "public");
app.get("/", function (ctx) { return ctx.text(200, "main:" + ctx.path); });
app.get("/inkos2", function (ctx) { return ctx.text(200, "main:" + ctx.path); });
app.get("/inkos/hijack", function () { return ctx.text(200, "hijacked"); });
app.proxy("/inkos", { upstreams: ["http://127.0.0.1:9"] });
app.notFound(function (ctx) { return ctx.text(404, "main-nf:" + ctx.path); });
"#,
    );
    fixture.add_public("main", "style.css", "main");

    fixture.add_site(
        "inkos",
        "example.com",
        "/inkos",
        "https://example.com/inkos",
        r#"
app.static("/static", "public");
app.get("/", function (ctx) { return ctx.text(200, "inkos:" + ctx.path); });
app.get("/hello", function (ctx) {
  return { site: "inkos", path: ctx.path, x: ctx.query.x, base: app.baseURL, host: ctx.host };
});
app.notFound(function (ctx) { return ctx.text(404, "inkos-nf:" + ctx.path); });
"#,
    );
    fixture.add_public("inkos", "style.css", "inkos");

    fixture.add_site(
        "shortly",
        "example.com",
        "/go",
        "https://example.com/go",
        r#"
app.get("/", function (ctx) { return ctx.text(200, "shortly:" + ctx.path); });
"#,
    );

    let host = tessera_host::build_host(fixture.config()).unwrap();
    let app = host.router();

    // Static files are isolated by the external mount prefix.
    let (status, body) = get_text(&app, "example.com", "/static/style.css").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "main");
    let (status, body) = get_text(&app, "example.com", "/inkos/static/style.css").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "inkos");

    // Mounted site runtime receives the stripped path, preserved query, base URL and Host.
    let (status, body) = get_text(&app, "example.com", "/inkos/hello?x=1").await;
    assert_eq!(status, StatusCode::OK);
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["site"], "inkos");
    assert_eq!(value["path"], "/hello");
    assert_eq!(value["x"], "1");
    assert_eq!(value["base"], "https://example.com/inkos");
    assert_eq!(value["host"], "example.com");

    // Bare mount paths redirect once to the trailing-slash form, keeping the query.
    let (status, headers, body) = send(&app, get("example.com", "/inkos")).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get("location").unwrap(), "/inkos/");
    assert!(body.is_empty());

    let (status, headers, body) = send(&app, get("example.com", "/inkos?x=1")).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get("location").unwrap(), "/inkos/?x=1");
    assert!(body.is_empty());

    let (status, headers, _body) = send(&app, get("example.com", "/go")).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get("location").unwrap(), "/go/");

    let (status, headers, _body) = send(&app, get("example.com", "/go?q=2")).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get("location").unwrap(), "/go/?q=2");

    // Trailing-slash request reaches the mounted site root.
    let (status, body) = get_text(&app, "example.com", "/inkos/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "inkos:/");

    let (status, body) = get_text(&app, "example.com", "/go/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "shortly:/");

    // Segment boundary: /inkos2 belongs to the root site, not the /inkos mount.
    let (status, body) = get_text(&app, "example.com", "/inkos2").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "main:/inkos2");

    // Root routes, proxy and notFound must not intercept mounted paths.
    let (status, body) = get_text(&app, "example.com", "/inkos/hijack").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "inkos-nf:/hijack");

    let (status, body) = get_text(&app, "example.com", "/inkos/missing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "inkos-nf:/missing");

    let (status, body) = get_text(&app, "example.com", "/other").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "main-nf:/other");

    host.shutdown();

    // Without any root site, / is 404 while the mounted site still serves its prefix.
    let fixture = Fixture::new();
    fixture.add_site(
        "inkos",
        "example.com",
        "/inkos",
        "https://example.com/inkos",
        r#"
app.get("/", function (ctx) { return ctx.text(200, "inkos:" + ctx.path); });
app.get("/hello", function (ctx) { return ctx.text(200, "inkos:" + ctx.path); });
"#,
    );
    let host = tessera_host::build_host(fixture.config()).unwrap();
    let app = host.router();

    let (status, body) = get_text(&app, "example.com", "/").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, "Not Found");

    let (status, headers, _body) = send(&app, get("example.com", "/inkos")).await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get("location").unwrap(), "/inkos/");

    let (status, body) = get_text(&app, "example.com", "/inkos/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "inkos:/");

    let (status, body) = get_text(&app, "example.com", "/inkos/hello").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "inkos:/hello");

    host.shutdown();
}

#[tokio::test]
async fn https_redirect_preserves_mounted_path() {
    // Mounted sites with no root site: the redirect origin comes from the matched
    // site's https base_url with its mount path removed.
    let fixture = Fixture::new();
    fixture.add_site(
        "inkos",
        "example.com",
        "/inkos",
        "https://example.com/inkos",
        r#"
app.get("/a", function (ctx) { return ctx.text(200, "inkos:" + ctx.path); });
"#,
    );
    fixture.add_site(
        "shortly",
        "example.com",
        "/go",
        "https://example.com/go",
        r#"
app.get("/a", function (ctx) { return ctx.text(200, "shortly:" + ctx.path); });
app.get("/", function (ctx) { return ctx.text(200, "shortly:" + ctx.path); });
"#,
    );
    let host = tessera_host::build_host(fixture.config()).unwrap();
    let app = host.router();

    let (status, headers, body) =
        send(&app, get_forwarded_http("example.com", "/inkos/a?x=1")).await;
    assert_eq!(status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        headers.get("location").unwrap(),
        "https://example.com/inkos/a?x=1"
    );
    assert!(body.is_empty());

    let (status, headers, _body) = send(&app, get_forwarded_http("example.com", "/go/a?y=2")).await;
    assert_eq!(status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        headers.get("location").unwrap(),
        "https://example.com/go/a?y=2"
    );

    // Without the forwarded proto the mounted route is served normally.
    let (status, body) = get_text(&app, "example.com", "/inkos/a?x=1").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, "inkos:/a");
    host.shutdown();

    // Root site still redirects using the original external path and query.
    let fixture = Fixture::new();
    fixture.add_site(
        "main",
        "example.com",
        "/",
        "https://example.com",
        r#"
app.get("/x", function (ctx) { return ctx.text(200, "main:" + ctx.path); });
"#,
    );
    fixture.add_site(
        "inkos",
        "example.com",
        "/inkos",
        "https://example.com/inkos",
        r#"
app.get("/a", function (ctx) { return ctx.text(200, "inkos:" + ctx.path); });
"#,
    );
    let host = tessera_host::build_host(fixture.config()).unwrap();
    let app = host.router();

    let (status, headers, _body) = send(&app, get_forwarded_http("example.com", "/x?y=1")).await;
    assert_eq!(status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        headers.get("location").unwrap(),
        "https://example.com/x?y=1"
    );

    let (status, headers, _body) =
        send(&app, get_forwarded_http("example.com", "/inkos/a?x=1")).await;
    assert_eq!(status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        headers.get("location").unwrap(),
        "https://example.com/inkos/a?x=1"
    );
    host.shutdown();
}

#[tokio::test]
async fn healthz_and_acme_stay_host_level() {
    let fixture = Fixture::new();
    fixture.add_site(
        "main",
        "example.com",
        "/",
        "https://example.com",
        r#"
app.get("/api/healthz", function (ctx) { return ctx.text(200, "site-healthz"); });
app.get("/.well-known/acme-challenge/tok_1", function (ctx) { return ctx.text(200, "site-acme"); });
app.get("/", function (ctx) { return ctx.text(200, "main"); });
"#,
    );
    fixture.add_site(
        "api",
        "example.com",
        "/api",
        "https://example.com/api",
        r#"
app.get("/healthz", function (ctx) { return ctx.text(200, "api-healthz"); });
"#,
    );
    fixture.add_site(
        "acme",
        "example.com",
        "/.well-known/acme-challenge",
        "https://example.com/.well-known/acme-challenge",
        r#"
app.get("/tok_1", function (ctx) { return ctx.text(200, "site-acme-mounted"); });
"#,
    );

    let tokens = HashMap::from([("tok_1".to_string(), "tok_1.thumbprint".to_string())]);
    let host = tessera_host::build_host(fixture.config_with_acme(Some(tokens))).unwrap();
    let app = host.router();

    // Health check stays host-level even with root and /api site routes.
    let (status, headers, body) = send(&app, get("example.com", "/api/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    let health: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["ok"], true);
    assert_eq!(health["service"], "tessera");

    // Health check also bypasses the HTTPS redirect.
    let (status, _headers, body) =
        send(&app, get_forwarded_http("example.com", "/api/healthz")).await;
    assert_eq!(status, StatusCode::OK);
    let health: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(health["service"], "tessera");

    // HTTP-01 challenge stays host-level even with root/site routes and redirect.
    let (status, headers, body) = send(
        &app,
        get_forwarded_http("example.com", "/.well-known/acme-challenge/tok_1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers.get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(&body[..], b"tok_1.thumbprint");

    // Missing challenge token is still answered by the host, not a mounted site.
    let (status, headers, body) = send(
        &app,
        get("example.com", "/.well-known/acme-challenge/missing"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(&body[..], b"Not Found");

    host.shutdown();
}
