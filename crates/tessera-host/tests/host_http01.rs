use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

#[derive(Debug)]
struct TestLookup(HashMap<String, String>);

impl tessera_host::AcmeChallengeLookup for TestLookup {
    fn lookup(&self, token: &str) -> Option<String> {
        self.0.get(token).cloned()
    }
}

fn write_site(root: &Path) -> std::path::PathBuf {
    let sites = root.join("sites");
    let site = sites.join("a");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("site.toml"),
        "base_url = \"https://a.example.com\"\n[[domains]]\nhost = \"a.example.com\"\n",
    )
    .unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"site\"; });",
    )
    .unwrap();
    sites
}

fn host_config(
    root: &Path,
    sites: std::path::PathBuf,
    lookup: Option<HashMap<String, String>>,
) -> tessera_host::HostConfig {
    let acme_challenges = lookup.map(|entries| {
        Arc::new(TestLookup(entries)) as Arc<dyn tessera_host::AcmeChallengeLookup>
    });
    tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        base_url: None,
        sites_root: sites,
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
        capabilities: Default::default(),
        acme_challenges,
    }
}

fn lookup_with_token() -> Option<HashMap<String, String>> {
    Some(HashMap::from([(
        "tok_1".to_string(),
        "tok_1.thumbprint".to_string(),
    )]))
}

fn request(method: &str, host: &str, uri: &str, forwarded_http: bool) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri).header("host", host);
    if forwarded_http {
        builder = builder.header("x-forwarded-proto", "http");
    }
    builder.body(Body::empty()).unwrap()
}

async fn body_bytes(resp: axum::response::Response) -> bytes::Bytes {
    axum::body::to_bytes(resp.into_body(), 32 << 20)
        .await
        .unwrap()
}

#[tokio::test]
async fn serves_challenge_before_redirect_and_host_routing() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_site(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        lookup_with_token(),
    ))
    .unwrap();
    let app = host.router();
    let path = "/.well-known/acme-challenge/tok_1";

    let resp = app
        .clone()
        .oneshot(request("GET", "unknown.example.com", path, true))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");
    assert!(resp.headers().get("location").is_none());
    assert_eq!(&body_bytes(resp).await[..], b"tok_1.thumbprint");

    let resp = app
        .clone()
        .oneshot(request("GET", "a.example.com", path, true))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(&body_bytes(resp).await[..], b"tok_1.thumbprint");

    host.shutdown();
}

#[tokio::test]
async fn head_and_non_get_methods_on_challenge_path() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_site(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        lookup_with_token(),
    ))
    .unwrap();
    let app = host.router();
    let path = "/.well-known/acme-challenge/tok_1";

    let resp = app
        .clone()
        .oneshot(request("HEAD", "a.example.com", path, true))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");
    assert!(body_bytes(resp).await.is_empty());

    let resp = app
        .clone()
        .oneshot(request("POST", "a.example.com", path, true))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(resp.headers().get("allow").unwrap(), "GET, HEAD");
    assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");

    host.shutdown();
}

#[tokio::test]
async fn missing_or_invalid_token_returns_404_without_redirect() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_site(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        lookup_with_token(),
    ))
    .unwrap();
    let app = host.router();

    for (method, path) in [
        ("GET", "/.well-known/acme-challenge/missing"),
        ("GET", "/.well-known/acme-challenge/"),
        ("GET", "/.well-known/acme-challenge/bad.token"),
        ("GET", "/.well-known/acme-challenge/tok_1/extra"),
        ("HEAD", "/.well-known/acme-challenge/missing"),
    ] {
        let resp = app
            .clone()
            .oneshot(request(method, "a.example.com", path, true))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "{method} {path}"
        );
        assert_eq!(
            resp.headers().get("cache-control").unwrap(),
            "no-store",
            "{method} {path}"
        );
        assert!(
            resp.headers().get("location").is_none(),
            "{method} {path} must not redirect"
        );
        let body = body_bytes(resp).await;
        if method == "HEAD" {
            assert!(body.is_empty(), "{method} {path} must have empty body");
        }
    }

    host.shutdown();
}

#[tokio::test]
async fn challenge_path_not_intercepted_when_lookup_disabled() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_site(root.path());
    let host = tessera_host::build_host(host_config(root.path(), sites, None)).unwrap();
    let app = host.router();

    let resp = app
        .clone()
        .oneshot(request(
            "GET",
            "a.example.com",
            "/.well-known/acme-challenge/tok_1",
            true,
        ))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        resp.headers().get("location").unwrap(),
        "https://a.example.com/.well-known/acme-challenge/tok_1"
    );

    host.shutdown();
}
