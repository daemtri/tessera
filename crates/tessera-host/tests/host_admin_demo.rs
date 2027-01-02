use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tessera_config::SitesGrantConfig;
use tower::ServiceExt;

const ADMIN_HOST: &str = "admin.example.com";
const ADMIN_SITE_ID: &str = "tessera_admin";
const ADMIN_PASSWORD: &str = "change-me";
const SESSION_SECRET: &str = "test-session-secret-0123456789abcdef0123456789abcdef";

fn demo_source_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/admin-site")
}

fn copy_dir_filtered(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == "site.toml.example" {
            continue;
        }
        let path = entry.path();
        let target = dst.join(&name);
        if path.is_dir() {
            copy_dir_filtered(&path, &target);
        } else {
            std::fs::copy(&path, &target).unwrap();
        }
    }
}

fn toml_string(value: &str) -> String {
    toml::Value::String(value.to_string()).to_string()
}

fn demo_site_toml(host: &str, password: &str) -> String {
    format!(
        "base_url = \"https://{host}\"\nruntime_timeout = \"30s\"\n\n[settings]\nadmin_username = {user}\nadmin_password = {password}\nsession_secret = {secret}\n\n[[domains]]\nhost = \"{host}\"\n",
        user = toml_string("admin"),
        password = toml_string(password),
        secret = toml_string(SESSION_SECRET),
    )
}

/// Copy the repository example site from disk into a temporary `sites_root`,
/// skipping `site.toml.example` and writing a test-specific `site.toml`.
fn copy_demo_site(root: &Path, site_id: &str, host: &str, password: &str) -> PathBuf {
    let sites = root.join("sites");
    let dest = sites.join(site_id);
    copy_dir_filtered(&demo_source_dir(), &dest);
    std::fs::write(dest.join("site.toml"), demo_site_toml(host, password)).unwrap();
    dest
}

fn grant(allowed_sites: &[&str], allow_create: bool, allow_delete: bool) -> SitesGrantConfig {
    SitesGrantConfig {
        allowed_sites: allowed_sites.iter().map(|site| site.to_string()).collect(),
        allow_create,
        allow_delete,
    }
}

fn host_config(
    root: &Path,
    sites: PathBuf,
    grants: impl IntoIterator<Item = (&'static str, SitesGrantConfig)>,
) -> tessera_host::HostConfig {
    let mut capabilities = tessera_host::CapabilitiesConfig::default();
    for (grantee, grant) in grants {
        capabilities.sites.insert(grantee.to_string(), grant);
    }
    tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        base_url: None,
        sites_root: sites,
        data_dir: root.join("data"),
        trust_proxy: false,
        version: "2.0.0".into(),
        watch_debounce: Duration::from_millis(50),
        capabilities,
        acme_challenges: None,
        https_listen: None,
        tls_alpn_challenges: None,
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|err| {
            panic!(
                "response is not JSON ({err}): status={} body={:?}",
                self.status,
                self.text()
            )
        })
    }

    fn header(&self, name: &str) -> Option<String> {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_string)
    }
}

async fn request_bytes(
    app: &Router,
    method: &str,
    host: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Reply {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::from(body.to_vec())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 64 << 20)
        .await
        .unwrap()
        .to_vec();
    Reply {
        status,
        headers,
        body: bytes,
    }
}

async fn get(app: &Router, host: &str, uri: &str, headers: &[(&str, &str)]) -> Reply {
    request_bytes(app, "GET", host, uri, headers, &[]).await
}

async fn post_form(app: &Router, host: &str, uri: &str, body: &str) -> Reply {
    request_bytes(
        app,
        "POST",
        host,
        uri,
        &[("content-type", "application/x-www-form-urlencoded")],
        body.as_bytes(),
    )
    .await
}

async fn post_json(
    app: &Router,
    host: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> Reply {
    let mut all_headers = headers.to_vec();
    all_headers.push(("content-type", "application/json"));
    let bytes = serde_json::to_vec(body).unwrap();
    request_bytes(app, "POST", host, uri, &all_headers, &bytes).await
}

fn cookie_pair_from_set_cookie(set_cookie: &str) -> String {
    set_cookie
        .split(';')
        .next()
        .expect("set-cookie value")
        .trim()
        .to_string()
}

fn token_from_cookie(cookie_pair: &str) -> String {
    cookie_pair
        .split_once('=')
        .map(|(_, token)| token.to_string())
        .expect("cookie pair")
}

async fn login(app: &Router, host: &str, password: &str) -> String {
    let body = format!("username=admin&password={password}");
    let response = post_form(app, host, "/login", &body).await;
    assert_eq!(
        response.status,
        StatusCode::SEE_OTHER,
        "login failed: {}",
        response.text()
    );
    assert_eq!(response.header("location").as_deref(), Some("/"));
    let set_cookie = response.header("set-cookie").expect("set-cookie");
    assert!(
        set_cookie.contains("tessera_admin_session="),
        "set-cookie={set_cookie}"
    );
    cookie_pair_from_set_cookie(&set_cookie)
}

fn snapshot_tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                out.insert(relative, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut out, "{byte:02x}").unwrap();
    }
    out
}

fn sha256(data: &[u8]) -> Vec<u8> {
    let mut digest = Sha256::new();
    digest.update(data);
    digest.finalize().to_vec()
}

/// HMAC-SHA256 over the workspace's `sha2` 0.11 (the `hmac` 0.12 crate in this
/// package is built against `digest` 0.10 and cannot pair with `sha2` 0.11).
fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    const BLOCK: usize = 64;
    let mut normalized = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = sha256(key);
        normalized[..digest.len()].copy_from_slice(&digest);
    } else {
        normalized[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut outer = Sha256::new();
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for index in 0..BLOCK {
        ipad[index] ^= normalized[index];
        opad[index] ^= normalized[index];
    }
    inner.update(ipad);
    inner.update(data);
    let inner_digest = inner.finalize();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().to_vec()
}

fn js_session_key_bytes(secret: &str, username: &str, password: &str) -> Vec<u8> {
    let message = format!("tessera-admin-session-v1\0{username}\0{password}");
    hmac_sha256(secret.as_bytes(), message.as_bytes())
}

fn session_token_with_exp(secret: &str, username: &str, password: &str, exp: u64) -> String {
    let key = js_session_key_bytes(secret, username, password);
    let nonce = "0123456789abcdef0123456789abcdef";
    let message = format!("v1.{exp}.{nonce}");
    let tag = hex(&hmac_sha256(&key, message.as_bytes()));
    format!("v1.{exp}.{nonce}.{tag}")
}

fn expired_session_token(secret: &str, username: &str, password: &str) -> String {
    session_token_with_exp(secret, username, password, 1)
}

async fn wait_until<F, Fut>(deadline_secs: u64, mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(deadline_secs);
    loop {
        if check().await {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn demo_admin_site_files_are_normal_site_assets() {
    let source = demo_source_dir();
    for relative in [
        "site.toml.example",
        "index.js",
        "frontend/index.js",
        "frontend/index.css",
        "frontend/lib/api.js",
        "frontend/lib/icons.js",
        "frontend/lib/highlight.js",
        "frontend/lib/login.js",
        "frontend/lib/shell.js",
        "frontend/lib/sites.js",
        "frontend/lib/config.js",
        "frontend/lib/files.js",
    ] {
        let path = source.join(relative);
        assert!(path.is_file(), "missing example file: {}", path.display());
    }
    let server_source = std::fs::read_to_string(source.join("index.js")).unwrap();
    assert!(
        server_source.contains("import sites from \"sites\";")
            && server_source.contains("import crypto from \"crypto\";")
            && server_source.contains("ctx.page(")
            && !server_source.contains("ctx.render("),
        "admin example server entry must use ESM modules and the frontend ctx.page pipeline"
    );
    let frontend_source = std::fs::read_to_string(source.join("frontend/index.js")).unwrap();
    assert!(
        frontend_source.contains("from \"tessera\"")
            && frontend_source.contains("router(routes")
            && frontend_source.contains("./lib/files.js"),
        "admin example frontend must use the declarative tessera UI runtime"
    );
    assert!(!source.join("templates").exists());
    assert!(!source.join("public").exists());

    let example_toml = std::fs::read_to_string(source.join("site.toml.example")).unwrap();
    let config = tessera_config::parse_site_config(
        "admin-site",
        &example_toml,
        tessera_config::SiteEntryKind::Js,
    )
    .expect("example site.toml.example must parse");
    for key in ["admin_username", "admin_password", "session_secret"] {
        let value = config.settings.get(key).and_then(Value::as_str);
        assert!(
            value.is_some_and(|text| !text.is_empty()),
            "settings.{key} must be a non-empty string"
        );
    }

    let main_rs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tessera/src/main.rs");
    let main_source = std::fs::read_to_string(&main_rs).unwrap();
    assert!(
        !main_source.contains("install-admin") && !main_source.contains("install_admin"),
        "tessera main.rs must not provide an install-admin command or embedded admin runtime"
    );
}

#[tokio::test]
async fn demo_admin_site_without_grant_fails_to_load() {
    let root = tempfile::tempdir().unwrap();
    let site_dir = copy_demo_site(root.path(), ADMIN_SITE_ID, ADMIN_HOST, ADMIN_PASSWORD);
    let sites = root.path().join("sites");
    let before = snapshot_tree(&site_dir);

    let host = tessera_host::build_host(host_config(root.path(), sites, [])).unwrap();
    let app = host.router();

    let response = get(&app, ADMIN_HOST, "/login", &[]).await;
    assert_eq!(
        response.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "expected runtime load failure placeholder, body={}",
        response.text()
    );
    assert_eq!(snapshot_tree(&site_dir), before);

    // Static validation (`tessera check --site` equivalent) still passes: it
    // validates the ESM module graph and frontend sources without executing site code.
    let loaded = tessera_config::load_site_config(&site_dir).expect("static config check");
    assert_eq!(loaded.entry, tessera_config::SiteEntryKind::Js);
    tessera_template::TemplateSet::load(&site_dir).expect("static template check");
    tessera_js::check_js_syntax(&site_dir).expect("static JS syntax check");

    host.shutdown();
}

#[tokio::test]
async fn demo_admin_site_auth_session_and_csrf() {
    let root = tempfile::tempdir().unwrap();
    let site_dir = copy_demo_site(root.path(), ADMIN_SITE_ID, ADMIN_HOST, ADMIN_PASSWORD);
    let sites = root.path().join("sites");
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        [(ADMIN_SITE_ID, grant(&["*"], true, false))],
    ))
    .unwrap();
    let app = host.router();

    let unauthorized = get(&app, ADMIN_HOST, "/api/sites", &[]).await;
    assert_eq!(unauthorized.status, StatusCode::UNAUTHORIZED);
    let unauthorized_json = unauthorized.json();
    assert_eq!(unauthorized_json["ok"], json!(false));
    assert_eq!(unauthorized_json["error"]["code"], json!("unauthorized"));
    assert_eq!(
        unauthorized.header("cache-control").as_deref(),
        Some("no-store")
    );

    let root_redirect = get(&app, ADMIN_HOST, "/", &[]).await;
    assert_eq!(root_redirect.status, StatusCode::SEE_OTHER);
    assert_eq!(root_redirect.header("location").as_deref(), Some("/login"));

    let login_page = get(&app, ADMIN_HOST, "/login", &[]).await;
    assert_eq!(login_page.status, StatusCode::OK);
    let login_html = login_page.text();
    for needle in [
        "action=\"/login\"",
        "method=\"post\"",
        "name=\"username\"",
        "name=\"password\"",
    ] {
        assert!(
            login_html.contains(needle),
            "login page missing {needle}: {login_html}"
        );
    }

    let wrong = post_form(&app, ADMIN_HOST, "/login", "username=admin&password=wrong").await;
    assert_eq!(wrong.status, StatusCode::SEE_OTHER);
    assert_eq!(wrong.header("location").as_deref(), Some("/login?error=1"));
    assert!(
        wrong.header("set-cookie").is_none(),
        "wrong login must not set a cookie"
    );

    let wrong_content_type = request_bytes(
        &app,
        "POST",
        ADMIN_HOST,
        "/login",
        &[("content-type", "application/json")],
        b"username=admin&password=change-me",
    )
    .await;
    assert_eq!(
        wrong_content_type.status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        wrong_content_type.json()["error"]["code"],
        json!("invalid_argument")
    );

    let oversized_body = format!(
        "username=admin&password=change-me&padding={}",
        "x".repeat(9000)
    );
    let oversized = post_form(&app, ADMIN_HOST, "/login", &oversized_body).await;
    assert_eq!(oversized.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(oversized.json()["error"]["code"], json!("limit_exceeded"));
    assert!(oversized.header("set-cookie").is_none());

    let duplicate_username = post_form(
        &app,
        ADMIN_HOST,
        "/login",
        "username=admin&username=admin&password=change-me",
    )
    .await;
    assert_eq!(duplicate_username.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        duplicate_username.json()["error"]["code"],
        json!("invalid_argument")
    );

    let correct = post_form(
        &app,
        ADMIN_HOST,
        "/login",
        "username=admin&password=change-me",
    )
    .await;
    assert_eq!(correct.status, StatusCode::SEE_OTHER);
    assert_eq!(correct.header("location").as_deref(), Some("/"));
    let set_cookie = correct.header("set-cookie").expect("set-cookie");
    for needle in [
        "tessera_admin_session=",
        "HttpOnly",
        "SameSite=Strict",
        "Path=/",
        "Max-Age=43200",
    ] {
        assert!(
            set_cookie.contains(needle),
            "set-cookie missing {needle}: {set_cookie}"
        );
    }
    assert!(
        !set_cookie.contains("Secure"),
        "Secure must be omitted without X-Forwarded-Proto https: {set_cookie}"
    );
    let cookie = cookie_pair_from_set_cookie(&set_cookie);

    let already_logged_in = get(&app, ADMIN_HOST, "/login", &[("cookie", &cookie)]).await;
    assert_eq!(already_logged_in.status, StatusCode::SEE_OTHER);
    assert_eq!(already_logged_in.header("location").as_deref(), Some("/"));

    let secure_login = request_bytes(
        &app,
        "POST",
        ADMIN_HOST,
        "/login",
        &[
            ("content-type", "application/x-www-form-urlencoded"),
            ("x-forwarded-proto", "https"),
        ],
        b"username=admin&password=change-me",
    )
    .await;
    assert_eq!(secure_login.status, StatusCode::SEE_OTHER);
    let secure_cookie = secure_login
        .header("set-cookie")
        .expect("secure set-cookie");
    assert!(
        secure_cookie.contains("Secure"),
        "Secure must be set with X-Forwarded-Proto https: {secure_cookie}"
    );

    let sites_response = get(&app, ADMIN_HOST, "/api/sites", &[("cookie", &cookie)]).await;
    assert_eq!(sites_response.status, StatusCode::OK);
    let sites_json = sites_response.json();
    assert_eq!(sites_json["ok"], json!(true));
    assert!(sites_json["data"]["sites"].is_array());
    assert_eq!(
        sites_response.header("cache-control").as_deref(),
        Some("no-store")
    );

    let create_body = json!({
        "id": "managed",
        "draft": {
            "base_url": "https://managed.example.com",
            "default": false,
            "runtime_timeout": "2s",
            "domains": [{ "host": "managed.example.com", "certificate": null }],
            "settings": {},
        },
    });
    let missing_csrf = post_json(
        &app,
        ADMIN_HOST,
        "/api/sites/create",
        &[("cookie", &cookie)],
        &create_body,
    )
    .await;
    assert_eq!(missing_csrf.status, StatusCode::FORBIDDEN);
    let missing_csrf_json = missing_csrf.json();
    assert_eq!(missing_csrf_json["ok"], json!(false));
    assert_eq!(missing_csrf_json["error"]["code"], json!("forbidden"));
    assert!(
        !site_dir.parent().unwrap().join("managed").exists(),
        "rejected create must not touch the target site"
    );

    let created = post_json(
        &app,
        ADMIN_HOST,
        "/api/sites/create",
        &[("cookie", &cookie), ("x-tessera-admin", "1")],
        &create_body,
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "body={}", created.text());
    let created_json = created.json();
    assert_eq!(created_json["ok"], json!(true));
    assert_eq!(created_json["data"]["id"], json!("managed"));
    assert_eq!(
        created_json["data"]["revision"].as_str().map(str::len),
        Some(64)
    );

    let logout_without_session = request_bytes(
        &app,
        "POST",
        ADMIN_HOST,
        "/logout",
        &[("x-tessera-admin", "1")],
        &[],
    )
    .await;
    assert_eq!(logout_without_session.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        logout_without_session.json()["error"]["code"],
        json!("unauthorized")
    );

    let logout_without_csrf = request_bytes(
        &app,
        "POST",
        ADMIN_HOST,
        "/logout",
        &[("cookie", &cookie)],
        &[],
    )
    .await;
    assert_eq!(logout_without_csrf.status, StatusCode::FORBIDDEN);
    assert_eq!(
        logout_without_csrf.json()["error"]["code"],
        json!("forbidden")
    );

    let logout = request_bytes(
        &app,
        "POST",
        ADMIN_HOST,
        "/logout",
        &[("cookie", &cookie), ("x-tessera-admin", "1")],
        &[],
    )
    .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
    let cleared_cookie = logout.header("set-cookie").expect("logout set-cookie");
    assert!(
        cleared_cookie.contains("Max-Age=0"),
        "logout set-cookie={cleared_cookie}"
    );
    // Simulate a browser applying the cleared cookie, then calling the API.
    let cleared_pair = cookie_pair_from_set_cookie(&cleared_cookie);
    let after_logout = get(&app, ADMIN_HOST, "/api/sites", &[("cookie", &cleared_pair)]).await;
    assert_eq!(after_logout.status, StatusCode::UNAUTHORIZED);
    assert_eq!(after_logout.json()["error"]["code"], json!("unauthorized"));

    host.shutdown();
}

#[tokio::test]
async fn demo_admin_site_rejects_tampered_expired_and_password_changed_sessions() {
    let root = tempfile::tempdir().unwrap();
    let site_dir = copy_demo_site(root.path(), ADMIN_SITE_ID, ADMIN_HOST, ADMIN_PASSWORD);
    let sites = root.path().join("sites");
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        [(ADMIN_SITE_ID, grant(&["*"], true, false))],
    ))
    .unwrap();
    let app = host.router();

    let cookie = login(&app, ADMIN_HOST, ADMIN_PASSWORD).await;
    let token = token_from_cookie(&cookie);
    let mut chars: Vec<char> = token.chars().collect();
    let last = chars.last_mut().unwrap();
    *last = if *last == '0' { '1' } else { '0' };
    let tampered_pair = format!(
        "tessera_admin_session={}",
        chars.into_iter().collect::<String>()
    );
    let tampered = get(
        &app,
        ADMIN_HOST,
        "/api/sites",
        &[("cookie", &tampered_pair)],
    )
    .await;
    assert_eq!(tampered.status, StatusCode::UNAUTHORIZED);
    assert_eq!(tampered.json()["error"]["code"], json!("unauthorized"));

    let active_exp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let active_token = session_token_with_exp(SESSION_SECRET, "admin", ADMIN_PASSWORD, active_exp);
    let active_pair = format!("tessera_admin_session={active_token}");
    let active = get(&app, ADMIN_HOST, "/api/sites", &[("cookie", &active_pair)]).await;
    assert_eq!(
        active.status,
        StatusCode::OK,
        "known-answer token must verify: {}",
        active.text()
    );
    assert_eq!(active.json()["ok"], json!(true));

    let expired_token = expired_session_token(SESSION_SECRET, "admin", ADMIN_PASSWORD);
    let expired_pair = format!("tessera_admin_session={expired_token}");
    let expired = get(&app, ADMIN_HOST, "/api/sites", &[("cookie", &expired_pair)]).await;
    assert_eq!(expired.status, StatusCode::UNAUTHORIZED);
    assert_eq!(expired.json()["error"]["code"], json!("unauthorized"));

    // Change the password in site.toml; the watcher reloads the site and the
    // session key derived from the old password invalidates the old cookie.
    std::fs::write(
        site_dir.join("site.toml"),
        demo_site_toml(ADMIN_HOST, "new-password"),
    )
    .unwrap();
    let invalidated = wait_until(5, || {
        let app = &app;
        let cookie = &cookie;
        async move {
            get(app, ADMIN_HOST, "/api/sites", &[("cookie", cookie)])
                .await
                .status
                == StatusCode::UNAUTHORIZED
        }
    })
    .await;
    assert!(
        invalidated,
        "old cookie should be rejected after password reload"
    );

    let old_login = post_form(
        &app,
        ADMIN_HOST,
        "/login",
        "username=admin&password=change-me",
    )
    .await;
    assert_eq!(old_login.status, StatusCode::SEE_OTHER);
    assert_eq!(
        old_login.header("location").as_deref(),
        Some("/login?error=1")
    );

    let new_cookie = login(&app, ADMIN_HOST, "new-password").await;
    let with_new = get(&app, ADMIN_HOST, "/api/sites", &[("cookie", &new_cookie)]).await;
    assert_eq!(with_new.status, StatusCode::OK);
    assert_eq!(with_new.json()["ok"], json!(true));

    host.shutdown();
}

#[tokio::test]
async fn demo_admin_site_api_rejects_self_and_honors_flags() {
    let root = tempfile::tempdir().unwrap();
    let _site_dir = copy_demo_site(root.path(), ADMIN_SITE_ID, ADMIN_HOST, ADMIN_PASSWORD);
    let sites = root.path().join("sites");
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [(ADMIN_SITE_ID, grant(&["*"], true, false))],
    ))
    .unwrap();
    let app = host.router();

    let cookie = login(&app, ADMIN_HOST, ADMIN_PASSWORD).await;

    let list = get(&app, ADMIN_HOST, "/api/sites", &[("cookie", &cookie)]).await;
    assert_eq!(list.status, StatusCode::OK);
    let list_json = list.json();
    let ids: Vec<&str> = list_json["data"]["sites"]
        .as_array()
        .expect("sites array")
        .iter()
        .filter_map(|site| site["id"].as_str())
        .collect();
    assert!(
        !ids.contains(&ADMIN_SITE_ID),
        "admin site must be excluded from its own list: {ids:?}"
    );

    let self_get = get(
        &app,
        ADMIN_HOST,
        "/api/site?site_id=tessera_admin",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(self_get.status, StatusCode::FORBIDDEN);
    assert_eq!(self_get.json()["error"]["code"], json!("forbidden"));

    let create_body = json!({
        "id": "managed",
        "draft": {
            "base_url": "https://managed.example.com",
            "default": false,
            "runtime_timeout": "2s",
            "domains": [{ "host": "managed.example.com", "certificate": null }],
            "settings": {},
        },
    });
    let headers = [("cookie", cookie.as_str()), ("x-tessera-admin", "1")];
    let created = post_json(
        &app,
        ADMIN_HOST,
        "/api/sites/create",
        &headers,
        &create_body,
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "body={}", created.text());
    assert_eq!(created.json()["ok"], json!(true));

    let routed = wait_until(3, || {
        let app = &app;
        async move {
            let reply = get(app, "managed.example.com", "/", &[]).await;
            reply.status == StatusCode::OK && reply.text() == "\"site ready\""
        }
    })
    .await;
    assert!(routed, "created site should become routable via watcher");

    let delete_body = json!({ "id": "managed", "confirm_id": "managed" });
    let delete = post_json(&app, ADMIN_HOST, "/api/site/delete", &headers, &delete_body).await;
    assert_eq!(delete.status, StatusCode::FORBIDDEN);
    assert_eq!(delete.json()["error"]["code"], json!("forbidden"));
    assert!(
        sites.join("managed").is_dir(),
        "rejected delete must keep site"
    );

    let site_reply = get(
        &app,
        ADMIN_HOST,
        "/api/site?site_id=managed",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(site_reply.status, StatusCode::OK);
    let site_json = site_reply.json();
    assert_eq!(site_json["ok"], json!(true));
    let initial_revision = site_json["data"]["revision"]
        .as_str()
        .expect("revision")
        .to_string();
    let mut draft = site_json["data"]["draft"].clone();
    draft["settings"] = json!({ "title": "managed" });

    let updated = post_json(
        &app,
        ADMIN_HOST,
        "/api/site/config",
        &headers,
        &json!({
            "site_id": "managed",
            "draft": draft,
            "expected_revision": initial_revision,
        }),
    )
    .await;
    assert_eq!(updated.status, StatusCode::OK, "body={}", updated.text());
    let updated_json = updated.json();
    assert_eq!(updated_json["ok"], json!(true));
    let new_revision = updated_json["data"]["revision"]
        .as_str()
        .expect("new revision")
        .to_string();
    assert_eq!(new_revision.len(), 64);
    assert_ne!(new_revision, initial_revision);

    let advanced_reply = get(
        &app,
        ADMIN_HOST,
        "/api/site?site_id=managed",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(advanced_reply.status, StatusCode::OK);
    let advanced_json = advanced_reply.json();
    assert!(advanced_json["data"]["draft"]["databases"].is_object());
    assert!(advanced_json["data"]["draft"]["certificates"].is_object());
    assert!(advanced_json["data"]["draft"]["wasm"].is_null());
    let mut advanced_draft = advanced_json["data"]["draft"].clone();
    advanced_draft["domains"][0]["certificate"] = json!("web");
    advanced_draft["certificates"] = json!({
        "web": {
            "challenge": "http-01",
            "zone": null,
            "extra_domains": [],
            "dns": null,
            "deploy": { "driver": "local" },
        }
    });
    advanced_draft["databases"] = json!({
        "main": {
            "driver": "sqlite",
            "dsn": "sqlite://managed.db",
            "read_dsns": [],
            "default": true,
            "max_open_conns": 10,
            "max_idle_conns": 5,
            "conn_max_lifetime": "30m",
            "conn_max_idle_time": "5m",
        }
    });
    let advanced_update = post_json(
        &app,
        ADMIN_HOST,
        "/api/site/config",
        &headers,
        &json!({
            "site_id": "managed",
            "draft": advanced_draft,
            "expected_revision": new_revision,
        }),
    )
    .await;
    assert_eq!(
        advanced_update.status,
        StatusCode::OK,
        "body={}",
        advanced_update.text()
    );
    let advanced_after = get(
        &app,
        ADMIN_HOST,
        "/api/site?site_id=managed",
        &[("cookie", &cookie)],
    )
    .await;
    let advanced_after_json = advanced_after.json();
    let config_toml = advanced_after_json["data"]["config_toml"]
        .as_str()
        .expect("config_toml");
    assert!(
        config_toml.contains("[certificates.web]") && config_toml.contains("[databases.main]"),
        "advanced config sections should be saved: {config_toml}"
    );
    assert_eq!(
        advanced_after_json["data"]["draft"]["certificates"]["web"]["challenge"],
        json!("http-01")
    );
    assert_eq!(
        advanced_after_json["data"]["draft"]["databases"]["main"]["dsn"],
        json!("sqlite://managed.db")
    );

    host.shutdown();
}

fn assert_no_inline_scripts(html: &str) {
    let mut rest = html;
    let mut count = 0;
    while let Some(index) = rest.find("<script") {
        count += 1;
        let after = &rest[index..];
        let end = after
            .find('>')
            .unwrap_or_else(|| panic!("unterminated script tag in: {html}"));
        let tag = &after[..end];
        let non_executable =
            tag.contains("type=\"importmap\"") || tag.contains("type=\"application/json\"");
        assert!(
            tag.contains("src=") || non_executable,
            "script tag must have src= or be non-executable data: {tag}"
        );
        rest = &after[end + 1..];
    }
    assert!(count > 0, "page must load its scripts: {html}");
}

fn extract_frontend_prefix(html: &str) -> String {
    let marker = "/_tessera/frontend/";
    let start = html
        .find(marker)
        .unwrap_or_else(|| panic!("missing frontend asset prefix in {html}"))
        + marker.len();
    let rest = &html[start..];
    let end = rest
        .find('/')
        .unwrap_or_else(|| panic!("missing frontend asset version in {html}"));
    format!("{marker}{}", &rest[..end])
}

#[tokio::test]
async fn admin_ui_pages_and_assets_are_served_without_inline_script() {
    let root = tempfile::tempdir().unwrap();
    let _site_dir = copy_demo_site(root.path(), ADMIN_SITE_ID, ADMIN_HOST, ADMIN_PASSWORD);
    let sites = root.path().join("sites");
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites,
        [(ADMIN_SITE_ID, grant(&["*"], true, false))],
    ))
    .unwrap();
    let app = host.router();

    let login_page = get(&app, ADMIN_HOST, "/login", &[]).await;
    assert_eq!(login_page.status, StatusCode::OK);
    let login_html = login_page.text();
    for needle in [
        "action=\"/login\"",
        "method=\"post\"",
        "name=\"username\"",
        "name=\"password\"",
    ] {
        assert!(
            login_html.contains(needle),
            "login page missing {needle}: {login_html}"
        );
    }
    assert_no_inline_scripts(&login_html);
    assert!(
        !login_html.contains("<style") && !login_html.contains("style="),
        "login page must not inline styles: {login_html}"
    );
    assert!(
        login_html.contains("class=\"login-stage\""),
        "login page must be SSR rendered by the declarative UI: {login_html}"
    );
    let login_prefix = extract_frontend_prefix(&login_html);
    assert!(
        login_html.contains(&format!("{login_prefix}/style.css"))
            && login_html.contains(&format!("{login_prefix}/runtime.js"))
            && login_html.contains(&format!("{login_prefix}/boot.js")),
        "login page shell missing versioned frontend assets: {login_html}"
    );

    let css = get(&app, ADMIN_HOST, &format!("{login_prefix}/style.css"), &[]).await;
    assert_eq!(css.status, StatusCode::OK);
    let content_type = css.header("content-type").unwrap_or_default();
    assert!(
        content_type.contains("text/css"),
        "style.css content-type should be text/css, got {content_type}"
    );
    let css_source = css.text();
    assert!(
        css_source.contains(".login-card") && css_source.contains(".editor-textarea"),
        "style.css missing admin UI styles"
    );
    let fade_at = css_source
        .find("@keyframes fade-in")
        .expect("style.css must define fade-in keyframes");
    let fade_block = &css_source[fade_at..css_source.len().min(fade_at + 200)];
    assert!(
        !fade_block.contains("transform"),
        "fade-in keyframes must stay transform-free so fixed modal/drawer backdrops use the viewport: {fade_block}"
    );

    let cookie = login(&app, ADMIN_HOST, ADMIN_PASSWORD).await;
    let page = get(&app, ADMIN_HOST, "/", &[("cookie", &cookie)]).await;
    assert_eq!(page.status, StatusCode::OK);
    let html = page.text();
    let prefix = extract_frontend_prefix(&html);
    assert_eq!(
        prefix, login_prefix,
        "frontend bundle version must be stable"
    );
    for asset in [
        format!("{prefix}/style.css"),
        format!("{prefix}/runtime.js"),
        format!("{prefix}/boot.js"),
    ] {
        assert!(html.contains(&asset), "index page missing {asset}: {html}");
    }
    for (path, needle) in [
        ("/sites/demo/config", "站点配置：demo"),
        ("/sites/demo/files", "源码管理"),
    ] {
        let deep = get(&app, ADMIN_HOST, path, &[("cookie", &cookie)]).await;
        assert_eq!(deep.status, StatusCode::OK, "deep link {path} should SSR");
        let deep_html = deep.text();
        assert!(
            deep_html.contains(needle),
            "deep link {path} missing {needle}: {deep_html}"
        );
        assert_no_inline_scripts(&deep_html);
        if path.ends_with("/files") {
            for files_needle in [
                "code-workbench",
                "file-tree",
                "editor-tabs",
                "find-bar",
                "code-gutter",
                "code-highlight",
                "editor-statusbar",
                "drawer-backdrop",
                "upload-files-input",
                "upload-dir-input",
                "upload-target-dir-input",
                "upload-delete-path",
                "待上传文件",
                "随本次上传删除已有文件（可选）",
                "加入删除队列",
                "开始上传",
                "中止上传",
                "清空队列",
                "查找 / 替换",
                "区分大小写",
                "全部替换",
                "binary-panel",
            ] {
                assert!(
                    deep_html.contains(files_needle),
                    "files SSR page missing {files_needle}"
                );
            }
            assert!(
                deep_html.contains("<svg"),
                "admin shell should render declarative SVG icons"
            );
        }
    }
    let unauth_deep = get(&app, ADMIN_HOST, "/sites/demo/files", &[]).await;
    assert_eq!(unauth_deep.status, StatusCode::SEE_OTHER);
    assert_eq!(unauth_deep.header("location").as_deref(), Some("/login"));
    assert_no_inline_scripts(&html);
    assert!(
        !html.contains("<style") && !html.contains("style="),
        "index page must not inline styles: {html}"
    );
    assert!(
        html.contains("class=\"shell\"") && html.contains("站点管理"),
        "index page should SSR the declarative admin shell: {html}"
    );
    assert!(
        !html.contains("/assets/"),
        "legacy static admin assets must not be referenced: {html}"
    );

    let runtime = get(&app, ADMIN_HOST, &format!("{prefix}/runtime.js"), &[]).await;
    assert_eq!(runtime.status, StatusCode::OK);
    let runtime_source = runtime.text();
    assert!(
        runtime_source.contains("export function signal")
            && runtime_source.contains("export const html")
            && runtime_source.contains("export function router"),
        "frontend runtime missing declarative APIs"
    );

    let boot = get(&app, ADMIN_HOST, &format!("{prefix}/boot.js"), &[]).await;
    assert_eq!(boot.status, StatusCode::OK);
    assert!(boot.text().contains("start(App)"));

    let api_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/lib/api.js"), &[]).await;
    assert_eq!(api_js.status, StatusCode::OK);
    let api_source = api_js.text();
    assert!(
        api_source.contains("X-Tessera-Admin") && api_source.contains("fetch("),
        "api module must set admin header and call fetch: {api_source}"
    );

    let sites_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/lib/sites.js"), &[]).await;
    assert_eq!(sites_js.status, StatusCode::OK);
    let sites_source = sites_js.text();
    for needle in [
        "/api/sites/create",
        "sites-page-header",
        "sites-panel",
        "metric-bar",
        "list-search-input",
        "copyText",
        "copy-button",
        "skeleton-table",
        "inline-error",
        "new-site-id",
        "new-site-base-url",
        "new-site-timeout",
        "new-site-default",
        "new-site-settings",
        "domains（host / path / certificate）",
        "settings（JSON 对象）",
        "domain-path",
        "path !== \"/\"",
        "parseSettings",
        "useSignal",
        "html.table",
    ] {
        assert!(
            sites_source.contains(needle),
            "sites module missing {needle}"
        );
    }

    let config_js = get(
        &app,
        ADMIN_HOST,
        &format!("{prefix}/src/lib/config.js"),
        &[],
    )
    .await;
    assert_eq!(config_js.status, StatusCode::OK);
    let config_source = config_js.text();
    for needle in [
        "/api/site/config",
        "/api/site/config/raw",
        "/api/site/delete",
        "useSignal",
        "html.textarea",
        "expected_revision",
        "confirm_id",
        "config-raw-toml",
        "delete-confirm-id",
        "createDomainsEditor",
        "createCertificatesEditor",
        "createDatabasesEditor",
        "createWasmEditor",
        "extra_domains",
        "listener_id",
        "conn_max_lifetime",
        "schedule_interval",
        "shared_kv",
        "site:public",
        "wasm-shared-kv-enabled",
        "config-subsection",
        "dns-01",
        "aliyun-alb",
        "tiny-lfu",
        "config-settings",
        "配置已保存",
        "原始配置已保存",
    ] {
        assert!(
            config_source.contains(needle),
            "config module missing {needle}"
        );
    }

    let shell_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/lib/shell.js"), &[]).await;
    assert_eq!(shell_js.status, StatusCode::OK);
    let shell_source = shell_js.text();
    assert!(
        shell_source.contains("/logout")
            && shell_source.contains("link(")
            && shell_source.contains("sidebar-context"),
        "shell module missing navigation/logout behavior: {shell_source}"
    );

    let index_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/index.js"), &[]).await;
    assert_eq!(index_js.status, StatusCode::OK);
    let index_source = index_js.text();
    assert!(
        index_source.contains("router(routes")
            && index_source.contains("\"/login\"")
            && index_source.contains("\"/sites/:id/config\"")
            && index_source.contains("\"/sites/:id/files\""),
        "frontend entry must route declarative admin pages: {index_source}"
    );

    let create_body = json!({
        "id": "managed",
        "draft": {
            "base_url": "https://managed.example.com",
            "default": false,
            "runtime_timeout": "2s",
            "domains": [{ "host": "managed.example.com", "certificate": null }],
            "settings": {},
        },
    });
    let headers = [("cookie", cookie.as_str()), ("x-tessera-admin", "1")];
    let created = post_json(
        &app,
        ADMIN_HOST,
        "/api/sites/create",
        &headers,
        &create_body,
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "body={}", created.text());

    let site = get(
        &app,
        ADMIN_HOST,
        "/api/site?site_id=managed",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(site.status, StatusCode::OK, "body={}", site.text());
    let site_json = site.json();
    assert_eq!(site_json["ok"], json!(true));
    let data = &site_json["data"];
    assert!(data["draft"].is_object(), "draft missing: {data}");
    assert!(
        data["revision"]
            .as_str()
            .is_some_and(|text| text.len() == 64),
        "revision missing/invalid: {data}"
    );
    let config_toml = data["config_toml"].as_str().expect("config_toml string");
    assert!(
        config_toml.contains("base_url"),
        "config_toml should contain site config: {config_toml}"
    );
    assert_eq!(
        data["draft"]["base_url"],
        json!("https://managed.example.com")
    );

    host.shutdown();
}

#[tokio::test]
async fn admin_file_manager_assets_cover_upload_contract() {
    let root = tempfile::tempdir().unwrap();
    let _site_dir = copy_demo_site(root.path(), ADMIN_SITE_ID, ADMIN_HOST, ADMIN_PASSWORD);
    let sites = root.path().join("sites");
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [(ADMIN_SITE_ID, grant(&["*"], true, false))],
    ))
    .unwrap();
    let app = host.router();

    let login_page = get(&app, ADMIN_HOST, "/login", &[]).await;
    assert_eq!(login_page.status, StatusCode::OK);
    let prefix = extract_frontend_prefix(&login_page.text());

    let files_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/lib/files.js"), &[]).await;
    assert_eq!(files_js.status, StatusCode::OK);
    let files_source = files_js.text();
    for needle in [
        "/api/files",
        "/api/file?site_id=",
        "/api/file/save",
        "/api/file/delete",
        "/api/upload/begin",
        "/api/upload/add-file",
        "/api/upload/chunk",
        "/api/upload/finish-file",
        "/api/upload/delete-path",
        "/api/upload/commit",
        "/api/upload/abort",
        "512 * 1024",
        "file.slice",
        "btoa",
        "tree-children",
        "code-gutter",
        "code-highlight",
        "find-bar",
        "highlightCode",
        "editor-tab",
        "Ctrl+S",
        "Ctrl+F",
        "Ctrl+P",
        "beforeunload",
        "deleteEnabled",
        "state.deleteEnabled",
        "expected_sha256",
        "formatBytes",
        "useSignal",
        "html.textarea",
        "upload-files-input",
        "upload-dir-input",
        "upload-target-dir-input",
        "upload-delete-path",
        "delete-queue",
        "upload-row",
        "binary-panel",
        "gutter-line",
        "key-hint",
        "editor-notice",
        "window.TesseraAdminFiles",
        "processDelete",
        "abortUpload",
        "findMatches",
    ] {
        assert!(
            files_source.contains(needle),
            "files module missing {needle}"
        );
    }
    assert!(
        files_source.contains("state.deleteEnabled")
            && !files_source.contains(
                "deleteButton.disabled = state.selectedPath === null || state.currentSha === null"
            ),
        "files module must gate delete on explicit deletability, not currentSha so binary files stay deletable"
    );

    let highlight_js = get(
        &app,
        ADMIN_HOST,
        &format!("{prefix}/src/lib/highlight.js"),
        &[],
    )
    .await;
    assert_eq!(highlight_js.status, StatusCode::OK);
    let highlight_source = highlight_js.text();
    for needle in [
        "highlightCode",
        "highlightJs",
        "highlightToml",
        "highlightHtml",
        "highlightCss",
        "highlightMarkdown",
        "tok-com",
        "tok-str",
        "tok-num",
        "tok-kw",
        "tok-key",
    ] {
        assert!(
            highlight_source.contains(needle),
            "highlight module missing {needle}"
        );
    }

    let icons_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/lib/icons.js"), &[]).await;
    assert_eq!(icons_js.status, StatusCode::OK);
    let icons_source = icons_js.text();
    for needle in ["brandMark", "viewBox", "folderOpen", "keyboard", "trash"] {
        assert!(
            icons_source.contains(needle),
            "icons module missing {needle}"
        );
    }

    let shell_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/lib/shell.js"), &[]).await;
    assert_eq!(shell_js.status, StatusCode::OK);
    let shell_source = shell_js.text();
    assert!(
        shell_source.contains("link(")
            && shell_source.contains("/logout")
            && shell_source.contains("/config")
            && shell_source.contains("/files"),
        "shell module must route to config and files pages: {shell_source}"
    );

    let index_js = get(&app, ADMIN_HOST, &format!("{prefix}/src/index.js"), &[]).await;
    assert_eq!(index_js.status, StatusCode::OK);
    let index_source = index_js.text();
    assert!(
        index_source.contains("FilesPage")
            && index_source.contains("\"/sites/:id/files\"")
            && index_source.contains("html(Component, props)"),
        "frontend entry must route /sites/:id/files to the declarative FilesPage: {index_source}"
    );

    let cookie = login(&app, ADMIN_HOST, ADMIN_PASSWORD).await;
    let headers = [("cookie", cookie.as_str()), ("x-tessera-admin", "1")];

    let create_body = json!({
        "id": "managed",
        "draft": {
            "base_url": "https://managed.example.com",
            "default": false,
            "runtime_timeout": "2s",
            "domains": [{ "host": "managed.example.com", "certificate": null }],
            "settings": {},
        },
    });
    let created = post_json(
        &app,
        ADMIN_HOST,
        "/api/sites/create",
        &headers,
        &create_body,
    )
    .await;
    assert_eq!(created.status, StatusCode::OK, "body={}", created.text());
    assert_eq!(created.json()["ok"], json!(true));

    let begin = post_json(
        &app,
        ADMIN_HOST,
        "/api/upload/begin",
        &headers,
        &json!({ "site_id": "managed" }),
    )
    .await;
    assert_eq!(begin.status, StatusCode::OK, "body={}", begin.text());
    let begin_json = begin.json();
    assert_eq!(begin_json["ok"], json!(true));
    let upload_id = begin_json["data"]["upload_id"]
        .as_str()
        .expect("upload_id")
        .to_string();

    let add_file = post_json(
        &app,
        ADMIN_HOST,
        "/api/upload/add-file",
        &headers,
        &json!({
            "upload_id": upload_id,
            "path": "public/a.bin",
            "size": 3,
        }),
    )
    .await;
    assert_eq!(add_file.status, StatusCode::OK, "body={}", add_file.text());
    assert_eq!(add_file.json()["ok"], json!(true));

    let chunk = post_json(
        &app,
        ADMIN_HOST,
        "/api/upload/chunk",
        &headers,
        &json!({
            "upload_id": upload_id,
            "path": "public/a.bin",
            "offset": 0,
            "data_base64": "AP8v",
        }),
    )
    .await;
    assert_eq!(chunk.status, StatusCode::OK, "body={}", chunk.text());
    assert_eq!(chunk.json()["data"]["offset"], json!(3));

    let finish = post_json(
        &app,
        ADMIN_HOST,
        "/api/upload/finish-file",
        &headers,
        &json!({
            "upload_id": upload_id,
            "path": "public/a.bin",
        }),
    )
    .await;
    assert_eq!(finish.status, StatusCode::OK, "body={}", finish.text());
    assert_eq!(finish.json()["ok"], json!(true));

    let commit = post_json(
        &app,
        ADMIN_HOST,
        "/api/upload/commit",
        &headers,
        &json!({ "upload_id": upload_id }),
    )
    .await;
    assert_eq!(commit.status, StatusCode::OK, "body={}", commit.text());
    let commit_json = commit.json();
    assert_eq!(commit_json["data"]["id"], json!("managed"));
    assert_eq!(
        commit_json["data"]["revision"].as_str().map(str::len),
        Some(64)
    );

    let uploaded = std::fs::read(sites.join("managed/public/a.bin")).unwrap();
    assert_eq!(uploaded, vec![0u8, 255u8, 47u8]);

    let listed = get(
        &app,
        ADMIN_HOST,
        "/api/files?site_id=managed",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK, "body={}", listed.text());
    let listed_json = listed.json();
    let files = listed_json["data"]["files"]
        .as_array()
        .expect("files array");
    let uploaded_entry = files
        .iter()
        .find(|entry| entry["path"] == json!("public/a.bin"))
        .expect("uploaded file listed");
    assert_eq!(uploaded_entry["editable"], json!(false));

    let index = get(
        &app,
        ADMIN_HOST,
        "/api/file?site_id=managed&path=index.js",
        &[("cookie", &cookie)],
    )
    .await;
    assert_eq!(index.status, StatusCode::OK, "body={}", index.text());
    let index_json = index.json();
    assert_eq!(index_json["ok"], json!(true));
    assert!(
        index_json["data"]["content"].is_string(),
        "index.js content missing: {:?}",
        index_json["data"]
    );
    assert_eq!(
        index_json["data"]["sha256"].as_str().map(str::len),
        Some(64)
    );

    host.shutdown();
}
