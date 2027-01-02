use std::path::Path;
use std::time::Duration;
use tessera_config::*;

// ---------------------------------------------------------------------------
// Application config
// ---------------------------------------------------------------------------

#[test]
fn app_defaults_and_parse_override() {
    let base = Path::new("/tmp/tessera");
    let cfg = default_app_config(base);
    assert_eq!(cfg.server.listen, "0.0.0.0:8080".parse().unwrap());
    assert_eq!(cfg.sites.root, base.join("sites"));
    assert_eq!(cfg.server.data_dir, base.join("data"));
    assert_eq!(cfg.server.base_url, None);
    assert!(!cfg.server.trust_proxy);
    assert_eq!(cfg.acme.email, None);
    assert_eq!(cfg.acme.directory, None);

    let cfg = parse_app_config(
        "[server]\nlisten = \"127.0.0.1:9000\"\nbase_url = \"https://Example.com/\"\n\
         [sites]\nroot = \"www\"\n[acme]\nemail = \"a@b.c\"\n",
        base,
    )
    .unwrap();
    assert_eq!(cfg.server.listen, "127.0.0.1:9000".parse().unwrap());
    assert_eq!(cfg.server.base_url.as_deref(), Some("https://example.com"));
    assert_eq!(cfg.sites.root, base.join("www"));
    assert_eq!(cfg.acme.email.as_deref(), Some("a@b.c"));
    assert!(parse_app_config("[server]\nunknown = 1\n", base).is_err());
}

#[test]
fn app_parse_empty_and_full_config() {
    let base = Path::new("/tmp/tessera");
    let cfg = parse_app_config("", base).unwrap();
    assert_eq!(cfg, default_app_config(base));

    let cfg = parse_app_config(
        r#"
[server]
listen = "127.0.0.1:8081"
base_url = "https://Example.COM:443/base/"
data_dir = "/var/lib/tessera"
trust_proxy = true

[sites]
root = "/srv/sites"

[acme]
email = "  admin@example.com  "
directory = "https://acme.example.com/directory/"
"#,
        base,
    )
    .unwrap();
    assert_eq!(cfg.server.listen, "127.0.0.1:8081".parse().unwrap());
    assert_eq!(
        cfg.server.base_url.as_deref(),
        Some("https://example.com/base")
    );
    assert_eq!(cfg.server.data_dir, Path::new("/var/lib/tessera"));
    assert!(cfg.server.trust_proxy);
    assert_eq!(cfg.sites.root, Path::new("/srv/sites"));
    assert_eq!(cfg.acme.email.as_deref(), Some("admin@example.com"));
    assert_eq!(
        cfg.acme.directory.as_deref(),
        Some("https://acme.example.com/directory")
    );
}

#[test]
fn app_empty_optional_strings_become_none_and_defaults() {
    let base = Path::new("/tmp/tessera");
    let cfg = parse_app_config(
        "[server]\nbase_url = \"\"\ndata_dir = \"\"\n[sites]\nroot = \"\"\n[acme]\nemail = \"\"\ndirectory = \"\"\n",
        base,
    )
    .unwrap();
    assert_eq!(cfg.server.base_url, None);
    assert_eq!(cfg.server.data_dir, base.join("data"));
    assert_eq!(cfg.sites.root, base.join("sites"));
    assert_eq!(cfg.acme.email, None);
    assert_eq!(cfg.acme.directory, None);
}

#[test]
fn app_validation_errors_include_field_paths() {
    let base = Path::new("/tmp/tessera");

    let err = parse_app_config("[server]\nlisten = \"not-an-addr\"\n", base).unwrap_err();
    assert!(err.to_string().contains("server.listen"), "{err}");

    let err = parse_app_config("[server]\nlisten = \"\"\n", base).unwrap_err();
    assert!(err.to_string().contains("server.listen"), "{err}");

    let err = parse_app_config("[server]\nbase_url = \"ftp://example.com\"\n", base).unwrap_err();
    assert!(err.to_string().contains("server.base_url"), "{err}");

    let err =
        parse_app_config("[server]\nbase_url = \"https://u:p@example.com\"\n", base).unwrap_err();
    assert!(err.to_string().contains("server.base_url"), "{err}");

    let err =
        parse_app_config("[server]\nbase_url = \"https://example.com/?q=1\"\n", base).unwrap_err();
    assert!(err.to_string().contains("server.base_url"), "{err}");

    let err = parse_app_config("[server]\ntrust_proxy = \"yes\"\n", base).unwrap_err();
    assert!(!err.to_string().is_empty());

    let err = parse_app_config("[acme]\ndirectory = \"not-a-url\"\n", base).unwrap_err();
    assert!(err.to_string().contains("acme.directory"), "{err}");

    let err = parse_app_config("[other]\nx = 1\n", base).unwrap_err();
    assert!(!err.to_string().is_empty());
}

#[test]
fn load_app_config_uses_parent_as_base_dir() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        "[sites]\nroot = \"www\"\n[server]\ndata_dir = \"state\"\n",
    )
    .unwrap();
    let cfg = load_app_config(&path).unwrap();
    assert_eq!(cfg.sites.root, dir.path().join("www"));
    assert_eq!(cfg.server.data_dir, dir.path().join("state"));

    let missing = dir.path().join("missing.toml");
    assert!(load_app_config(&missing).is_err());
}

// ---------------------------------------------------------------------------
// Duration parsing
// ---------------------------------------------------------------------------

#[test]
fn duration_parsing() {
    assert_eq!(parse_duration("2s").unwrap(), Duration::from_secs(2));
    assert_eq!(parse_duration("1m30s").unwrap(), Duration::from_secs(90));
    assert_eq!(parse_duration("10ms").unwrap(), Duration::from_millis(10));
    assert_eq!(parse_duration("10m").unwrap(), Duration::from_secs(600));
    assert_eq!(
        parse_duration("1m30s500ms").unwrap(),
        Duration::from_millis(90_500)
    );
    assert!(parse_duration("1h").is_err());
    assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));

    assert!(parse_duration("5ms").is_err());
    assert!(parse_duration("11m").is_err());
    assert!(parse_duration("abc").is_err());
    assert!(parse_duration("").is_err());
    assert!(parse_duration("0").is_err());
    assert!(parse_duration("-1s").is_err());
    assert!(parse_duration("1x").is_err());
    assert!(parse_duration("1").is_err());
}

// ---------------------------------------------------------------------------
// Site entry detection
// ---------------------------------------------------------------------------

#[test]
fn site_requires_exactly_one_entry_and_derives_id_from_dir_name() {
    let dir = tempfile::tempdir().unwrap();
    assert!(detect_site_entry(dir.path()).is_err());
    std::fs::write(dir.path().join("index.js"), "").unwrap();
    assert_eq!(detect_site_entry(dir.path()).unwrap(), SiteEntryKind::Js);
    std::fs::write(dir.path().join("index.wasm"), b"\0asm").unwrap();
    assert!(detect_site_entry(dir.path()).is_err());

    let source = "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n";
    let cfg = parse_site_config("demo", source, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.id, "demo");
    assert!(parse_site_config("Demo", source, SiteEntryKind::Js).is_err());
    assert!(parse_site_config("", source, SiteEntryKind::Js).is_err());

    let with_id = "id = \"demo\"\nbase_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n";
    let err = parse_site_config("demo", with_id, SiteEntryKind::Js).unwrap_err();
    assert!(err.to_string().contains("id"), "{err}");
}

#[test]
fn detect_site_entry_only_counts_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("index.js")).unwrap();
    assert!(detect_site_entry(dir.path()).is_err());
    std::fs::remove_dir(dir.path().join("index.js")).unwrap();
    std::fs::write(dir.path().join("index.wasm"), b"\0asm").unwrap();
    assert_eq!(detect_site_entry(dir.path()).unwrap(), SiteEntryKind::Wasm);
}

// ---------------------------------------------------------------------------
// Site config
// ---------------------------------------------------------------------------

#[test]
fn flat_site_config_parses_wasm_settings_and_flattening() {
    let dir = tempfile::tempdir().unwrap();
    let site_dir = dir.path().join("demo");
    std::fs::create_dir(&site_dir).unwrap();
    std::fs::write(site_dir.join("index.wasm"), b"\0asm").unwrap();
    std::fs::write(
        site_dir.join("site.toml"),
        r#"
base_url = "https://demo.example.com"
runtime_timeout = "1500ms"
[settings]
apiBase = "https://api.example.com"
nested = { host = "db", port = 5432 }
[[domains]]
host = "demo.example.com"
certificate = "web"
[certificates.web]
zone = "example.com"
[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"
[certificates.web.deploy]
driver = "local"
[wasm]
max_memory_bytes = 1048576
[wasm.env]
APP_ENV = "prod"
[wasm.fs]
mounts = [
  { guest = "/public", path = "site:public", writable = false },
  { guest = "/data", path = "data:cache", writable = true },
]
[databases.main]
driver = "sqlite"
dsn = "file:data/app.db"
"#,
    )
    .unwrap();
    let loaded = load_site_config(&site_dir).unwrap();
    assert_eq!(loaded.entry, SiteEntryKind::Wasm);
    assert_eq!(loaded.dir, site_dir);
    assert_eq!(loaded.config.id, "demo");
    assert_eq!(
        loaded.config.runtime_timeout,
        std::time::Duration::from_millis(1500)
    );
    assert_eq!(loaded.config.wasm.as_ref().unwrap().mounts.len(), 2);
    let flat = flatten_settings(&loaded.config.settings);
    assert_eq!(
        flat.get("apiBase").map(String::as_str),
        Some("https://api.example.com")
    );
    assert_eq!(flat.get("nested.host").map(String::as_str), Some("db"));
    assert_eq!(flat.get("nested.port").map(String::as_str), Some("5432"));
}

#[test]
fn wasm_tables_rejected_on_js_site_and_duration_limits_enforced() {
    let src = "base_url = \"http://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n[wasm.env]\nA = \"b\"\n";
    assert!(parse_site_config("demo", src, SiteEntryKind::Js).is_err());
    assert!(parse_duration("2s").unwrap() == std::time::Duration::from_secs(2));
    assert!(parse_duration("1m30s").unwrap() == std::time::Duration::from_secs(90));
    assert!(parse_duration("5ms").is_err());
    assert!(parse_duration("11m").is_err());
    assert!(parse_duration("abc").is_err());
}

#[test]
fn sanitized_errors_hide_toml_and_url_secrets_and_expose_safe_reasons() {
    // TOML/serde type-mismatch messages can echo offending values; sanitized
    // output and Display must only expose a safe category/position.
    let mismatched = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n[databases.main]\ndriver = \"postgres\"\ndsn = \"postgres://u:OTHER@db/app\"\nread_dsns = \"postgres://user:S3CR3T@db/app\"\n";
    let err = parse_site_config("demo", mismatched, SiteEntryKind::Js).unwrap_err();
    let sanitized = err.sanitized();
    assert!(sanitized.contains("TOML"), "{sanitized}");
    assert!(!sanitized.contains("S3CR3T"), "{sanitized}");
    assert!(!sanitized.contains("postgres://"), "{sanitized}");
    assert!(!err.to_string().contains("S3CR3T"), "{err}");

    let app_mismatch = "[[server]]\nlisten = \"https://user:S3CR3T@example.com\"\n";
    let err = parse_app_config(app_mismatch, Path::new("/tmp/tessera")).unwrap_err();
    let sanitized = err.sanitized();
    assert!(
        matches!(err, ConfigError::Toml(_)),
        "expected Toml variant: {err:?}"
    );
    assert!(sanitized.contains("TOML"), "{sanitized}");
    assert!(!sanitized.contains("S3CR3T"), "{sanitized}");

    // Invalid errors keep their safe reason (field path + explanation) while
    // never echoing URL userinfo.
    let err = parse_app_config(
        "[server]\nbase_url = \"https://user:S3CR3T@example.com\"\n",
        Path::new("/tmp/tessera"),
    )
    .unwrap_err();
    let sanitized = err.sanitized();
    assert!(sanitized.contains("server.base_url"), "{sanitized}");
    assert!(sanitized.contains("用户信息"), "{sanitized}");
    assert!(!sanitized.contains("S3CR3T"), "{sanitized}");
    assert!(!sanitized.contains("user"), "{sanitized}");

    // Legacy format hint is preserved in sanitized output for CLI/host logs.
    let err = parse_site_config(
        "demo",
        "[site]\nid = \"demo\"\nbase_url = \"http://x.example.com\"\n[[site.domains]]\nhost = \"x.example.com\"\n",
        SiteEntryKind::Js,
    )
    .unwrap_err();
    let sanitized = err.sanitized();
    assert!(sanitized.contains("[site]"), "{sanitized}");
    assert!(sanitized.contains("扁平格式"), "{sanitized}");
}

#[test]
fn site_basic_fields_validation_and_normalization() {
    let source = r#"
base_url = "https://Demo.Example.com/"
default = true
[[domains]]
host = "Demo.Example.com."
"#;
    let cfg = parse_site_config("demo", source, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.id, "demo");
    assert_eq!(cfg.base_url, "https://demo.example.com");
    assert!(cfg.default);
    assert_eq!(cfg.runtime_timeout, Duration::from_secs(2));
    assert_eq!(cfg.domains.len(), 1);
    assert_eq!(cfg.domains[0].host, "demo.example.com");
    assert_eq!(cfg.domains[0].certificate, None);
    assert!(cfg.settings.is_empty());
    assert!(cfg.certificates.is_empty());
    assert!(cfg.databases.is_empty());
    assert!(cfg.wasm.is_none());

    // Missing base_url / domains.
    assert!(
        parse_site_config(
            "demo",
            "[[domains]]\nhost = \"x.example.com\"\n",
            SiteEntryKind::Js
        )
        .is_err()
    );
    assert!(
        parse_site_config(
            "demo",
            "base_url = \"http://x.example.com\"\n",
            SiteEntryKind::Js
        )
        .is_err()
    );

    // Top-level id is no longer allowed; id always comes from the directory name.
    for id in ["demo", "other", "Demo"] {
        let src = format!(
            "id = \"{id}\"\nbase_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n"
        );
        let err = parse_site_config("demo", &src, SiteEntryKind::Js).unwrap_err();
        assert!(err.to_string().contains("id"), "id={id}: {err}");
    }

    // Old nested [site] format is rejected with a useful hint.
    let err = parse_site_config(
        "demo",
        "[site]\nid = \"demo\"\nbase_url = \"http://x.example.com\"\n[[site.domains]]\nhost = \"x.example.com\"\n",
        SiteEntryKind::Js,
    )
    .unwrap_err();
    assert!(err.to_string().contains("site"), "{err}");

    // Legacy [database] is rejected.
    assert!(parse_site_config(
        "demo",
        "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n[database]\ndriver = \"sqlite\"\ndsn = \"x\"\n",
        SiteEntryKind::Js
    )
    .is_err());

    // Unknown fields rejected.
    for bad in [
        "unknown = 1\n",
        "[[domains]]\nhost = \"x.example.com\"\nextra = 1\n",
    ] {
        let src = if bad.starts_with("unknown") {
            format!(
                "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n{bad}"
            )
        } else {
            format!("base_url = \"http://x.example.com\"\n{bad}")
        };
        assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    }
}

#[test]
fn site_base_url_and_domain_rules() {
    let base = "base_url = \"{}\"\n[[domains]]\nhost = \"{}\"\n";
    for (url, host) in [
        ("ftp://x.example.com", "x.example.com"),
        ("http://x.example.com/path?q=1", "x.example.com"),
        ("http://x.example.com/path#frag", "x.example.com"),
        ("http://u:p@x.example.com", "x.example.com"),
        ("http://other.example.com", "x.example.com"),
        ("http://192.168.1.1", "192.168.1.1"),
    ] {
        let src = base.replace("{}", url).replacen("{}", host, 1);
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "base_url {url} should be rejected"
        );
    }
    for bad_host in [
        "192.168.1.1",
        "x.example.com:8080",
        "https://x.example.com",
        "x example.com",
        "localhost",
        "-bad.example.com",
        "bad-.example.com",
        "bad_host.example.com",
    ] {
        let src =
            format!("base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"{bad_host}\"\n");
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "host {bad_host} should be rejected"
        );
    }
    // Duplicate host.
    let dup = "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n[[domains]]\nhost = \"X.example.com.\"\n";
    assert!(parse_site_config("demo", dup, SiteEntryKind::Js).is_err());
    // Non-empty certificate reference must exist.
    let missing_cert = "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\ncertificate = \"nope\"\n";
    assert!(parse_site_config("demo", missing_cert, SiteEntryKind::Js).is_err());
    // Empty certificate reference is rejected.
    let empty_cert = "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\ncertificate = \"\"\n";
    assert!(parse_site_config("demo", empty_cert, SiteEntryKind::Js).is_err());
}

#[test]
fn site_domains_allow_single_label_wildcards() {
    let valid = r#"
base_url = "https://s.example.com"
[[domains]]
host = "s.example.com"
[[domains]]
host = "*.example.com"
"#;
    let cfg = parse_site_config("demo", valid, SiteEntryKind::Js).unwrap();
    let hosts: Vec<&str> = cfg.domains.iter().map(|d| d.host.as_str()).collect();
    assert_eq!(hosts, vec!["s.example.com", "*.example.com"]);

    // Wildcard alone covers a single-label base_url host.
    let wildcard_only = r#"
base_url = "https://s.example.com"
[[domains]]
host = "*.example.com"
"#;
    assert!(parse_site_config("demo", wildcard_only, SiteEntryKind::Js).is_ok());

    // Wildcard does not cover the root domain.
    let root = r#"
base_url = "https://example.com"
[[domains]]
host = "*.example.com"
"#;
    assert!(parse_site_config("demo", root, SiteEntryKind::Js).is_err());

    // Wildcard does not cover a multi-label host.
    let deep = r#"
base_url = "https://a.b.example.com"
[[domains]]
host = "*.example.com"
"#;
    assert!(parse_site_config("demo", deep, SiteEntryKind::Js).is_err());

    // Root + wildcard may coexist.
    let both = r#"
base_url = "https://example.com"
[[domains]]
host = "example.com"
[[domains]]
host = "*.example.com"
"#;
    let cfg = parse_site_config("demo", both, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.domains.len(), 2);

    // Malformed wildcard hosts are rejected.
    for bad_host in [
        "*foo.com",
        "a.*.com",
        "*.*.example.com",
        "*.",
        "*.127.0.0.1",
        "*.example.com:80",
        "*.example.com/path",
    ] {
        let src = format!(
            "base_url = \"https://s.example.com\"\n[[domains]]\nhost = \"s.example.com\"\n[[domains]]\nhost = \"{bad_host}\"\n"
        );
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "host {bad_host} should be rejected"
        );
    }

    // Duplicate wildcard (case/trailing-dot normalized) is rejected.
    let dup = "base_url = \"https://s.example.com\"\n[[domains]]\nhost = \"*.example.com\"\n[[domains]]\nhost = \"*.EXAMPLE.com.\"\n";
    assert!(parse_site_config("demo", dup, SiteEntryKind::Js).is_err());
}

#[test]
fn site_domain_path_defaults_and_validation() {
    // Missing path defaults to "/".
    let src = "base_url = \"https://example.com\"\n[[domains]]\nhost = \"example.com\"\n";
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.domains[0].path, "/");

    // Path is trimmed; nested paths are allowed.
    let src = "base_url = \"https://example.com/inkos\"\n[[domains]]\nhost = \"example.com\"\npath = ' /inkos '\n";
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.domains[0].path, "/inkos");

    let src = "base_url = \"https://example.com/a/b\"\n[[domains]]\nhost = \"example.com\"\npath = '/a/b'\n";
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.domains[0].path, "/a/b");

    // Invalid paths report domains[i].path.
    for bad in [
        "",
        "inkos",
        "/inkos/",
        " /inkos/ ",
        "//a",
        "/a//b",
        "/.",
        "/a/../b",
        "/a?b",
        "/a#b",
        "/a*",
        "/a b",
        "\\a",
    ] {
        let src = format!(
            "base_url = \"https://example.com\"\n[[domains]]\nhost = \"example.com\"\npath = '{bad}'\n"
        );
        let err = parse_site_config("demo", &src, SiteEntryKind::Js).unwrap_err();
        assert!(
            err.to_string().contains("domains[0].path"),
            "path {bad:?}: {err}"
        );
    }

    // Duplicate (host, path) in one site is rejected; same host with different path is allowed.
    let dup = "base_url = \"https://example.com/a\"\n[[domains]]\nhost = \"example.com\"\npath = \"/a\"\n[[domains]]\nhost = \"example.com\"\npath = \"/a\"\n";
    assert!(parse_site_config("demo", dup, SiteEntryKind::Js).is_err());

    let same_host_diff_path = r#"
base_url = "https://example.com/a"
[[domains]]
host = "example.com"
path = "/"
[[domains]]
host = "example.com"
path = "/a"
"#;
    let cfg = parse_site_config("demo", same_host_diff_path, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.domains.len(), 2);
    assert_eq!(cfg.domains[0].path, "/");
    assert_eq!(cfg.domains[1].path, "/a");

    // base_url host + path must match a domain entry.
    let matching = "base_url = \"https://example.com/inkos\"\n[[domains]]\nhost = \"example.com\"\npath = \"/inkos\"\n";
    assert!(parse_site_config("demo", matching, SiteEntryKind::Js).is_ok());

    let mismatched = "base_url = \"https://example.com/other\"\n[[domains]]\nhost = \"example.com\"\npath = \"/inkos\"\n";
    let err = parse_site_config("demo", mismatched, SiteEntryKind::Js).unwrap_err();
    assert!(err.to_string().contains("base_url"), "{err}");

    let root =
        "base_url = \"https://example.com\"\n[[domains]]\nhost = \"example.com\"\npath = \"/\"\n";
    assert!(parse_site_config("demo", root, SiteEntryKind::Js).is_ok());

    let wildcard = "base_url = \"https://wild.example.com/a\"\n[[domains]]\nhost = \"*.example.com\"\npath = \"/a\"\n";
    assert!(parse_site_config("demo", wildcard, SiteEntryKind::Js).is_ok());
}

#[test]
fn site_certificate_domains_ignore_path() {
    let src = r#"
base_url = "https://example.com/admin"
[[domains]]
host = "example.com"
path = "/admin"
certificate = "main"

[certificates.main]
zone = "example.com"
[certificates.main.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"
[certificates.main.deploy]
driver = "local"
"#;
    let cfg = parse_site_config("site", src, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.domains.len(), 1);
    assert_eq!(cfg.domains[0].host, "example.com");
    assert_eq!(cfg.domains[0].path, "/admin");
    assert_eq!(cfg.domains[0].certificate.as_deref(), Some("main"));
    let cert = &cfg.certificates["main"];
    assert!(cert.extra_domains.is_empty());
    assert_eq!(cert.challenge.method(), "dns-01");
}

#[test]
fn wasm_schedule_interval_validation() {
    let base =
        "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n";

    let cfg = parse_site_config("demo", base, SiteEntryKind::Wasm).unwrap();
    assert_eq!(cfg.wasm.unwrap().schedule_interval, None);
    assert_eq!(WasmConfig::default().schedule_interval, None);

    for (value, expected) in [
        ("60s", Duration::from_secs(60)),
        ("100ms", Duration::from_millis(100)),
        ("1h", Duration::from_secs(3600)),
    ] {
        let src = format!("{base}[wasm]\nschedule_interval = \"{value}\"\n");
        let wasm = parse_site_config("demo", &src, SiteEntryKind::Wasm)
            .unwrap()
            .wasm
            .unwrap();
        assert_eq!(wasm.schedule_interval, Some(expected), "value {value}");
    }

    for bad in ["0", "50ms", "3601s", "2h", "abc", "60", ""] {
        let src = format!("{base}[wasm]\nschedule_interval = \"{bad}\"\n");
        let err = parse_site_config("demo", &src, SiteEntryKind::Wasm).unwrap_err();
        assert!(
            err.to_string().contains("wasm.schedule_interval"),
            "value {bad:?}: {err}"
        );
    }

    // [wasm] remains wasm-only.
    let js = format!("{base}[wasm]\nschedule_interval = \"60s\"\n");
    assert!(parse_site_config("demo", &js, SiteEntryKind::Js).is_err());
}

#[test]
fn wasm_workers_validation() {
    let base =
        "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n";

    let cfg = parse_site_config("demo", base, SiteEntryKind::Wasm).unwrap();
    assert_eq!(cfg.wasm.unwrap().workers, 1);
    assert_eq!(WasmConfig::default().workers, 1);

    for value in [1usize, 2, 32] {
        let src = format!("{base}[wasm]\nworkers = {value}\n");
        let wasm = parse_site_config("demo", &src, SiteEntryKind::Wasm)
            .unwrap()
            .wasm
            .unwrap();
        assert_eq!(wasm.workers, value);
    }

    for bad in ["0", "-1", "33", "100"] {
        let src = format!("{base}[wasm]\nworkers = {bad}\n");
        let err = parse_site_config("demo", &src, SiteEntryKind::Wasm).unwrap_err();
        assert!(err.to_string().contains("wasm.workers"), "{bad}: {err}");
    }
    for bad in ["\"four\"", "true"] {
        let src = format!("{base}[wasm]\nworkers = {bad}\n");
        assert!(parse_site_config("demo", &src, SiteEntryKind::Wasm).is_err());
    }

    let js = format!("{base}[wasm]\nworkers = 2\n");
    assert!(parse_site_config("demo", &js, SiteEntryKind::Js).is_err());
}

#[test]
fn wasm_shared_kv_config_validation() {
    let base =
        "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n";

    let cfg = parse_site_config("demo", base, SiteEntryKind::Wasm).unwrap();
    assert_eq!(cfg.wasm.unwrap().shared_kv, None);
    assert_eq!(WasmConfig::default().shared_kv, None);

    let src = format!(
        "{base}[wasm.shared_kv]\nmax_entries = 100\nmax_bytes = 4096\n\
eviction = \"lru\"\ndefault_ttl = \"5m\"\nmax_key_bytes = 128\nmax_value_bytes = 1024\n"
    );
    let wasm = parse_site_config("demo", &src, SiteEntryKind::Wasm)
        .unwrap()
        .wasm
        .unwrap();
    assert_eq!(
        wasm.shared_kv,
        Some(SharedKvConfig {
            max_entries: Some(100),
            max_bytes: Some(4096),
            eviction: SharedKvEvictionPolicy::Lru,
            default_ttl: Some(Duration::from_secs(300)),
            max_key_bytes: Some(128),
            max_value_bytes: Some(1024),
        })
    );

    for (table, field) in [
        ("max_entries = 0", "wasm.shared_kv.max_entries"),
        ("max_entries = -1", "wasm.shared_kv.max_entries"),
        ("max_bytes = 0", "wasm.shared_kv.max_bytes"),
        ("max_key_bytes = 0", "wasm.shared_kv.max_key_bytes"),
        ("max_value_bytes = 0", "wasm.shared_kv.max_value_bytes"),
        ("eviction = \"random\"", "wasm.shared_kv.eviction"),
        ("default_ttl = \"0\"", "wasm.shared_kv.default_ttl"),
        ("default_ttl = \"abc\"", "wasm.shared_kv.default_ttl"),
        ("default_ttl = \"4000d\"", "wasm.shared_kv.default_ttl"),
    ] {
        let src = format!("{base}[wasm.shared_kv]\n{table}\n");
        let err = parse_site_config("demo", &src, SiteEntryKind::Wasm).unwrap_err();
        assert!(
            err.to_string().contains(field),
            "{table}: expected field {field}, got {err}"
        );
    }

    let unknown = format!("{base}[wasm.shared_kv]\nunknown = 1\n");
    assert!(parse_site_config("demo", &unknown, SiteEntryKind::Wasm).is_err());

    let js = format!("{base}[wasm.shared_kv]\nmax_entries = 10\n");
    assert!(parse_site_config("demo", &js, SiteEntryKind::Js).is_err());
}

#[test]
fn site_runtime_timeout_validation() {
    let ok = "base_url = \"http://x.example.com\"\nruntime_timeout = \"500ms\"\n[[domains]]\nhost = \"x.example.com\"\n";
    assert_eq!(
        parse_site_config("demo", ok, SiteEntryKind::Js)
            .unwrap()
            .runtime_timeout,
        Duration::from_millis(500)
    );
    for bad in ["5ms", "11m", "abc", "0", ""] {
        let src = format!(
            "base_url = \"http://x.example.com\"\nruntime_timeout = \"{bad}\"\n[[domains]]\nhost = \"x.example.com\"\n"
        );
        let err = parse_site_config("demo", &src, SiteEntryKind::Js).unwrap_err();
        assert!(err.to_string().contains("runtime_timeout"), "{err}");
    }
    let wrong_type = "base_url = \"http://x.example.com\"\nruntime_timeout = 2\n[[domains]]\nhost = \"x.example.com\"\n";
    assert!(parse_site_config("demo", wrong_type, SiteEntryKind::Js).is_err());
}

#[test]
fn site_certificates_parse_and_validate() {
    let valid = r#"
base_url = "https://demo.example.com"
[[domains]]
host = "demo.example.com"
certificate = "web"
[[domains]]
host = "www.demo.example.com"
certificate = "web"

[certificates.web]
zone = "Example.com."
extra_domains = ["*.demo.example.com", "static.demo.example.com"]

[certificates.web.dns]
type = "aliyun"
access_key_id = " id "
access_key_secret = "secret"
endpoint = "https://ALIDNS.Example.com/api/"
ttl = 120

[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = " lsn-1 "
region = ""
default = true
access_key_id = "ak"
access_key_secret = "sk"

[certificates.edge]
zone = "edge.example.com"

[certificates.edge.dns]
type = "dnspod"
secret_id = "sid"
secret_key = "skey"

[certificates.edge.deploy]
driver = "local"
"#;
    // edge is not bound to any domain -> invalid.
    assert!(parse_site_config("demo", valid, SiteEntryKind::Wasm).is_err());

    let mut with_edge_domain = valid.to_string();
    with_edge_domain.push_str("[[domains]]\nhost = \"edge.example.com\"\ncertificate = \"edge\"\n");
    let cfg = parse_site_config("demo", &with_edge_domain, SiteEntryKind::Wasm).unwrap();
    let web = &cfg.certificates["web"];
    let CertificateChallenge::Dns01 { zone, dns } = &web.challenge else {
        panic!("expected dns-01 challenge");
    };
    assert_eq!(zone, "example.com");
    assert_eq!(
        web.extra_domains,
        vec!["*.demo.example.com", "static.demo.example.com"]
    );
    assert_eq!(dns.provider, "aliyun");
    assert_eq!(dns.access_key_id, "id");
    assert_eq!(dns.access_key_secret, "secret");
    assert_eq!(
        dns.endpoint.as_deref(),
        Some("https://alidns.example.com/api")
    );
    assert_eq!(dns.ttl, 120);
    match &web.deploy {
        DeployConfig::AliyunAlb {
            listener_id,
            region,
            default,
            access_key_id,
            access_key_secret,
        } => {
            assert_eq!(listener_id, "lsn-1");
            assert_eq!(region, "cn-hangzhou");
            assert!(*default);
            assert_eq!(access_key_id, "ak");
            assert_eq!(access_key_secret, "sk");
        }
        DeployConfig::Local => panic!("expected aliyun-alb"),
    }
    let edge = &cfg.certificates["edge"];
    let CertificateChallenge::Dns01 { zone, dns } = &edge.challenge else {
        panic!("expected dns-01 challenge");
    };
    assert_eq!(zone, "edge.example.com");
    assert_eq!(dns.provider, "dnspod");
    assert_eq!(dns.secret_id, "sid");
    assert_eq!(dns.secret_key, "skey");
    assert_eq!(dns.endpoint, None);
    assert_eq!(dns.ttl, 600);
    assert_eq!(edge.deploy, DeployConfig::Local);
    assert_eq!(cfg.domains.len(), 3);
}

#[test]
fn site_certificate_debug_redacts_credentials() {
    let src = r#"
base_url = "https://demo.example.com"
[[domains]]
host = "demo.example.com"
certificate = "web"
[[domains]]
host = "edge.example.com"
certificate = "edge"

[certificates.web]
zone = "example.com"
[certificates.web.dns]
type = "aliyun"
access_key_id = "AKID_TEST_SECRET"
access_key_secret = "AKSECRET_TEST_SECRET"
endpoint = "https://alidns.example.com/api"
ttl = 120
[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = "lsn-test-1"
region = "cn-beijing"
default = true
access_key_id = "ALB_AKID_TEST_SECRET"
access_key_secret = "ALB_AKSECRET_TEST_SECRET"

[certificates.edge]
zone = "edge.example.com"
[certificates.edge.dns]
type = "dnspod"
secret_id = "DNSPOD_SECRET_ID_TEST"
secret_key = "DNS_SECRET_KEY_TEST"
[certificates.edge.deploy]
driver = "local"
"#;
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    let web = &cfg.certificates["web"];
    let edge = &cfg.certificates["edge"];
    let CertificateChallenge::Dns01 { dns: web_dns, .. } = &web.challenge else {
        panic!("expected dns-01 challenge");
    };
    let CertificateChallenge::Dns01 { dns: edge_dns, .. } = &edge.challenge else {
        panic!("expected dns-01 challenge");
    };

    let debug_outputs = [
        format!("{:?}", web_dns),
        format!("{:?}", web.deploy),
        format!("{:?}", edge_dns),
        format!("{:?}", edge.deploy),
        format!("{:?}", web),
        format!("{:?}", cfg),
    ];
    for output in &debug_outputs {
        for secret in [
            "AKID_TEST_SECRET",
            "AKSECRET_TEST_SECRET",
            "ALB_AKID_TEST_SECRET",
            "ALB_AKSECRET_TEST_SECRET",
            "DNSPOD_SECRET_ID_TEST",
            "DNS_SECRET_KEY_TEST",
        ] {
            assert!(!output.contains(secret), "leaked {secret} in {output}");
        }
        if output != "Local" {
            assert!(output.contains("<redacted>"), "missing marker in {output}");
        }
    }

    let web_debug = format!("{:?}", web);
    assert!(web_debug.contains("aliyun"), "{web_debug}");
    assert!(
        web_debug.contains("https://alidns.example.com/api"),
        "{web_debug}"
    );
    assert!(web_debug.contains("lsn-test-1"), "{web_debug}");
    assert!(web_debug.contains("cn-beijing"), "{web_debug}");
    assert!(format!("{:?}", edge_dns).contains("dnspod"));
    assert_eq!(format!("{:?}", edge.deploy), "Local");
}

#[test]
fn site_certificate_http01_parses_without_zone_or_dns() {
    let src = r#"
base_url = "https://demo.example.com"
[[domains]]
host = "demo.example.com"
certificate = "web"
[[domains]]
host = "www.demo.example.com"
certificate = "web"
[certificates.web]
challenge = " HTTP-01 "
extra_domains = ["static.demo.example.com"]
[certificates.web.deploy]
driver = "local"
"#;
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    let web = &cfg.certificates["web"];
    assert_eq!(web.challenge, CertificateChallenge::Http01);
    assert_eq!(web.challenge.method(), "http-01");
    assert_eq!(web.extra_domains, vec!["static.demo.example.com"]);
    assert_eq!(web.deploy, DeployConfig::Local);
}

#[test]
fn site_certificate_dns01_default_and_explicit() {
    for text in ["", "challenge = \" DNS-01 \"\n"] {
        let src = format!(
            "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n[certificates.web]\n{text}zone = \"example.com\"\n[certificates.web.dns]\ntype = \"aliyun\"\naccess_key_id = \"id\"\naccess_key_secret = \"secret\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
        );
        let cfg = parse_site_config("demo", &src, SiteEntryKind::Js).unwrap();
        assert_eq!(cfg.certificates["web"].challenge.method(), "dns-01");
        assert!(matches!(
            cfg.certificates["web"].challenge,
            CertificateChallenge::Dns01 { .. }
        ));
    }
}

#[test]
fn site_certificate_http01_rejects_zone_dns_and_wildcards() {
    let header = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n";
    let zone_case = format!(
        "{header}[certificates.web]\nchallenge = \"http-01\"\nzone = \"example.com\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &zone_case, SiteEntryKind::Js).unwrap_err();
    assert!(err.to_string().contains("HTTP-01 不需要 zone"), "{err}");

    let dns_case = format!(
        "{header}[certificates.web]\nchallenge = \"http-01\"\n[certificates.web.dns]\ntype = \"aliyun\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &dns_case, SiteEntryKind::Js).unwrap_err();
    assert!(err.to_string().contains("HTTP-01 不需要 dns 配置"), "{err}");

    let wildcard_bound = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n[[domains]]\nhost = \"*.demo.example.com\"\ncertificate = \"web\"\n[certificates.web]\nchallenge = \"http-01\"\n[certificates.web.deploy]\ndriver = \"local\"\n";
    let err = parse_site_config("demo", wildcard_bound, SiteEntryKind::Js).unwrap_err();
    assert!(
        err.to_string()
            .contains("HTTP-01 不支持通配符域名 *.demo.example.com"),
        "{err}"
    );

    let wildcard_extra = format!(
        "{header}[certificates.web]\nchallenge = \"http-01\"\nextra_domains = [\"*.demo.example.com\"]\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &wildcard_extra, SiteEntryKind::Js).unwrap_err();
    assert!(
        err.to_string()
            .contains("HTTP-01 不支持通配符域名 *.demo.example.com"),
        "{err}"
    );
}

#[test]
fn app_https_listen_defaults_parses_and_validates() {
    let base = Path::new("/tmp/tessera");
    assert_eq!(default_app_config(base).server.https_listen, None);
    let cfg = parse_app_config("[server]\nhttps_listen = \"0.0.0.0:443\"\n", base).unwrap();
    assert_eq!(
        cfg.server.https_listen,
        Some("0.0.0.0:443".parse().unwrap())
    );
    for empty in ["", "   "] {
        let src = format!("[server]\nhttps_listen = \"{empty}\"\n");
        let cfg = parse_app_config(&src, base).unwrap();
        assert_eq!(cfg.server.https_listen, None);
    }
    let err = parse_app_config("[server]\nhttps_listen = \"bad\"\n", base).unwrap_err();
    assert!(err.to_string().contains("server.https_listen"), "{err}");
    let err = parse_app_config(
        "[server]\nlisten = \"127.0.0.1:8443\"\nhttps_listen = \"127.0.0.1:8443\"\n",
        base,
    )
    .unwrap_err();
    assert!(err.to_string().contains("server.https_listen"), "{err}");
    assert!(err.to_string().contains("server.listen"), "{err}");
}

#[test]
fn site_certificate_tls_alpn01_parses_and_validates() {
    let src = r#"
base_url = "https://demo.example.com"
[[domains]]
host = "demo.example.com"
certificate = "web"
[[domains]]
host = "www.demo.example.com"
certificate = "web"
[certificates.web]
challenge = " TLS-ALPN-01 "
extra_domains = ["static.demo.example.com"]
[certificates.web.deploy]
driver = "local"
"#;
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    let web = &cfg.certificates["web"];
    assert_eq!(web.challenge, CertificateChallenge::TlsAlpn01);
    assert_eq!(web.challenge.method(), "tls-alpn-01");
    assert_eq!(web.extra_domains, vec!["static.demo.example.com"]);

    let header = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n";
    let zone_case = format!(
        "{header}[certificates.web]\nchallenge = \"tls-alpn-01\"\nzone = \"example.com\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &zone_case, SiteEntryKind::Js).unwrap_err();
    assert!(err.to_string().contains("TLS-ALPN-01 不需要 zone"), "{err}");
    let dns_case = format!(
        "{header}[certificates.web]\nchallenge = \"tls-alpn-01\"\n[certificates.web.dns]\ntype = \"aliyun\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &dns_case, SiteEntryKind::Js).unwrap_err();
    assert!(
        err.to_string().contains("TLS-ALPN-01 不需要 dns 配置"),
        "{err}"
    );
    let wildcard_bound = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n[[domains]]\nhost = \"*.demo.example.com\"\ncertificate = \"web\"\n[certificates.web]\nchallenge = \"tls-alpn-01\"\n[certificates.web.deploy]\ndriver = \"local\"\n";
    let err = parse_site_config("demo", wildcard_bound, SiteEntryKind::Js).unwrap_err();
    assert!(
        err.to_string()
            .contains("TLS-ALPN-01 不支持通配符域名 *.demo.example.com"),
        "{err}"
    );
    let wildcard_extra = format!(
        "{header}[certificates.web]\nchallenge = \"tls-alpn-01\"\nextra_domains = [\"*.demo.example.com\"]\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &wildcard_extra, SiteEntryKind::Js).unwrap_err();
    assert!(
        err.to_string()
            .contains("TLS-ALPN-01 不支持通配符域名 *.demo.example.com"),
        "{err}"
    );
}

#[test]
fn site_certificate_invalid_challenge_value_is_rejected() {
    let header = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n";
    for bad in ["tls-alpn-02", ""] {
        let src = format!(
            "{header}[certificates.web]\nchallenge = \"{bad}\"\nzone = \"example.com\"\n[certificates.web.dns]\ntype = \"aliyun\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
        );
        let err = parse_site_config("demo", &src, SiteEntryKind::Js).unwrap_err();
        assert!(err.to_string().contains("challenge 无效"), "{bad}: {err}");
    }
}

#[test]
fn site_certificate_validation_errors() {
    let header = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n";
    let valid_dns = "type = \"aliyun\"\naccess_key_id = \"id\"\naccess_key_secret = \"secret\"\n";
    let valid_deploy = "driver = \"local\"\n";

    fn with_cert(header: &str, cert_body: &str, dns_body: &str, deploy_body: &str) -> String {
        format!(
            "{header}\n[certificates.web]\n{cert_body}\n[certificates.web.dns]\n{dns_body}\n[certificates.web.deploy]\n{deploy_body}\n"
        )
    }

    // Invalid cert name.
    let src = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n[certificates.Web]\nzone = \"example.com\"\n[certificates.Web.dns]\ntype = \"aliyun\"\n[certificates.Web.deploy]\ndriver = \"local\"\n";
    assert!(parse_site_config("demo", src, SiteEntryKind::Js).is_err());

    // Wildcard zone and domain outside zone.
    let src = with_cert(
        header,
        "zone = \"*.example.com\"\n",
        valid_dns,
        valid_deploy,
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    let src = with_cert(
        header,
        "zone = \"other.example.com\"\n",
        valid_dns,
        valid_deploy,
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Missing dns / deploy.
    let src = format!(
        "{header}[certificates.web]\nzone = \"example.com\"\n[certificates.web.deploy]\n{valid_deploy}"
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    let src = format!(
        "{header}[certificates.web]\nzone = \"example.com\"\n[certificates.web.dns]\n{valid_dns}"
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Mixed provider fields.
    for dns_body in [
        "type = \"aliyun\"\nsecret_id = \"x\"\n",
        "type = \"dnspod\"\naccess_key_id = \"x\"\n",
        "type = \"aliyun\"\nsecret_key = \"x\"\n",
        "type = \"dnspod\"\naccess_key_secret = \"x\"\n",
    ] {
        let src = with_cert(header, "zone = \"example.com\"\n", dns_body, valid_deploy);
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "should reject mixed dns provider fields:\n{dns_body}"
        );
    }

    // Invalid dns type / endpoint / ttl.
    let src = with_cert(
        header,
        "zone = \"example.com\"\n",
        "type = \"cloudflare\"\n",
        valid_deploy,
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    for ttl in [0, 59, 86401] {
        let dns_body = format!("type = \"aliyun\"\nttl = {ttl}\n");
        let src = with_cert(header, "zone = \"example.com\"\n", &dns_body, valid_deploy);
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "ttl {ttl} should be rejected"
        );
    }
    let src = with_cert(
        header,
        "zone = \"example.com\"\n",
        "type = \"aliyun\"\nendpoint = \"ftp://x\"\n",
        valid_deploy,
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Invalid deploy driver / local with extra fields / aliyun-alb missing listener.
    let src = with_cert(
        header,
        "zone = \"example.com\"\n",
        valid_dns,
        "driver = \"nope\"\n",
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    let src = with_cert(
        header,
        "zone = \"example.com\"\n",
        valid_dns,
        "driver = \"local\"\nlistener_id = \"x\"\n",
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    let src = with_cert(
        header,
        "zone = \"example.com\"\n",
        valid_dns,
        "driver = \"aliyun-alb\"\n",
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Extra domain outside zone / empty extras.
    let src = with_cert(
        header,
        "zone = \"example.com\"\nextra_domains = [\"other.org\"]\n",
        valid_dns,
        valid_deploy,
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    let src = with_cert(
        header,
        "zone = \"example.com\"\nextra_domains = []\n",
        valid_dns,
        valid_deploy,
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Duplicate domain across certificates.
    let src = r#"
base_url = "https://demo.example.com"
[[domains]]
host = "demo.example.com"
certificate = "web"
[[domains]]
host = "two.example.com"
certificate = "two"
[certificates.web]
zone = "example.com"
[certificates.web.dns]
type = "aliyun"
[certificates.web.deploy]
driver = "local"
[certificates.two]
zone = "example.com"
extra_domains = ["demo.example.com"]
[certificates.two.dns]
type = "aliyun"
[certificates.two.deploy]
driver = "local"
"#;
    assert!(parse_site_config("demo", src, SiteEntryKind::Js).is_err());

    // More than 100 SANs.
    let mut extras: Vec<String> = (0..100).map(|i| format!("\"d{i}.example.com\"")).collect();
    extras.push("\"d100.example.com\"".into());
    let cert_body = format!(
        "zone = \"example.com\"\nextra_domains = [{}]\n",
        extras.join(", ")
    );
    let src = with_cert(header, &cert_body, valid_dns, valid_deploy);
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Two default ALB targets on the same listener in one site.
    let src = r#"
base_url = "https://demo.example.com"
[[domains]]
host = "a.example.com"
certificate = "a"
[[domains]]
host = "b.example.com"
certificate = "b"
[certificates.a]
zone = "example.com"
[certificates.a.dns]
type = "aliyun"
[certificates.a.deploy]
driver = "aliyun-alb"
listener_id = "lsn-1"
default = true
[certificates.b]
zone = "example.com"
[certificates.b.dns]
type = "aliyun"
[certificates.b.deploy]
driver = "aliyun-alb"
listener_id = "lsn-1"
default = true
"#;
    assert!(parse_site_config("demo", src, SiteEntryKind::Js).is_err());
}

#[test]
fn site_databases_defaults_names_and_validation() {
    let base =
        "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n";

    let single =
        format!("{base}[databases.main]\ndriver = \"sqlite\"\ndsn = \" file:data/app.db \"\n");
    let cfg = parse_site_config("demo", &single, SiteEntryKind::Js).unwrap();
    let db = &cfg.databases["main"];
    assert_eq!(db.driver, "sqlite");
    assert_eq!(db.dsn, "file:data/app.db");
    assert!(db.read_dsns.is_empty());
    assert!(db.default);
    assert_eq!(db.max_open_conns, 10);
    assert_eq!(db.max_idle_conns, 5);
    assert_eq!(db.conn_max_lifetime, Duration::from_secs(30 * 60));
    assert_eq!(db.conn_max_idle_time, Duration::from_secs(5 * 60));

    let explicit_false = format!(
        "{base}[databases.main]\ndriver = \"sqlite\"\ndsn = \"file:x.db\"\ndefault = false\n"
    );
    let cfg = parse_site_config("demo", &explicit_false, SiteEntryKind::Js).unwrap();
    assert!(!cfg.databases["main"].default);

    let multi = format!(
        "{base}[databases.main]\ndriver = \"mysql\"\ndsn = \"root@tcp(db)/app\"\nread_dsns = [\"root@tcp(r1)/app\"]\n\
max_open_conns = 4\nmax_idle_conns = 2\nconn_max_lifetime = \"1h\"\nconn_max_idle_time = \"0\"\n\
[databases.analytics]\ndriver = \"postgres\"\ndsn = \"host=db user=app\"\n"
    );
    let cfg = parse_site_config("demo", &multi, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.databases.len(), 2);
    let main = &cfg.databases["main"];
    assert!(!main.default);
    assert_eq!(main.read_dsns, vec!["root@tcp(r1)/app"]);
    assert_eq!(main.max_open_conns, 4);
    assert_eq!(main.max_idle_conns, 2);
    assert_eq!(main.conn_max_lifetime, Duration::from_secs(3600));
    assert_eq!(main.conn_max_idle_time, Duration::ZERO);
    assert!(!cfg.databases["analytics"].default);

    // Invalid names / reserved names.
    for name in ["Main", "1db", "a-b", "table", "__proto__", "constructor"] {
        let src = format!("{base}[databases.{name}]\ndriver = \"sqlite\"\ndsn = \"x\"\n");
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "database name {name} should be rejected"
        );
    }

    // Empty [databases].
    let src = format!("{base}[databases]\n");
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // More than one default.
    let src = format!(
        "{base}[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\ndefault = true\n\
[databases.b]\ndriver = \"sqlite\"\ndsn = \"y\"\ndefault = true\n"
    );
    assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());

    // Bad driver / dsn / read_dsns / pool / durations / unknown fields.
    let bad_cases: Vec<String> = vec![
        "[databases.a]\ndriver = \"oracle\"\ndsn = \"x\"\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"\"\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"line1\\nline2\"\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nread_dsns = []\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nread_dsns = [\"r\", \"r\"]\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nread_dsns = [\"\"]\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nmax_open_conns = 0\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nmax_idle_conns = -1\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nmax_open_conns = 2\nmax_idle_conns = 3\n"
            .into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nconn_max_lifetime = \"-1s\"\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nconn_max_idle_time = \"abc\"\n".into(),
        "[databases.a]\ndriver = \"sqlite\"\ndsn = \"x\"\nextra = 1\n".into(),
    ];
    for case in bad_cases {
        let src = format!("{base}{case}");
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Js).is_err(),
            "should reject:\n{case}"
        );
    }
}

#[test]
fn site_wasm_config_defaults_and_mounts() {
    let base =
        "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n";

    // Wasm site without [wasm] gets defaults.
    let cfg = parse_site_config("demo", base, SiteEntryKind::Wasm).unwrap();
    let wasm = cfg.wasm.expect("wasm site should have wasm config");
    assert_eq!(wasm.max_memory_bytes, 64 * 1024 * 1024);
    assert_eq!(wasm.fuel, None);
    assert!(wasm.env.is_empty());
    assert!(wasm.mounts.is_empty());
    assert_eq!(WasmConfig::default(), wasm);

    let src = format!(
        "{base}[wasm]\nmax_memory_bytes = 1048576\nfuel = 50000000\n\
[wasm.env]\nAPP_ENV = \"production\"\n\
[wasm.fs]\nmounts = [\n\
{{ guest = \"/public\", path = \"site:public\", writable = false }},\n\
{{ guest = \"/data\", path = \"data:cache\", writable = true }},\n\
]\n"
    );
    let cfg = parse_site_config("demo", &src, SiteEntryKind::Wasm).unwrap();
    let wasm = cfg.wasm.unwrap();
    assert_eq!(wasm.max_memory_bytes, 1048576);
    assert_eq!(wasm.fuel, Some(50_000_000));
    assert_eq!(wasm.env["APP_ENV"], "production");
    assert_eq!(wasm.mounts.len(), 2);
    assert_eq!(wasm.mounts[0].guest, "/public");
    assert_eq!(wasm.mounts[0].source, WasmMountSource::Site);
    assert_eq!(wasm.mounts[0].path, Path::new("public"));
    assert!(!wasm.mounts[0].writable);
    assert_eq!(wasm.mounts[1].guest, "/data");
    assert_eq!(wasm.mounts[1].source, WasmMountSource::Data);
    assert_eq!(wasm.mounts[1].path, Path::new("cache"));
    assert!(wasm.mounts[1].writable);

    // [wasm] on JS site rejected, including only [wasm.env]/[wasm.fs].
    for table in [
        "[wasm]\n",
        "[wasm]\nmax_memory_bytes = 1048576\n",
        "[wasm.env]\nA = \"b\"\n",
        "[wasm.fs]\nmounts = []\n",
    ] {
        let src = format!("{base}{table}");
        assert!(parse_site_config("demo", &src, SiteEntryKind::Js).is_err());
    }

    // Invalid wasm fields.
    let bad_cases = [
        "[wasm]\nmax_memory_bytes = 0\n",
        "[wasm]\nmax_memory_bytes = -1\n",
        "[wasm]\nfuel = 0\n",
        "[wasm]\nunknown = 1\n",
        "[wasm]\nmax_memory_bytes = \"big\"\n",
        "[wasm.env]\nA = 1\n",
        "[wasm.fs]\nmounts = [{ guest = \"public\", path = \"site:public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/\", path = \"site:public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a/../b\", path = \"site:public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\\\\b\", path = \"site:public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a//b\", path = \"site:public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a/\", path = \"site:public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"public\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"site:\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"/etc\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"site:../secret\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"data:../secret\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"site:pub\\\\lic\" }]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"site:public\", writable = true }]\n",
        "[wasm.fs]\nmounts = [\n{ guest = \"/a\", path = \"site:a\" },\n{ guest = \"/a\", path = \"data:b\" },\n]\n",
        "[wasm.fs]\nmounts = [{ guest = \"/a\", path = \"site:public\", extra = 1 }]\n",
    ];
    for case in bad_cases {
        let src = format!("{base}{case}");
        assert!(
            parse_site_config("demo", &src, SiteEntryKind::Wasm).is_err(),
            "should reject:\n{case}"
        );
    }
}

#[test]
fn settings_and_flattening_cover_all_json_types() {
    let src = r#"
base_url = "http://x.example.com"
[[domains]]
host = "x.example.com"
[settings]
text = "hello"
yes = true
no = false
int = 42
float = 1.5
arr = [1, "two", { k = "v" }]
emptyTable = {}
nested = { a = { b = "c" }, list = ["x", "y"] }
"#;
    let cfg = parse_site_config("demo", src, SiteEntryKind::Js).unwrap();
    assert_eq!(cfg.settings["text"], serde_json::json!("hello"));
    assert_eq!(cfg.settings["yes"], serde_json::json!(true));
    assert_eq!(cfg.settings["no"], serde_json::json!(false));
    assert_eq!(cfg.settings["int"], serde_json::json!(42));
    assert_eq!(cfg.settings["float"], serde_json::json!(1.5));
    assert_eq!(
        cfg.settings["arr"],
        serde_json::json!([1, "two", {"k": "v"}])
    );
    assert_eq!(cfg.settings["emptyTable"], serde_json::json!({}));

    let flat = flatten_settings(&cfg.settings);
    assert_eq!(flat["text"], "hello");
    assert_eq!(flat["yes"], "true");
    assert_eq!(flat["no"], "false");
    assert_eq!(flat["int"], "42");
    assert_eq!(flat["float"], "1.5");
    assert_eq!(flat["arr"], r#"[1,"two",{"k":"v"}]"#);
    assert_eq!(flat["emptyTable"], "{}");
    assert_eq!(flat["nested.a.b"], "c");
    assert_eq!(flat["nested.list"], r#"["x","y"]"#);
    assert!(!flat.contains_key("nested"));

    // Empty settings map.
    let empty = flatten_settings(&serde_json::Map::new());
    assert!(empty.is_empty());

    // Direct flattening of null and nested empty object.
    let mut map = serde_json::Map::new();
    map.insert("nil".into(), serde_json::Value::Null);
    map.insert("obj".into(), serde_json::json!({"inner": {}}));
    let flat = flatten_settings(&map);
    assert_eq!(flat["nil"], "null");
    assert_eq!(flat["obj.inner"], "{}");
}

#[test]
fn sites_capability_defaults_to_empty_and_parses_valid_grants() {
    let base = Path::new("/tmp/tessera");
    let cfg = parse_app_config("", base).unwrap();
    assert!(cfg.capabilities.sites.is_empty());

    let cfg = parse_app_config(
        "[capabilities.sites.tessera_admin]\nallowed_sites = [\"*\"]\nallow_create = true\nallow_delete = true\n",
        base,
    )
    .unwrap();
    let grant = cfg.capabilities.sites.get("tessera_admin").unwrap();
    assert_eq!(grant.allowed_sites, vec!["*"]);
    assert!(grant.allow_create);
    assert!(grant.allow_delete);

    let cfg = parse_app_config(
        "[capabilities.sites.manager]\nallowed_sites = [\"a\", \"future-site\"]\n",
        base,
    )
    .unwrap();
    let grant = cfg.capabilities.sites.get("manager").unwrap();
    assert_eq!(grant.allowed_sites, vec!["a", "future-site"]);
    assert!(!grant.allow_create);
    assert!(!grant.allow_delete);
}

#[test]
fn sites_grant_validation_rules() {
    let base = Path::new("/tmp/tessera");
    for src in [
        "[capabilities.sites.manager]\n",
        "[capabilities.sites.manager]\nallowed_sites = []\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"*\"]\nallow_create = \"yes\"\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"*\", \"a\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"a\", \"a\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"manager\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"*\"]\nallowed_sites_extra = 1\n",
        "[capabilities.sites.Bad_ID]\nallowed_sites = [\"*\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"Bad ID\"]\n",
    ] {
        assert!(parse_app_config(src, base).is_err(), "{src}");
    }
}

#[test]
fn load_site_config_errors_on_missing_or_ambiguous_files() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("demo");
    std::fs::create_dir(&site).unwrap();
    assert!(load_site_config(&site).is_err());

    std::fs::write(
        site.join("site.toml"),
        "base_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n",
    )
    .unwrap();
    assert!(load_site_config(&site).is_err());

    std::fs::write(site.join("index.js"), "").unwrap();
    let loaded = load_site_config(&site).unwrap();
    assert_eq!(loaded.entry, SiteEntryKind::Js);

    std::fs::write(site.join("index.wasm"), b"\0asm").unwrap();
    assert!(load_site_config(&site).is_err());
}
