use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use tower::ServiceExt;

fn host_config(root: &Path, sites: PathBuf) -> tessera_host::HostConfig {
    tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        base_url: None,
        sites_root: sites,
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
        capabilities: Default::default(),
        acme_challenges: None,
        https_listen: None,
        tls_alpn_challenges: None,
    }
}

fn write_site(dir: &Path, toml: &str, entry: &[u8]) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("site.toml"), toml).unwrap();
    std::fs::write(dir.join("index.js"), entry).unwrap();
}

fn request(host: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .uri(uri)
        .header("host", host)
        .body(Body::empty())
        .unwrap()
}

async fn get(app: &Router, host: &str, uri: &str) -> (axum::http::StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(request(host, uri)).await.unwrap();
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 32 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, body)
}

async fn wait_for_body(app: &Router, host: &str, uri: &str, expected: &str) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = get(app, host, uri).await;
        let text = String::from_utf8_lossy(&body).into_owned();
        if status == axum::http::StatusCode::OK && text == expected {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            eprintln!("wait_for_body timed out after 3s; last={status} {text:?}");
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_status(
    app: &Router,
    host: &str,
    uri: &str,
    expected: axum::http::StatusCode,
) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let (status, _) = get(app, host, uri).await;
        if status == expected {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            eprintln!("wait_for_status timed out after 3s; last={status}");
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn reloads_js_site_keeps_old_on_syntax_error_and_recovers() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("app");
    write_site(
        &dir,
        "base_url=\"https://app.example.com\"\n[[domains]]\nhost=\"app.example.com\"\n",
        br#"app.get("/api/ver", function(){ return "v1"; });"#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    assert_eq!(
        get(&app, "app.example.com", "/api/ver").await,
        (axum::http::StatusCode::OK, b"\"v1\"".to_vec())
    );

    std::fs::write(
        dir.join("index.js"),
        br#"app.get("/api/ver", function(){ return "v2"; });"#,
    )
    .unwrap();
    assert!(
        wait_for_body(&app, "app.example.com", "/api/ver", "\"v2\"").await,
        "index.js change should reload to v2"
    );

    std::fs::write(dir.join("index.js"), b"app.get(").unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        get(&app, "app.example.com", "/api/ver").await,
        (axum::http::StatusCode::OK, b"\"v2\"".to_vec()),
        "syntax error reload must keep old runtime"
    );

    std::fs::write(
        dir.join("index.js"),
        br#"app.get("/api/ver", function(){ return "v3"; });"#,
    )
    .unwrap();
    assert!(
        wait_for_body(&app, "app.example.com", "/api/ver", "\"v3\"").await,
        "fixing index.js should recover"
    );
    host.shutdown();
}

async fn wait_for_contains(app: &Router, host: &str, uri: &str, needle: &str) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = get(app, host, uri).await;
        let text = String::from_utf8_lossy(&body).into_owned();
        if status == axum::http::StatusCode::OK && text.contains(needle) {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            eprintln!("wait_for_contains timed out; last={status}");
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn reloads_frontend_sources_and_keeps_old_on_syntax_error() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("spa");
    write_site(
        &dir,
        "base_url=\"https://spa.example.com\"\nruntime_timeout=\"5s\"\n[[domains]]\nhost=\"spa.example.com\"\n",
        br#"app.get("/", function (ctx) { return ctx.page({}); });"#,
    );
    std::fs::create_dir_all(dir.join("frontend")).unwrap();
    let source = |label: &str| {
        format!(
            "import {{ html }} from \"tessera\";\nexport default function App() {{ return html.h1(\"{label}\"); }}\n"
        )
    };
    std::fs::write(dir.join("frontend/index.js"), source("frontend v1")).unwrap();

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    assert!(
        wait_for_contains(&app, "spa.example.com", "/", "frontend v1").await,
        "initial frontend SSR should render"
    );

    std::fs::write(dir.join("frontend/index.js"), source("frontend v2")).unwrap();
    assert!(
        wait_for_contains(&app, "spa.example.com", "/", "frontend v2").await,
        "frontend source change should reload and recompile"
    );

    std::fs::write(
        dir.join("frontend/index.js"),
        "export default function App() {",
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (status, body) = get(&app, "spa.example.com", "/").await;
    let text = String::from_utf8_lossy(&body).into_owned();
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(
        text.contains("frontend v2"),
        "failed frontend reload must keep old runtime: {text}"
    );

    std::fs::write(dir.join("frontend/index.js"), source("frontend v3")).unwrap();
    assert!(
        wait_for_contains(&app, "spa.example.com", "/", "frontend v3").await,
        "fixing frontend source should recover"
    );
    host.shutdown();
}

#[tokio::test]
async fn reloads_lib_and_public_changes() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("mods");
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::create_dir_all(dir.join("public")).unwrap();
    std::fs::write(dir.join("lib/ver.js"), br#"module.exports = "lib1";"#).unwrap();
    std::fs::write(dir.join("public/app.js"), b"aaa").unwrap();
    std::fs::write(
        dir.join("site.toml"),
        "base_url=\"https://mods.example.com\"\n[[domains]]\nhost=\"mods.example.com\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("index.js"),
        br#"const v = require("./lib/ver.js");
app.get("/api/ver", function(){ return v; });
app.get("/api/assets", function(){ return app.assetVersion; });"#,
    )
    .unwrap();

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    assert!(wait_for_body(&app, "mods.example.com", "/api/ver", "\"lib1\"").await);
    let (status, before_assets) = get(&app, "mods.example.com", "/api/assets").await;
    assert_eq!(status, axum::http::StatusCode::OK);

    std::fs::write(dir.join("lib/ver.js"), br#"module.exports = "lib2";"#).unwrap();
    assert!(
        wait_for_body(&app, "mods.example.com", "/api/ver", "\"lib2\"").await,
        "lib/** change should reload runtime"
    );

    std::fs::write(dir.join("public/app.js"), b"bbb").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = get(&app, "mods.example.com", "/api/assets").await;
        if status == axum::http::StatusCode::OK && body != before_assets {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "public/** change should update asset version"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    host.shutdown();
}

#[tokio::test]
async fn site_toml_domain_change_adds_host_and_keeps_old_host() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("cfg");
    write_site(
        &dir,
        "base_url=\"https://old.example.com\"\n[[domains]]\nhost=\"old.example.com\"\n",
        br#"app.get("/", function(){ return "cfg"; });"#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites)).unwrap();
    let app = host.router();
    assert_eq!(
        get(&app, "old.example.com", "/").await,
        (axum::http::StatusCode::OK, b"\"cfg\"".to_vec())
    );

    std::fs::write(
        dir.join("site.toml"),
        "base_url=\"https://old.example.com\"\n[[domains]]\nhost=\"old.example.com\"\n[[domains]]\nhost=\"new.example.com\"\n",
    )
    .unwrap();
    assert!(
        wait_for_body(&app, "new.example.com", "/", "\"cfg\"").await,
        "new domain from site.toml should be routable"
    );
    assert_eq!(
        get(&app, "old.example.com", "/").await,
        (axum::http::StatusCode::OK, b"\"cfg\"".to_vec()),
        "old domain should still work after adding a domain"
    );
    host.shutdown();
}

#[tokio::test]
async fn deleting_site_dir_or_site_toml_stops_routes() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let dir = sites.join("del");
    write_site(
        &dir,
        "base_url=\"https://del.example.com\"\n[[domains]]\nhost=\"del.example.com\"\n",
        br#"app.get("/", function(){ return "alive"; });"#,
    );
    let toml_dir = sites.join("tomlonly");
    write_site(
        &toml_dir,
        "base_url=\"https://toml.example.com\"\n[[domains]]\nhost=\"toml.example.com\"\n",
        br#"app.get("/", function(){ return "toml"; });"#,
    );

    let host = tessera_host::build_host(host_config(root.path(), sites.clone())).unwrap();
    let app = host.router();
    assert_eq!(
        get(&app, "del.example.com", "/").await,
        (axum::http::StatusCode::OK, b"\"alive\"".to_vec())
    );
    assert_eq!(
        get(&app, "toml.example.com", "/").await,
        (axum::http::StatusCode::OK, b"\"toml\"".to_vec())
    );

    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        wait_for_status(
            &app,
            "del.example.com",
            "/",
            axum::http::StatusCode::NOT_FOUND
        )
        .await,
        "deleted site dir must return 404"
    );

    std::fs::remove_file(toml_dir.join("site.toml")).unwrap();
    assert!(
        wait_for_status(
            &app,
            "toml.example.com",
            "/",
            axum::http::StatusCode::NOT_FOUND
        )
        .await,
        "deleted site.toml must stop the site"
    );
    host.shutdown();
}

#[tokio::test]
async fn hidden_top_level_directories_are_ignored() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    std::fs::create_dir_all(&sites).unwrap();

    let host = tessera_host::build_host(host_config(root.path(), sites.clone())).unwrap();
    let app = host.router();

    let hidden = sites.join(".hidden");
    write_site(
        &hidden,
        "base_url=\"https://hidden.example.com\"\n[[domains]]\nhost=\"hidden.example.com\"\n",
        br#"app.get("/", function(){ return "hidden"; });"#,
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        get(&app, "hidden.example.com", "/").await.0,
        axum::http::StatusCode::NOT_FOUND,
        "hidden top-level directory must not be served"
    );
    // An unknown-host rescan must also skip the hidden directory.
    assert_eq!(
        get(&app, "unknown.example.com", "/").await.0,
        axum::http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "hidden.example.com", "/").await.0,
        axum::http::StatusCode::NOT_FOUND,
        "hidden top-level directory must not be rescanned"
    );
    host.shutdown();
}

#[tokio::test]
async fn unknown_host_rescan_discovers_new_site_directory() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    std::fs::create_dir_all(&sites).unwrap();

    let host = tessera_host::build_host(host_config(root.path(), sites.clone())).unwrap();
    let app = host.router();

    let late = sites.join("late");
    write_site(
        &late,
        "base_url=\"https://late.example.com\"\n[[domains]]\nhost=\"late.example.com\"\n",
        br#"app.get("/", function(){ return "late"; });"#,
    );
    assert!(
        wait_for_body(&app, "late.example.com", "/", "\"late\"").await,
        "unknown host rescan should discover new site directory"
    );

    // A later dir conflicting with an earlier dir must lose (first sorted wins).
    let zdup = sites.join("zdup");
    write_site(
        &zdup,
        "base_url=\"https://zdup.example.com\"\n[[domains]]\nhost=\"late.example.com\"\n",
        br#"app.get("/", function(){ return "dup"; });"#,
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        get(&app, "late.example.com", "/").await,
        (axum::http::StatusCode::OK, b"\"late\"".to_vec()),
        "duplicate host added later must not override earlier site"
    );
    assert_eq!(
        get(&app, "unknown.example.com", "/").await.0,
        axum::http::StatusCode::NOT_FOUND
    );
    host.shutdown();
}
