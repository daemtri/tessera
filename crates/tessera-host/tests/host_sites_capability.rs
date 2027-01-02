use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tessera_config::SitesGrantConfig;
use tower::ServiceExt;

const MANAGER_HOST: &str = "manager.example.com";
const MANAGED_HOST: &str = "managed.example.com";
const OTHER_HOST: &str = "other.example.com";

const MANAGER_JS: &str = r#"
var sites = require("sites");
app.post("/api/call", function (ctx) {
  var method = ctx.query.method;
  var params = (ctx.body && typeof ctx.body === "object") ? ctx.body : {};
  try {
    return ctx.json(200, { ok: true, data: sites.call(method, params) });
  } catch (err) {
    return ctx.json(200, { ok: false, error: { code: err.code || "io_error", message: String(err.message || err) } });
  }
});
"#;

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

fn grant(allowed_sites: &[&str], allow_create: bool, allow_delete: bool) -> SitesGrantConfig {
    SitesGrantConfig {
        allowed_sites: allowed_sites.iter().map(|site| site.to_string()).collect(),
        allow_create,
        allow_delete,
    }
}

fn site_toml(host: &str) -> String {
    format!("base_url = \"https://{host}\"\n[[domains]]\nhost = \"{host}\"\n")
}

fn write_site(sites: &Path, id: &str, host: &str, source: &str) {
    let dir = sites.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("site.toml"), site_toml(host)).unwrap();
    std::fs::write(dir.join("index.js"), source).unwrap();
}

fn write_manager_fixture(root: &Path) -> PathBuf {
    let sites = root.join("sites");
    write_site(&sites, "manager", MANAGER_HOST, MANAGER_JS);
    write_site(
        &sites,
        "managed",
        MANAGED_HOST,
        "app.get(\"/\", function () { return \"managed\"; });",
    );
    write_site(
        &sites,
        "other",
        OTHER_HOST,
        "app.get(\"/\", function () { return \"other\"; });",
    );
    sites
}

fn draft(base_url: &str, host: &str) -> Value {
    json!({
        "base_url": base_url,
        "default": false,
        "runtime_timeout": null,
        "domains": [{ "host": host, "certificate": null }],
        "settings": {},
    })
}

async fn send(
    app: &Router,
    host: &str,
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    body: Body,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host);
    if let Some(content_type) = content_type {
        builder = builder.header("content-type", content_type);
    }
    let request = builder.body(body).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 64 << 20)
        .await
        .unwrap()
        .to_vec();
    (status, bytes)
}

async fn get_body(app: &Router, host: &str, uri: &str) -> (StatusCode, String) {
    let (status, bytes) = send(app, host, "GET", uri, None, Body::empty()).await;
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn call(app: &Router, host: &str, method: &str, params: Value) -> Value {
    let body = serde_json::to_vec(&params).unwrap();
    let (status, bytes) = send(
        app,
        host,
        "POST",
        &format!("/api/call?method={method}"),
        Some("application/json"),
        Body::from(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "call {method} status");
    serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "call {method} response is not JSON ({err}): {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

fn success_data(response: Value) -> Value {
    assert_eq!(response["ok"], json!(true), "expected success: {response}");
    response["data"].clone()
}

fn error_code(response: Value) -> String {
    assert_eq!(response["ok"], json!(false), "expected error: {response}");
    response["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("missing error code: {response}"))
        .to_string()
}

fn site_ids(list_data: &Value) -> Vec<String> {
    list_data["sites"]
        .as_array()
        .expect("sites array")
        .iter()
        .map(|site| site["id"].as_str().expect("site id").to_string())
        .collect()
}

async fn wait_for_body(app: &Router, host: &str, uri: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (status, body) = get_body(app, host, uri).await;
        if status == StatusCode::OK && body == expected {
            return;
        }
        if Instant::now() >= deadline {
            panic!("wait_for_body timed out; last={status} {body:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_status(app: &Router, host: &str, uri: &str, expected: StatusCode) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let (status, _) = get_body(app, host, uri).await;
        if status == expected {
            return;
        }
        if Instant::now() >= deadline {
            panic!("wait_for_status timed out; last={status}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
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

#[tokio::test]
async fn site_without_grant_cannot_load_sites_module() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_manager_fixture(root.path());
    let before = snapshot_tree(&sites.join("manager"));

    let host = tessera_host::build_host(host_config(root.path(), sites.clone(), [])).unwrap();
    let app = host.router();

    let (status, bytes) = send(
        &app,
        MANAGER_HOST,
        "POST",
        "/api/call?method=sites.list",
        Some("application/json"),
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!String::from_utf8_lossy(&bytes).contains("sites.list"));
    assert_eq!(snapshot_tree(&sites.join("manager")), before);
    host.shutdown();
}

#[tokio::test]
async fn explicit_grant_limits_sites_and_blocks_self() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_manager_fixture(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [("manager", grant(&["managed", "future"], false, false))],
    ))
    .unwrap();
    let app = host.router();

    let list = success_data(call(&app, MANAGER_HOST, "sites.list", json!({})).await);
    assert_eq!(site_ids(&list), vec!["managed".to_string()]);

    let managed =
        success_data(call(&app, MANAGER_HOST, "sites.get", json!({ "id": "managed" })).await);
    assert_eq!(managed["id"], json!("managed"));
    assert_eq!(managed["entry_kind"], json!("js"));

    let mut updated_draft = managed["draft"].clone();
    updated_draft["settings"]["updated"] = json!("yes");
    let updated = success_data(
        call(
            &app,
            MANAGER_HOST,
            "sites.update_config",
            json!({
                "id": "managed",
                "draft": updated_draft,
                "expected_revision": managed["revision"].as_str().unwrap(),
            }),
        )
        .await,
    );
    assert_eq!(updated["id"], json!("managed"));
    assert_ne!(updated["revision"], managed["revision"]);
    assert_eq!(updated["revision"].as_str().unwrap().len(), 64);
    let reread =
        success_data(call(&app, MANAGER_HOST, "sites.get", json!({ "id": "managed" })).await);
    assert_eq!(reread["draft"]["settings"]["updated"], json!("yes"));
    assert_eq!(reread["revision"], updated["revision"]);

    assert_eq!(
        error_code(call(&app, MANAGER_HOST, "sites.get", json!({ "id": "manager" })).await),
        "forbidden"
    );
    assert_eq!(
        error_code(call(&app, MANAGER_HOST, "sites.get", json!({ "id": "other" })).await),
        "forbidden"
    );

    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "sites.create",
                json!({
                    "id": "future",
                    "draft": draft("https://future.example.com", "future.example.com"),
                }),
            )
            .await
        ),
        "forbidden"
    );
    assert!(!sites.join("future").exists());
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "sites.delete",
                json!({ "id": "managed", "confirm_id": "managed" }),
            )
            .await
        ),
        "forbidden"
    );
    assert!(sites.join("managed").is_dir());

    let written = success_data(
        call(
            &app,
            MANAGER_HOST,
            "files.write",
            json!({
                "id": "managed",
                "path": "public/x.css",
                "content": "body { color: red; }\n",
            }),
        )
        .await,
    );
    assert_eq!(written["path"], json!("public/x.css"));
    assert_eq!(written["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(
        std::fs::read_to_string(sites.join("managed").join("public/x.css")).unwrap(),
        "body { color: red; }\n"
    );

    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "files.write",
                json!({
                    "id": "manager",
                    "path": "public/x.css",
                    "content": "body {}",
                }),
            )
            .await
        ),
        "forbidden"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "sites.save_raw_config",
                json!({
                    "id": "manager",
                    "config_toml": "base_url = \"https://manager.example.com\"\\n",
                    "expected_revision": "",
                }),
            )
            .await
        ),
        "forbidden"
    );

    let begun = success_data(
        call(
            &app,
            MANAGER_HOST,
            "uploads.begin",
            json!({ "site_id": "managed" }),
        )
        .await,
    );
    let upload_id = begun["upload_id"].as_str().unwrap().to_string();
    success_data(
        call(
            &app,
            MANAGER_HOST,
            "uploads.add_file",
            json!({ "upload_id": upload_id.clone(), "path": "public/u.bin", "size": 3 }),
        )
        .await,
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "uploads.add_file",
                json!({ "upload_id": upload_id, "path": "public/v.bin", "size": "3" }),
            )
            .await
        ),
        "invalid_argument"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "uploads.begin",
                json!({ "site_id": "manager" }),
            )
            .await
        ),
        "forbidden"
    );
    host.shutdown();
}

#[tokio::test]
async fn wildcard_grant_excludes_self_and_allows_create_delete() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_manager_fixture(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [("manager", grant(&["*"], true, true))],
    ))
    .unwrap();
    let app = host.router();

    let list = success_data(call(&app, MANAGER_HOST, "sites.list", json!({})).await);
    let ids = site_ids(&list);
    assert!(!ids.contains(&"manager".to_string()));
    assert!(ids.contains(&"managed".to_string()));
    assert!(ids.contains(&"other".to_string()));

    let created = success_data(
        call(
            &app,
            MANAGER_HOST,
            "sites.create",
            json!({
                "id": "fresh",
                "draft": draft("https://fresh.example.com", "fresh.example.com"),
            }),
        )
        .await,
    );
    assert_eq!(created["id"], json!("fresh"));
    assert_eq!(created["revision"].as_str().unwrap().len(), 64);

    wait_for_body(&app, "fresh.example.com", "/", "\"site ready\"").await;

    let deleted = success_data(
        call(
            &app,
            MANAGER_HOST,
            "sites.delete",
            json!({ "id": "fresh", "confirm_id": "fresh" }),
        )
        .await,
    );
    assert_eq!(deleted["id"], json!("fresh"));
    wait_for_status(&app, "fresh.example.com", "/", StatusCode::NOT_FOUND).await;

    assert_eq!(
        error_code(call(&app, MANAGER_HOST, "sites.get", json!({ "id": "manager" })).await),
        "forbidden"
    );
    assert_eq!(
        error_code(call(&app, MANAGER_HOST, "files.list", json!({ "id": "manager" })).await),
        "forbidden"
    );
    host.shutdown();
}

#[tokio::test]
async fn explicit_preauthorized_new_site_can_be_created() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_manager_fixture(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [("manager", grant(&["future"], true, false))],
    ))
    .unwrap();
    let app = host.router();

    let created = success_data(
        call(
            &app,
            MANAGER_HOST,
            "sites.create",
            json!({
                "id": "future",
                "draft": draft("https://future.example.com", "future.example.com"),
            }),
        )
        .await,
    );
    assert_eq!(created["id"], json!("future"));
    assert!(sites.join("future").join("site.toml").is_file());

    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "sites.create",
                json!({
                    "id": "other",
                    "draft": draft("https://other-new.example.com", "other-new.example.com"),
                }),
            )
            .await
        ),
        "forbidden"
    );
    host.shutdown();
}

#[tokio::test]
async fn capability_method_and_argument_errors_are_stable() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_manager_fixture(root.path());
    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [("manager", grant(&["*"], true, true))],
    ))
    .unwrap();
    let app = host.router();

    assert_eq!(
        error_code(call(&app, MANAGER_HOST, "sites.unknown", json!({})).await),
        "invalid_argument"
    );
    assert_eq!(
        error_code(call(&app, MANAGER_HOST, "sites.get", json!({})).await),
        "invalid_argument"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "files.write",
                json!({ "id": "managed", "path": "public/a.txt" }),
            )
            .await
        ),
        "invalid_argument"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "files.read",
                json!({ "id": "managed", "path": "../secret" }),
            )
            .await
        ),
        "invalid_path"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "uploads.add_file",
                json!({
                    "upload_id": "00000000000000000000000000000000",
                    "path": "public/a.txt",
                    "size": 1,
                }),
            )
            .await
        ),
        "not_found"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "sites.delete",
                json!({ "id": "managed", "confirm_id": "other" }),
            )
            .await
        ),
        "invalid_argument"
    );
    assert!(sites.join("managed").is_dir());
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "uploads.chunk",
                json!({
                    "upload_id": "00000000000000000000000000000000",
                    "path": "public/a.txt",
                    "offset": 0,
                    "data_base64": "",
                }),
            )
            .await
        ),
        "not_found"
    );
    host.shutdown();
}

const RACE_MANAGER_JS: &str = r#"
var sites = require("sites");
app.post("/api/call", function (ctx) {
  var method = ctx.query.method;
  var params = (ctx.body && typeof ctx.body === "object") ? ctx.body : {};
  try {
    return ctx.json(200, { ok: true, data: sites.call(method, params) });
  } catch (err) {
    return ctx.json(200, { ok: false, error: { code: err.code || "io_error", message: String(err.message || err) } });
  }
});
app.post("/api/race", function (ctx) {
  var params = (ctx.body && typeof ctx.body === "object") ? ctx.body : {};
  var startAt = typeof params.startAt === "number" ? params.startAt : 0;
  while (Date.now() < startAt) {}
  try {
    return ctx.json(200, { ok: true, data: sites.call("sites.update_config", params.update) });
  } catch (err) {
    return ctx.json(200, { ok: false, error: { code: err.code || "io_error", message: String(err.message || err) } });
  }
});
"#;

async fn race_call(app: &Router, host: &str, payload: Value) -> Value {
    let body = serde_json::to_vec(&payload).unwrap();
    let (status, bytes) = send(
        app,
        host,
        "POST",
        "/api/race",
        Some("application/json"),
        Body::from(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "race call status");
    serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "race call response is not JSON ({err}): {}",
            String::from_utf8_lossy(&bytes)
        )
    })
}

#[tokio::test]
async fn concurrent_updates_from_two_granted_managers_are_serialized() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites,
        "manager_a",
        "manager-a.example.com",
        RACE_MANAGER_JS,
    );
    write_site(
        &sites,
        "manager_b",
        "manager-b.example.com",
        RACE_MANAGER_JS,
    );
    write_site(
        &sites,
        "managed",
        MANAGED_HOST,
        "app.get(\"/\", function () { return \"managed\"; });",
    );
    // Make snapshot copying take long enough that two runtimes using separate
    // workspaces both pass the optimistic revision check before either applies.
    let public = sites.join("managed/public");
    std::fs::create_dir_all(&public).unwrap();
    let blob = vec![b'x'; 8 * 1024 * 1024];
    for index in 0..3 {
        std::fs::write(public.join(format!("blob-{index}.bin")), &blob).unwrap();
    }

    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [
            ("manager_a", grant(&["managed"], false, false)),
            ("manager_b", grant(&["managed"], false, false)),
        ],
    ))
    .unwrap();
    let app = host.router();

    let manager_a_host = "manager-a.example.com";
    let managed = success_data(
        call(
            &app,
            manager_a_host,
            "sites.get",
            json!({ "id": "managed" }),
        )
        .await,
    );
    let revision = managed["revision"].as_str().unwrap().to_string();
    let mut draft_a = managed["draft"].clone();
    draft_a["settings"]["winner"] = json!("a");
    let mut draft_b = managed["draft"].clone();
    draft_b["settings"]["winner"] = json!("b");

    let start_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 300;
    let payload_a = json!({
        "startAt": start_at,
        "update": {
            "id": "managed",
            "draft": draft_a,
            "expected_revision": revision,
        },
    });
    let payload_b = json!({
        "startAt": start_at,
        "update": {
            "id": "managed",
            "draft": draft_b,
            "expected_revision": revision,
        },
    });

    let (response_a, response_b) = tokio::join!(
        race_call(&app, "manager-a.example.com", payload_a),
        race_call(&app, "manager-b.example.com", payload_b),
    );
    let results = [("a", response_a), ("b", response_b)];
    let successes: Vec<&(&str, Value)> = results
        .iter()
        .filter(|(_, response)| response["ok"] == json!(true))
        .collect();
    let conflicts: Vec<&(&str, Value)> = results
        .iter()
        .filter(|(_, response)| {
            response["ok"] == json!(false) && response["error"]["code"].as_str() == Some("conflict")
        })
        .collect();
    assert_eq!(successes.len(), 1, "results: {results:?}");
    assert_eq!(conflicts.len(), 1, "results: {results:?}");

    let winner = successes[0].0;
    let winner_revision = successes[0].1["data"]["revision"]
        .as_str()
        .expect("winner revision")
        .to_string();
    let reread = success_data(
        call(
            &app,
            manager_a_host,
            "sites.get",
            json!({ "id": "managed" }),
        )
        .await,
    );
    assert_eq!(reread["revision"], json!(winner_revision));
    assert_eq!(reread["draft"]["settings"]["winner"], json!(winner));
    let config_toml = std::fs::read_to_string(sites.join("managed/site.toml")).unwrap();
    assert!(
        config_toml.contains(&format!("winner = \"{winner}\"")),
        "winner config must remain committed: {config_toml}"
    );
    host.shutdown();
}

#[tokio::test]
async fn config_cannot_be_modified_through_capability() {
    let root = tempfile::tempdir().unwrap();
    let sites = write_manager_fixture(root.path());
    let config_path = root.path().join("config.toml");
    let original_config = "[server]\nlisten = \"127.0.0.1:8080\"\n";
    std::fs::write(&config_path, original_config).unwrap();
    let managed_toml = std::fs::read(sites.join("managed").join("site.toml")).unwrap();

    let host = tessera_host::build_host(host_config(
        root.path(),
        sites.clone(),
        [("manager", grant(&["*"], true, true))],
    ))
    .unwrap();
    let app = host.router();

    for method in [
        "config.read",
        "config.write",
        "sites.read_config",
        "sites.write_config",
        "sites.get_config",
    ] {
        assert_eq!(
            error_code(call(&app, MANAGER_HOST, method, json!({ "id": "managed" })).await),
            "invalid_argument",
            "method {method}"
        );
    }

    for target in ["../config", "config.toml"] {
        assert_eq!(
            error_code(
                call(
                    &app,
                    MANAGER_HOST,
                    "sites.save_raw_config",
                    json!({
                        "id": target,
                        "config_toml": "hacked = true\n",
                        "expected_revision": "",
                    }),
                )
                .await
            ),
            "invalid_argument",
            "target {target}"
        );
    }

    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "files.write",
                json!({
                    "id": "managed",
                    "path": "site.toml",
                    "content": "hacked = true\n",
                }),
            )
            .await
        ),
        "invalid_path"
    );
    assert_eq!(
        error_code(
            call(
                &app,
                MANAGER_HOST,
                "files.write",
                json!({
                    "id": "managed",
                    "path": "../config.toml",
                    "content": "hacked = true\n",
                }),
            )
            .await
        ),
        "invalid_path"
    );

    assert_eq!(
        std::fs::read_to_string(&config_path).unwrap(),
        original_config
    );
    assert_eq!(
        std::fs::read(sites.join("managed").join("site.toml")).unwrap(),
        managed_toml
    );
    assert!(!root.path().join("config").exists());
    host.shutdown();
}
