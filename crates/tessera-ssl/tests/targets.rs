use std::fs;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use tessera_config::{AppConfig, CertificateChallenge, DeployConfig, DnsConfig, parse_app_config};
use tessera_ssl::{SslTarget, SslTargetsError, collect_targets};

struct Workspace {
    _tmp: TempDir,
    base: PathBuf,
    sites_root: PathBuf,
}

fn workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("create tempdir");
    let base = tmp.path().to_path_buf();
    let sites_root = base.join("sites");
    fs::create_dir_all(&sites_root).expect("create sites root");
    Workspace {
        _tmp: tmp,
        base,
        sites_root,
    }
}

fn app_for(ws: &Workspace) -> AppConfig {
    parse_app_config("", &ws.base).expect("parse default app config")
}

fn write_site(root: &Path, dir: &str, name: &str, cert_toml: &str) {
    let site_dir = root.join(dir);
    fs::create_dir_all(&site_dir).expect("create site dir");
    fs::write(site_dir.join("index.js"), "export default {};\n").expect("write index.js");
    let source = format!("base_url = \"https://{name}.example.com\"\n\n{cert_toml}\n");
    fs::write(site_dir.join("site.toml"), source).expect("write site.toml");
}

fn write_site_source(root: &Path, dir: &str, source: &str) {
    let site_dir = root.join(dir);
    fs::create_dir_all(&site_dir).expect("create site dir");
    fs::write(site_dir.join("index.js"), "export default {};\n").expect("write index.js");
    fs::write(site_dir.join("site.toml"), source).expect("write site.toml");
}

fn alb_site_body(site: &str, cert: &str, listener: &str, default: bool) -> String {
    format!(
        r#"[[domains]]
host = "{site}.example.com"
certificate = "{cert}"

[certificates.{cert}]
zone = "{site}.example.com"

[certificates.{cert}.dns]
type = "aliyun"
access_key_id = "ak-id"
access_key_secret = "ak-secret"

[certificates.{cert}.deploy]
driver = "aliyun-alb"
listener_id = "{listener}"
default = {default}
"#
    )
}

fn local_site_body(site: &str, cert: &str) -> String {
    format!(
        r#"[[domains]]
host = "{site}.example.com"
certificate = "{cert}"

[certificates.{cert}]
zone = "{site}.example.com"

[certificates.{cert}.dns]
type = "dnspod"
secret_id = "sid"
secret_key = "skey"

[certificates.{cert}.deploy]
driver = "local"
"#
    )
}

fn expect_targets_err(
    result: Result<Vec<SslTarget>, SslTargetsError>,
    message: &str,
) -> SslTargetsError {
    match result {
        Ok(_) => panic!("{message}"),
        Err(err) => err,
    }
}

fn collect_alb_case(sites: &[(&str, &str, bool)]) -> Result<Vec<SslTarget>, SslTargetsError> {
    let ws = workspace();
    for (site, listener, default) in sites {
        write_site(
            &ws.sites_root,
            site,
            site,
            &alb_site_body(site, "web", listener, *default),
        );
    }
    collect_targets(&app_for(&ws))
}

#[test]
fn collects_targets_in_deterministic_order_with_domain_rules() {
    let ws = workspace();
    write_site(
        &ws.sites_root,
        "zeta",
        "zeta",
        r#"[[domains]]
host = "zeta.example.com"
certificate = "web"

[certificates.web]
zone = "zeta.example.com"
extra_domains = ["*.zeta.example.com"]

[certificates.web.dns]
type = "aliyun"
access_key_id = "ak-id"
access_key_secret = "ak-secret"
endpoint = "https://alidns.example.test"
ttl = 120

[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = "lsn-a"
region = "cn-hangzhou"
default = true
access_key_id = "alb-ak"
access_key_secret = "alb-sk"
"#,
    );
    write_site(
        &ws.sites_root,
        "alpha",
        "alpha",
        &local_site_body("alpha", "localcert"),
    );

    let targets = collect_targets(&app_for(&ws)).expect("collect targets");

    let ids: Vec<&str> = targets.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["zeta/web", "alpha/localcert"]);

    let zeta = &targets[0];
    assert_eq!(zeta.site_id, "zeta");
    assert_eq!(zeta.name, "web");
    assert_eq!(zeta.domains, vec!["zeta.example.com", "*.zeta.example.com"]);
    assert_eq!(
        zeta.challenge,
        CertificateChallenge::Dns01 {
            zone: "zeta.example.com".to_string(),
            dns: DnsConfig {
                provider: "aliyun".to_string(),
                access_key_id: "ak-id".to_string(),
                access_key_secret: "ak-secret".to_string(),
                secret_id: String::new(),
                secret_key: String::new(),
                endpoint: Some("https://alidns.example.test".to_string()),
                ttl: 120,
            },
        }
    );
    assert_eq!(
        zeta.deploy,
        DeployConfig::AliyunAlb {
            listener_id: "lsn-a".to_string(),
            region: "cn-hangzhou".to_string(),
            default: true,
            access_key_id: "alb-ak".to_string(),
            access_key_secret: "alb-sk".to_string(),
        }
    );

    let alpha = &targets[1];
    assert_eq!(alpha.site_id, "alpha");
    assert_eq!(alpha.name, "localcert");
    assert_eq!(alpha.domains, vec!["alpha.example.com"]);
    assert_eq!(
        alpha.challenge,
        CertificateChallenge::Dns01 {
            zone: "alpha.example.com".to_string(),
            dns: DnsConfig {
                provider: "dnspod".to_string(),
                access_key_id: String::new(),
                access_key_secret: String::new(),
                secret_id: "sid".to_string(),
                secret_key: "skey".to_string(),
                endpoint: None,
                ttl: 600,
            },
        }
    );
    assert_eq!(alpha.deploy, DeployConfig::Local);
}

#[test]
fn rejects_duplicate_certificate_domain_across_targets() {
    // Two sites both claim certificates for the same host (different paths).
    let ws = workspace();
    for (dir, path) in [("alpha", "/a"), ("beta", "/b")] {
        write_site_source(
            &ws.sites_root,
            dir,
            &format!(
                r#"base_url = "https://example.com{path}"
[[domains]]
host = "example.com"
path = "{path}"
certificate = "web"

[certificates.web]
zone = "example.com"
[certificates.web.dns]
type = "aliyun"
access_key_id = "id"
access_key_secret = "secret"
[certificates.web.deploy]
driver = "local"
"#
            ),
        );
    }
    let err = expect_targets_err(
        collect_targets(&app_for(&ws)),
        "duplicate certificate domain across targets must fail",
    );
    assert_eq!(
        err,
        SslTargetsError::DuplicateCertificateDomain {
            domain: "example.com".to_string(),
            first: "alpha/web".to_string(),
            second: "beta/web".to_string(),
        }
    );
    let text = err.to_string();
    assert!(text.contains("example.com"), "{text}");
    assert!(text.contains("alpha/web"), "{text}");
    assert!(text.contains("beta/web"), "{text}");

    // Only one site configures a certificate; the other same-host path site has none.
    let ws = workspace();
    write_site_source(
        &ws.sites_root,
        "admin",
        r#"base_url = "https://example.com/admin"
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
"#,
    );
    write_site_source(
        &ws.sites_root,
        "inkos",
        r#"base_url = "https://example.com/inkos"
[[domains]]
host = "example.com"
path = "/inkos"
"#,
    );
    let targets = collect_targets(&app_for(&ws))
        .expect("path-mounted site without certificate shares same-host certificate");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].id, "admin/main");
    assert_eq!(targets[0].domains, vec!["example.com"]);
}

#[test]
fn collects_tls_alpn01_target_and_requires_https_listen() {
    let ws = workspace();
    write_site(
        &ws.sites_root,
        "tlsalpn",
        "tlsalpn",
        r#"[[domains]]
host = "tlsalpn.example.com"
certificate = "web"
[certificates.web]
challenge = "tls-alpn-01"
[certificates.web.deploy]
driver = "local"
"#,
    );
    let mut app = app_for(&ws);
    let err = expect_targets_err(
        collect_targets(&app),
        "tls-alpn-01 requires https_listen",
    );
    assert_eq!(
        err,
        SslTargetsError::TlsAlpnListenerMissing {
            certificate: "tlsalpn/web".to_string(),
        }
    );
    app.server.https_listen = Some("0.0.0.0:443".parse().unwrap());
    let targets = collect_targets(&app).expect("https_listen enables tls-alpn-01");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].challenge, CertificateChallenge::TlsAlpn01);
}

#[test]
fn collects_http01_target_without_dns_credentials() {
    let ws = workspace();
    write_site(
        &ws.sites_root,
        "http-site",
        "http-site",
        r#"[[domains]]
host = "http-site.example.com"
certificate = "web"
[certificates.web]
challenge = "http-01"
extra_domains = ["www.http-site.example.com"]
[certificates.web.deploy]
driver = "local"
"#,
    );
    let targets = collect_targets(&app_for(&ws)).expect("collect targets");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].challenge, CertificateChallenge::Http01);
    assert_eq!(
        targets[0].domains,
        vec!["http-site.example.com", "www.http-site.example.com"]
    );
}

#[test]
fn validates_global_alb_listener_defaults() {
    let ok = collect_alb_case(&[("one", "lsn-a", true), ("two", "lsn-a", false)])
        .expect("one default per listener is valid");
    assert_eq!(ok.len(), 2);
    assert_eq!(ok[0].id, "one/web");

    let none = expect_targets_err(
        collect_alb_case(&[("one", "lsn-a", false), ("two", "lsn-a", false)]),
        "zero defaults must fail",
    );
    assert_eq!(
        none,
        SslTargetsError::InvalidListenerDefaults {
            listener_id: "lsn-a".to_string(),
            defaults: 0,
        }
    );

    let two = expect_targets_err(
        collect_alb_case(&[("one", "lsn-a", true), ("two", "lsn-a", true)]),
        "two defaults must fail",
    );
    assert_eq!(
        two,
        SslTargetsError::InvalidListenerDefaults {
            listener_id: "lsn-a".to_string(),
            defaults: 2,
        }
    );

    let separate = collect_alb_case(&[("one", "lsn-a", true), ("two", "lsn-b", true)])
        .expect("separate listeners each with one default are valid");
    assert_eq!(separate.len(), 2);

    let ws = workspace();
    write_site(
        &ws.sites_root,
        "solo",
        "solo",
        &local_site_body("solo", "localcert"),
    );
    let local_only = collect_targets(&app_for(&ws)).expect("local-only targets are valid");
    assert_eq!(local_only.len(), 1);
    assert_eq!(local_only[0].id, "solo/localcert");

    let ws = workspace();
    write_site(
        &ws.sites_root,
        "solo",
        "solo",
        &local_site_body("solo", "localcert"),
    );
    write_site(
        &ws.sites_root,
        "alb",
        "alb",
        &alb_site_body("alb", "web", "lsn-a", false),
    );
    let mixed = expect_targets_err(
        collect_targets(&app_for(&ws)),
        "local targets must not satisfy ALB",
    );
    assert_eq!(
        mixed,
        SslTargetsError::InvalidListenerDefaults {
            listener_id: "lsn-a".to_string(),
            defaults: 0,
        }
    );
}

#[test]
fn skips_invalid_site_directories_and_missing_roots_fail() {
    let ws = workspace();

    let broken = ws.sites_root.join("broken");
    fs::create_dir_all(&broken).expect("create broken dir");
    fs::write(broken.join("index.js"), "export default {};\n").expect("write broken index.js");
    fs::write(broken.join("site.toml"), "this is not toml").expect("write broken site.toml");

    let noentry = ws.sites_root.join("noentry");
    fs::create_dir_all(&noentry).expect("create noentry dir");
    fs::write(
        noentry.join("site.toml"),
        format!(
            "base_url = \"https://noentry.example.com\"\n\n{}\n",
            local_site_body("noentry", "localcert")
        ),
    )
    .expect("write noentry site.toml");

    fs::write(ws.sites_root.join("stray.txt"), "not a directory").expect("write stray file");

    write_site(
        &ws.sites_root,
        "good",
        "good",
        &local_site_body("good", "localcert"),
    );

    let targets = collect_targets(&app_for(&ws)).expect("collect valid sibling");
    let ids: Vec<&str> = targets.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["good/localcert"]);

    let missing_root = ws.base.join("missing-sites");
    let mut app = app_for(&ws);
    app.sites.root = missing_root.clone();
    let err = expect_targets_err(collect_targets(&app), "missing sites root must fail");
    match err {
        SslTargetsError::SitesRoot { path, message } => {
            assert_eq!(path, missing_root);
            assert!(!message.is_empty());
        }
        other => panic!("unexpected error: {other}"),
    }
}
