use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use tessera_config::{
    AppConfig, SiteEntryKind, default_app_config, detect_site_entry, load_app_config,
    load_site_config, parse_app_config,
};
use tessera_host::{HostConfig, build_host};
use tessera_template::TemplateSet;

#[derive(Debug, Parser)]
#[command(name = "tessera", version, about = "Tessera multi-site web host")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
    #[command(flatten)]
    serve: ServeArgs,
}

#[derive(Debug, Clone, Args)]
struct ServeArgs {
    /// Path to config.toml (defaults to `<exe dir>/config.toml`).
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Listen address override (e.g. 127.0.0.1:8080).
    #[arg(long, value_name = "ADDR")]
    listen: Option<String>,
    /// HTTPS listen address override (e.g. 0.0.0.0:443).
    #[arg(long, value_name = "ADDR")]
    https_listen: Option<String>,
    /// Sites root directory override.
    #[arg(long, value_name = "PATH")]
    sites_dir: Option<PathBuf>,
    /// Data directory override.
    #[arg(long, value_name = "PATH")]
    data_dir: Option<PathBuf>,
    /// Base URL override (http:// or https://).
    #[arg(long, value_name = "URL")]
    base_url: Option<String>,
    /// Trust X-Forwarded-* headers from a reverse proxy.
    #[arg(long)]
    trust_proxy: bool,
}

#[derive(Debug)]
struct StoreLookup(std::sync::Arc<tessera_ssl::Http01ChallengeStore>);

impl tessera_host::AcmeChallengeLookup for StoreLookup {
    fn lookup(&self, token: &str) -> Option<String> {
        self.0.lookup(token)
    }
}

#[derive(Debug)]
struct TlsAlpnStoreLookup(std::sync::Arc<tessera_ssl::TlsAlpn01ChallengeStore>);

impl tessera_host::TlsAlpnChallengeLookup for TlsAlpnStoreLookup {
    fn lookup(&self, domain: &str) -> Option<[u8; 32]> {
        self.0.lookup(domain)
    }
}

#[derive(Debug, Args)]
struct CheckArgs {
    /// Path to config.toml (defaults to `<exe dir>/config.toml`).
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Sites root directory override.
    #[arg(long, value_name = "PATH")]
    sites_dir: Option<PathBuf>,
    /// Check a single site directory instead of scanning the sites root.
    #[arg(long, value_name = "DIR")]
    site: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the HTTP host (default when no subcommand is given).
    Serve(ServeArgs),
    /// Validate configuration, sites, templates and runtimes without executing them.
    Check(CheckArgs),
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(err) = run(cli).await {
        for line in err.lines().filter(|line| !line.is_empty()) {
            eprintln!("tessera: {line}");
        }
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        None => serve_command(cli.serve).await,
        Some(Commands::Serve(args)) => serve_command(merge_serve(cli.serve, args)).await,
        Some(Commands::Check(args)) => check_command(merge_check(cli.serve, args)),
    }
}

fn merge_serve(parent: ServeArgs, child: ServeArgs) -> ServeArgs {
    ServeArgs {
        config: child.config.or(parent.config),
        listen: child.listen.or(parent.listen),
        https_listen: child.https_listen.or(parent.https_listen),
        sites_dir: child.sites_dir.or(parent.sites_dir),
        data_dir: child.data_dir.or(parent.data_dir),
        base_url: child.base_url.or(parent.base_url),
        trust_proxy: child.trust_proxy || parent.trust_proxy,
    }
}

fn merge_check(parent: ServeArgs, mut child: CheckArgs) -> CheckArgs {
    if child.config.is_none() {
        child.config = parent.config;
    }
    if child.sites_dir.is_none() {
        child.sites_dir = parent.sites_dir;
    }
    child
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .with_ansi(false)
        .try_init();
}

fn resolve_app_config(explicit: Option<&Path>) -> Result<AppConfig, String> {
    if let Some(path) = explicit {
        return load_app_config(path)
            .map_err(|err| format!("config {}: {}", path.display(), err.sanitized()));
    }
    let exe =
        std::env::current_exe().map_err(|err| format!("cannot resolve executable path: {err}"))?;
    let exe_dir = exe
        .parent()
        .ok_or_else(|| "cannot resolve executable directory".to_string())?;
    let default_path = exe_dir.join("config.toml");
    if default_path.exists() {
        load_app_config(&default_path)
            .map_err(|err| format!("config {}: {}", default_path.display(), err.sanitized()))
    } else {
        Ok(default_app_config(exe_dir))
    }
}

fn absolutize_cli_path(raw: &Path, flag: &str) -> Result<PathBuf, String> {
    if raw.as_os_str().is_empty() {
        return Err(format!("{flag} cannot be empty"));
    }
    if raw.is_absolute() {
        Ok(raw.to_path_buf())
    } else {
        let cwd = std::env::current_dir()
            .map_err(|err| format!("failed to resolve current directory: {err}"))?;
        Ok(cwd.join(raw))
    }
}

fn apply_sites_dir(app: &mut AppConfig, dir: Option<&Path>) -> Result<(), String> {
    if let Some(dir) = dir {
        app.sites.root = absolutize_cli_path(dir, "--sites-dir")?;
    }
    Ok(())
}

fn apply_serve_overrides(app: &mut AppConfig, args: &ServeArgs) -> Result<(), String> {
    if args.listen.is_some() || args.base_url.is_some() || args.https_listen.is_some() {
        let mut source = String::from("[server]\n");
        if let Some(value) = &args.listen {
            source.push_str(&format!(
                "listen = {}\n",
                toml::Value::String(value.clone())
            ));
        }
        if let Some(value) = &args.https_listen {
            source.push_str(&format!(
                "https_listen = {}\n",
                toml::Value::String(value.clone())
            ));
        }
        if let Some(value) = &args.base_url {
            source.push_str(&format!(
                "base_url = {}\n",
                toml::Value::String(value.clone())
            ));
        }
        let parsed = parse_app_config(&source, Path::new(""))
            .map_err(|err| format!("invalid CLI override: {}", err.sanitized()))?;
        if args.listen.is_some() {
            app.server.listen = parsed.server.listen;
        }
        if args.https_listen.is_some() {
            app.server.https_listen = parsed.server.https_listen;
        }
        if args.base_url.is_some() {
            app.server.base_url = parsed.server.base_url;
        }
    }
    apply_sites_dir(app, args.sites_dir.as_deref())?;
    if let Some(dir) = &args.data_dir {
        app.server.data_dir = absolutize_cli_path(dir, "--data-dir")?;
    }
    if args.trust_proxy {
        app.server.trust_proxy = true;
    }
    Ok(())
}

async fn serve_command(args: ServeArgs) -> Result<(), String> {
    let mut app = resolve_app_config(args.config.as_deref())?;
    apply_serve_overrides(&mut app, &args)?;

    init_tracing();

    let version = env!("CARGO_PKG_VERSION").to_string();
    let listen = app.server.listen;
    let https_listen = app.server.https_listen;
    let sites_root = app.sites.root.clone();
    let data_dir = app.server.data_dir.clone();
    let ssl_targets = match tessera_ssl::collect_targets(&app) {
        Ok(targets) => targets,
        Err(err) => {
            tracing::error!(error = %err, "auto ssl disabled: invalid certificate targets");
            Vec::new()
        }
    };
    let has_http01 = ssl_targets.iter().any(|target| {
        matches!(
            target.challenge,
            tessera_config::CertificateChallenge::Http01
        )
    });
    let has_tls_alpn = ssl_targets.iter().any(|target| {
        matches!(
            target.challenge,
            tessera_config::CertificateChallenge::TlsAlpn01
        )
    });
    let http01_challenges = std::sync::Arc::new(tessera_ssl::Http01ChallengeStore::new());
    let tls_alpn01_challenges = std::sync::Arc::new(tessera_ssl::TlsAlpn01ChallengeStore::new());
    let ssl_config = tessera_ssl::SslManagerConfig::new(
        data_dir.clone(),
        app.acme.email.clone(),
        app.acme.directory.clone(),
    )
    .with_http01_challenges(http01_challenges.clone())
    .with_tls_alpn01_challenges(tls_alpn01_challenges.clone());
    let config = HostConfig {
        listen,
        https_listen,
        base_url: app.server.base_url,
        sites_root: app.sites.root,
        data_dir: app.server.data_dir,
        trust_proxy: app.server.trust_proxy,
        version: version.clone(),
        watch_debounce: Duration::from_millis(200),
        capabilities: app.capabilities.clone(),
        acme_challenges: has_http01.then(|| {
            std::sync::Arc::new(StoreLookup(http01_challenges.clone()))
                as std::sync::Arc<dyn tessera_host::AcmeChallengeLookup>
        }),
        tls_alpn_challenges: has_tls_alpn.then(|| {
            std::sync::Arc::new(TlsAlpnStoreLookup(tls_alpn01_challenges.clone()))
                as std::sync::Arc<dyn tessera_host::TlsAlpnChallengeLookup>
        }),
    };
    let host = build_host(config).map_err(|err| err.to_string())?;
    tracing::info!(
        version = %version,
        addr = %listen,
        sites_root = %sites_root.display(),
        data_dir = %data_dir.display(),
        "starting tessera"
    );
    let cancel = tokio_util::sync::CancellationToken::new();
    let shutdown_cancel = cancel.clone();
    let ssl_handle = if ssl_targets.is_empty() {
        None
    } else {
        let manager = tessera_ssl::SslManager::new(ssl_config, ssl_targets);
        let task_cancel = cancel.clone();
        Some(tokio::spawn(async move { manager.run(task_cancel).await }))
    };
    let serve_result = host
        .serve(async move {
            shutdown_signal().await;
            shutdown_cancel.cancel();
        })
        .await;
    cancel.cancel();
    if let Some(mut handle) = ssl_handle {
        match tokio::time::timeout(Duration::from_secs(15), &mut handle).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(error = %err, "ssl task failed"),
            Err(_) => {
                handle.abort();
                tracing::warn!("ssl task did not stop within shutdown grace period");
            }
        }
    }
    serve_result.map_err(|err| err.to_string())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {}
            Err(err) => {
                tracing::error!(error = %err, "failed to listen for ctrl-c");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

fn check_command(args: CheckArgs) -> Result<(), String> {
    // Boa's parser builds deeply nested ASTs for large declarative frontend
    // modules. Keep `tessera check` working even on platforms with a small
    // main-thread stack (notably Windows) by running validation on a worker
    // thread with a generous stack.
    std::thread::Builder::new()
        .name("tessera-check".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || check_command_inner(args))
        .map_err(|err| format!("failed to start check thread: {err}"))?
        .join()
        .map_err(|_| "check worker thread failed".to_string())?
}

fn check_command_inner(args: CheckArgs) -> Result<(), String> {
    let mut config = if args.site.is_none() || args.config.is_some() {
        Some(resolve_app_config(args.config.as_deref())?)
    } else {
        None
    };

    if let Some(site) = &args.site {
        check_site_dir(site).map_err(|err| format!("site {}: {err}", site.display()))?;
        println!("check ok: 1 site(s)");
        return Ok(());
    }

    let mut app = config
        .take()
        .ok_or_else(|| "missing configuration context".to_string())?;
    apply_sites_dir(&mut app, args.sites_dir.as_deref())?;
    let sites_root = app.sites.root.clone();

    let entries = std::fs::read_dir(&sites_root).map_err(|err| {
        format!(
            "failed to read sites directory {}: {err}",
            sites_root.display()
        )
    })?;
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry
            .map_err(|err| format!("failed to read entry in {}: {err}", sites_root.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|err| format!("failed to inspect entry in {}: {err}", sites_root.display()))?;
        if file_type.is_dir() {
            dirs.push((
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            ));
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    let total = dirs.len();
    let mut failures = Vec::new();
    for (name, dir) in dirs {
        if let Err(err) = check_site_dir(&dir) {
            failures.push(format!("site {name}: {err}"));
        }
    }
    if args.site.is_none()
        && failures.is_empty()
        && let Err(err) = tessera_ssl::collect_targets(&app)
    {
        failures.push(format!("certificates: {err}"));
    }
    if !failures.is_empty() {
        return Err(failures.join("\n"));
    }
    println!("check ok: {total} site(s)");
    Ok(())
}

fn check_site_dir(dir: &Path) -> Result<(), String> {
    detect_site_entry(dir).map_err(|err| err.to_string())?;
    let loaded = load_site_config(dir).map_err(|err| format!("config: {}", err.sanitized()))?;
    let mut errors = Vec::new();
    if let Err(err) = TemplateSet::load(dir) {
        errors.push(format!("templates: {err}"));
    }
    match loaded.entry {
        SiteEntryKind::Js => {
            if let Err(err) = tessera_js::check_js_syntax(dir) {
                errors.push(err.to_string());
            }
        }
        SiteEntryKind::Wasm => {
            let schedule_interval = loaded
                .config
                .wasm
                .as_ref()
                .and_then(|wasm| wasm.schedule_interval);
            if let Err(err) = tessera_wasm::check_wasm_component_with_schedule(
                &dir.join("index.wasm"),
                schedule_interval,
            ) {
                errors.push(err.to_string());
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
