use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_tessera"))
}

fn write_site(sites_root: &Path, id: &str, index_js: &str) -> PathBuf {
    let site = sites_root.join(id);
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("site.toml"),
        format!(
            "base_url = \"https://{id}.example.com\"\n[[domains]]\nhost = \"{id}.example.com\"\n"
        ),
    )
    .unwrap();
    std::fs::write(site.join("index.js"), index_js).unwrap();
    site
}

fn write_ssl_site(
    sites_root: &Path,
    id: &str,
    host: &str,
    listener: &str,
    default: bool,
) -> PathBuf {
    let site = sites_root.join(id);
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"ok\"; });",
    )
    .unwrap();
    write_ssl_site_config(&site, id, host, listener, default);
    site
}

fn write_ssl_site_config(site: &Path, _id: &str, host: &str, listener: &str, default: bool) {
    std::fs::write(
        site.join("site.toml"),
        format!(
            r#"base_url = "https://{host}"

[[domains]]
host = "{host}"
certificate = "web"

[certificates.web]
zone = "example.com"

[certificates.web.dns]
type = "aliyun"

[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = "{listener}"
region = "cn-hangzhou"
default = {default}
"#
        ),
    )
    .unwrap();
}

fn ephemeral_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn http_healthz_ok(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let request =
        format!("GET /api/healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
        .lines()
        .next()
        .is_some_and(|line| line.contains(" 200 "))
}

fn assert_failed_cleanly(out: &Output) {
    assert!(!out.status.success(), "expected failure");
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("tessera:"), "stderr={err}");
}

#[test]
fn version_and_check_errors() {
    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "tessera 2.0.0");

    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("bad");
    std::fs::create_dir(&site).unwrap();
    std::fs::write(site.join("index.js"), "").unwrap();
    std::fs::write(site.join("index.wasm"), b"\0asm").unwrap();
    std::fs::write(
        site.join("site.toml"),
        "base_url=\"http://bad.example.com\"\n[[domains]]\nhost=\"bad.example.com\"\n",
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("index.js") && err.contains("index.wasm"));

    // 合法 JS 站点 check 通过
    std::fs::remove_file(site.join("index.wasm")).unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"ok\"; });",
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 非法 JS 语法 check 失败
    std::fs::write(site.join("index.js"), "app.get(\"/\", function() {").unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(!out.status.success());
}

#[test]
fn check_scans_sites_and_reports_ok_count() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites,
        "alpha",
        "app.get(\"/\", function(){ return \"ok\"; });",
    );
    let beta = write_site(&sites, "beta", "module.exports = 1;");
    std::fs::create_dir_all(beta.join("lib/nested")).unwrap();
    std::fs::write(
        beta.join("lib/nested/util.js"),
        "module.exports = function () { return 42; };",
    )
    .unwrap();
    // Non-JS files and a directory named like a JS file are ignored.
    std::fs::write(beta.join("lib/readme.txt"), "{ not js").unwrap();
    std::fs::create_dir_all(beta.join("lib/dir.js")).unwrap();

    let out = bin()
        .args(["check", "--sites-dir"])
        .arg(&sites)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "check ok: 2 site(s)"
    );
}

#[test]
fn check_scan_collects_errors_from_all_sites() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    write_site(
        &sites,
        "good",
        "app.get(\"/\", function(){ return \"ok\"; });",
    );
    let bad_js = write_site(&sites, "badjs", "module.exports = 1;");
    std::fs::create_dir_all(bad_js.join("lib")).unwrap();
    std::fs::write(bad_js.join("lib/broken.js"), "function ( {").unwrap();

    let bad_cfg = sites.join("badcfg");
    std::fs::create_dir_all(&bad_cfg).unwrap();
    std::fs::write(
        bad_cfg.join("index.js"),
        "app.get(\"/\", function(){ return \"ok\"; });",
    )
    .unwrap();
    std::fs::write(
        bad_cfg.join("site.toml"),
        "[[domains]]\nhost = \"badcfg.example.com\"\n",
    )
    .unwrap();

    let out = bin()
        .args(["check", "--sites-dir"])
        .arg(&sites)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("badjs"), "stderr={err}");
    assert!(err.contains("badcfg"), "stderr={err}");
    assert!(err.contains("broken.js"), "stderr={err}");
    assert!(!out.status.success());
}

#[test]
fn check_site_reads_lib_files_and_rejects_bad_syntax() {
    let root = tempfile::tempdir().unwrap();
    let site = write_site(&root.path().join("sites"), "app", "module.exports = 1;");
    std::fs::create_dir_all(site.join("lib/nested")).unwrap();
    std::fs::write(
        site.join("lib/nested/util.js"),
        "module.exports = function () { return 1; };",
    )
    .unwrap();

    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    std::fs::write(site.join("lib/nested/util.js"), "const = ;").unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("lib/nested/util.js"), "stderr={err}");
}

#[test]
fn check_site_invalid_config_does_not_leak_secret() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("leaky");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"ok\"; });",
    )
    .unwrap();
    std::fs::write(
        site.join("site.toml"),
        "base_url = \"https://leaky.example.com\"\n[[domains]]\nhost = \"leaky.example.com\"\ndsn = \"postgres://user:S3CR3T-DSN@db.example.com/app\n",
    )
    .unwrap();

    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("S3CR3T"), "secret leaked: {err}");
    assert!(!err.contains("postgres://user"), "DSN leaked: {err}");

    // Type mismatch in TOML (serde error normally echoes the value) must not
    // leak the secret DSN either.
    std::fs::write(
        site.join("site.toml"),
        "base_url = \"https://leaky.example.com\"\n[[domains]]\nhost = \"leaky.example.com\"\n[databases.main]\ndriver = \"postgres\"\ndsn = \"postgres://u:OTHER@db/app\"\nread_dsns = \"postgres://user:S3CR3T-TYPE@db/app\"\n",
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("S3CR3T"), "secret leaked: {err}");
    assert!(!err.contains("postgres://"), "DSN leaked: {err}");
    assert!(err.contains("TOML"), "safe reason expected: {err}");

    // Legacy [site] format must still explain the flat-format migration.
    std::fs::write(
        site.join("site.toml"),
        "[site]\nid = \"leaky\"\nbase_url = \"https://leaky.example.com\"\n[[site.domains]]\nhost = \"leaky.example.com\"\n",
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("[site]"), "legacy hint missing: {err}");
    assert!(err.contains("扁平格式"), "legacy hint missing: {err}");
}

#[test]
fn check_site_rejects_invalid_wasm_and_accepts_valid_component() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");

    let bad = sites.join("badwasm");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(
        bad.join("site.toml"),
        "base_url = \"https://badwasm.example.com\"\n[[domains]]\nhost = \"badwasm.example.com\"\n",
    )
    .unwrap();
    std::fs::write(bad.join("index.wasm"), b"\0asm").unwrap();
    let out = bin().args(["check", "--site"]).arg(&bad).output().unwrap();
    assert_failed_cleanly(&out);

    let good = sites.join("wasmapp");
    std::fs::create_dir_all(&good).unwrap();
    std::fs::write(
        good.join("site.toml"),
        "base_url = \"https://wasmapp.example.com\"\n[[domains]]\nhost = \"wasmapp.example.com\"\n",
    )
    .unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tessera-wasm/tests/fixtures/wasi_http_guest.wasm");
    std::fs::copy(&fixture, good.join("index.wasm")).unwrap();
    let out = bin().args(["check", "--site"]).arg(&good).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn check_site_requires_scheduler_export_when_schedule_interval_configured() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let http_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tessera-wasm/tests/fixtures/wasi_http_guest.wasm");
    let scheduler_fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm");

    let dir = sites.join("schedsite");
    std::fs::create_dir_all(&dir).unwrap();
    let base_toml =
        "base_url = \"https://sched.example.com\"\n[[domains]]\nhost = \"sched.example.com\"\n";
    std::fs::write(dir.join("index.wasm"), std::fs::read(&http_fixture).unwrap()).unwrap();

    // schedule_interval set but component has no scheduler export -> reject.
    std::fs::write(
        dir.join("site.toml"),
        format!("{base_toml}[wasm]\nschedule_interval = \"60s\"\n"),
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&dir).output().unwrap();
    assert_failed_cleanly(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("tessera:scheduler/handler@0.1.0"),
        "stderr={stderr}"
    );

    // Without schedule_interval the same component passes.
    std::fs::write(dir.join("site.toml"), base_toml).unwrap();
    let out = bin().args(["check", "--site"]).arg(&dir).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Scheduler fixture passes with schedule_interval configured.
    std::fs::write(
        dir.join("index.wasm"),
        std::fs::read(&scheduler_fixture).unwrap(),
    )
    .unwrap();
    std::fs::write(
        dir.join("site.toml"),
        format!("{base_toml}[wasm]\nschedule_interval = \"60s\"\n"),
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&dir).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn check_resolves_config_relative_sites_root_and_cli_sites_dir() {
    let root = tempfile::tempdir().unwrap();
    let conf = root.path().join("conf");
    let sites = conf.join("sites");
    write_site(
        &sites,
        "alpha",
        "app.get(\"/\", function(){ return \"ok\"; });",
    );
    std::fs::write(conf.join("config.toml"), "[sites]\nroot = \"sites\"\n").unwrap();

    let out = bin()
        .current_dir(root.path())
        .args(["check", "--config", "conf/config.toml"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "check ok: 1 site(s)"
    );

    let out = bin()
        .current_dir(root.path())
        .args(["check", "--sites-dir", "conf/sites"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "check ok: 1 site(s)"
    );
}

#[test]
fn check_site_validates_explicit_config_when_provided() {
    let root = tempfile::tempdir().unwrap();
    let site = write_site(
        &root.path().join("sites"),
        "app",
        "app.get(\"/\", function(){ return \"ok\"; });",
    );

    let missing = root.path().join("missing.toml");
    let out = bin()
        .args(["check", "--site"])
        .arg(&site)
        .arg("--config")
        .arg(&missing)
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("missing.toml"), "stderr={err}");

    let bad = root.path().join("bad.toml");
    std::fs::write(
        &bad,
        "[server]\nlisten = \"127.0.0.1:0\"\ndata_dir = \"S3CR3T-CONFIG\n",
    )
    .unwrap();
    let out = bin()
        .args(["check", "--site"])
        .arg(&site)
        .arg("--config")
        .arg(&bad)
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("S3CR3T"), "secret leaked: {err}");

    let good = root.path().join("good.toml");
    std::fs::write(&good, "[server]\nlisten = \"127.0.0.1:0\"\n").unwrap();
    let out = bin()
        .args(["check", "--site"])
        .arg(&site)
        .arg("--config")
        .arg(&good)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn serve_bad_explicit_config_and_missing_config_fail_safely() {
    let root = tempfile::tempdir().unwrap();
    let bad = root.path().join("bad.toml");
    std::fs::write(
        &bad,
        "[server]\nlisten = \"127.0.0.1:0\"\ndata_dir = \"S3CR3T-CONFIG\n",
    )
    .unwrap();

    for args in [
        vec![
            "serve".to_string(),
            "--config".to_string(),
            bad.display().to_string(),
        ],
        vec!["--config".to_string(), bad.display().to_string()],
    ] {
        let out = bin().args(&args).output().unwrap();
        assert_failed_cleanly(&out);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!err.contains("S3CR3T"), "secret leaked: {err}");
    }

    let missing = root.path().join("missing.toml");
    let out = bin()
        .args(["serve", "--config"])
        .arg(&missing)
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("missing.toml"), "stderr={err}");
}

#[test]
fn serve_rejects_invalid_cli_overrides_without_leaking_userinfo() {
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("config.toml");
    std::fs::write(&cfg, "[server]\nlisten = \"127.0.0.1:0\"\n").unwrap();

    let out = bin()
        .args(["serve", "--config"])
        .arg(&cfg)
        .args(["--base-url", "https://user:S3CR3T@example.com"])
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("S3CR3T"), "secret leaked: {err}");
    assert!(!err.contains("https://user"), "userinfo leaked: {err}");

    let out = bin()
        .args(["serve", "--config"])
        .arg(&cfg)
        .args(["--listen", "not-a-socket-addr"])
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
}

#[test]
fn check_validates_global_alb_listener_defaults() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let cfg = root.path().join("config.toml");
    std::fs::write(
        &cfg,
        "[server]\nlisten = \"127.0.0.1:0\"\n[sites]\nroot = \"sites\"\n",
    )
    .unwrap();
    let alpha = write_ssl_site(&sites, "alpha", "alpha.example.com", "lsn-test", false);

    // No default certificate on lsn-test => global check fails.
    let out = bin()
        .args(["check", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("lsn-test"), "stderr={err}");
    assert!(err.contains("default"), "stderr={err}");

    // `check --site` checks only the site and is unaffected by global rules.
    let out = bin()
        .args(["check", "--config"])
        .arg(&cfg)
        .args(["--site"])
        .arg(&alpha)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Setting default = true satisfies the global rule.
    write_ssl_site_config(&alpha, "alpha", "alpha.example.com", "lsn-test", true);
    let out = bin()
        .args(["check", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "check ok: 1 site(s)"
    );

    // A second site with its own default on the same listener fails.
    write_ssl_site(&sites, "beta", "beta.example.com", "lsn-test", true);
    let out = bin()
        .args(["check", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("lsn-test"), "stderr={err}");
    assert!(err.contains("default"), "stderr={err}");
}

#[test]
fn check_accepts_http01_certificate_and_rejects_wildcard_http01() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("http01");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"ok\"; });",
    )
    .unwrap();
    std::fs::write(
        site.join("site.toml"),
        r#"base_url = "https://http01.example.com"
[[domains]]
host = "http01.example.com"
certificate = "web"
[certificates.web]
challenge = "http-01"
[certificates.web.deploy]
driver = "local"
"#,
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "check ok: 1 site(s)"
    );

    std::fs::write(
        site.join("site.toml"),
        r#"base_url = "https://http01.example.com"
[[domains]]
host = "http01.example.com"
certificate = "web"
[certificates.web]
challenge = "http-01"
extra_domains = ["*.http01.example.com"]
[certificates.web.deploy]
driver = "local"
"#,
    )
    .unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("HTTP-01 不支持通配符域名"), "stderr={err}");
}

#[test]
fn install_admin_command_is_not_provided() {
    let out = bin().arg("install-admin").output().unwrap();
    assert!(!out.status.success(), "install-admin must not be a command");
    let err = String::from_utf8_lossy(&out.stderr);
    let lower = err.to_ascii_lowercase();
    assert!(
        lower.contains("unrecognized subcommand") && err.contains("install-admin"),
        "expected unknown subcommand error, stderr={err}"
    );
}

#[test]
fn check_tls_alpn01_requires_https_listen() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("sites").join("tlsalpn");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::write(
        site.join("index.js"),
        "app.get(\"/\", function(){ return \"ok\"; });",
    )
    .unwrap();
    std::fs::write(
        site.join("site.toml"),
        r#"base_url = "https://tlsalpn.example.com"
[[domains]]
host = "tlsalpn.example.com"
certificate = "web"
[certificates.web]
challenge = "tls-alpn-01"
[certificates.web.deploy]
driver = "local"
"#,
    )
    .unwrap();
    let cfg = root.path().join("config.toml");
    std::fs::write(
        &cfg,
        "[server]\nlisten = \"127.0.0.1:0\"\n[sites]\nroot = \"sites\"\n",
    )
    .unwrap();
    let out = bin()
        .args(["check", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("server.https_listen"), "stderr={err}");
    assert!(err.contains("tlsalpn/web"), "stderr={err}");

    std::fs::write(
        &cfg,
        "[server]\nlisten = \"127.0.0.1:0\"\nhttps_listen = \"127.0.0.1:443\"\n[sites]\nroot = \"sites\"\n",
    )
    .unwrap();
    let out = bin()
        .args(["check", "--config"])
        .arg(&cfg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "check ok: 1 site(s)"
    );
}

#[test]
fn serve_rejects_invalid_https_listen_override() {
    let root = tempfile::tempdir().unwrap();
    let cfg = root.path().join("config.toml");
    std::fs::write(
        &cfg,
        "[server]\nlisten = \"127.0.0.1:0\"\n[sites]\nroot = \"sites\"\n",
    )
    .unwrap();
    let out = bin()
        .args(["serve", "--config"])
        .arg(&cfg)
        .args(["--https-listen", "bad"])
        .output()
        .unwrap();
    assert_failed_cleanly(&out);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("invalid CLI override"), "stderr={err}");
    assert!(err.contains("https_listen"), "stderr={err}");
}

#[test]
fn serve_disables_ssl_on_invalid_targets_but_serves_http() {
    let root = tempfile::tempdir().unwrap();
    let port = ephemeral_port();
    let cfg = root.path().join("config.toml");
    std::fs::write(
        &cfg,
        format!(
            "[server]\nlisten = \"127.0.0.1:{port}\"\nbase_url = \"http://127.0.0.1:{port}\"\n[acme]\nemail = \"ops@example.com\"\n[sites]\nroot = \"sites\"\n"
        ),
    )
    .unwrap();
    write_ssl_site(
        &root.path().join("sites"),
        "alpha",
        "alpha.example.com",
        "lsn-test",
        false,
    );

    let mut child = bin()
        .args(["serve", "--config"])
        .arg(&cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut healthy = false;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            break;
        }
        if http_healthz_ok(port) {
            healthy = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let killed = child.kill();
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(healthy, "serve never became healthy; stderr={err}");
    assert!(killed.is_ok(), "failed to kill serve child: {killed:?}");
    assert!(err.contains("auto ssl disabled"), "stderr={err}");
}
