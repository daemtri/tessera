# Tessera Rust 重构（阶段 1：核心宿主与双运行时）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用 Rust 完全替换 Go 宿主，交付单一 `tessera` 二进制：多站点 Host 路由、TOML 配置、静态文件、MiniJinja 模板、热重载、Boa JS 站点与 Wasmtime/WASI Preview 2 Wasm 站点。

**Architecture:** Cargo workspace 分层为 config / template / runtime / js / wasm / host / binary；每站点独立 worker 线程，JS 用 Boa，Wasm 用标准 WASI Preview 2 Component Model；宿主负责 HTTP、路由、热重载与资源限制。完成后移除 Go 源码与构建。

**Tech Stack:** Rust 1.100 (edition 2024, MSRV 1.98), Tokio, Axum/Hyper, Boa 0.22, Wasmtime 52.0.1 + wasmtime-wasi/-http/-config, MiniJinja 3, TOML 1, notify 9, clap 4, tracing, cap-std 4, sha2.

**Spec:** [`docs/superpowers/specs/2026-12-28-rust-rewrite-phase1-core-host-design.md`](../specs/2026-12-28-rust-rewrite-phase1-core-host-design.md)

## Global Constraints

- 运行/构建不依赖 Node.js；阶段 1 全部使用 Rust（无 Go、无 CGO）。
- Rust edition 2024，`rust-version = "1.98"`；workspace 版本 `2.0.0`。
- 不使用环境变量读取任何配置（包括非敏感项）；配置只来自 CLI/TOML；密钥与 DSN 只存在 `site.toml`。
- `site.toml` 使用扁平新格式；`[site]` 旧嵌套结构与旧环境变量字段必须报错。
- 站点入口严格互斥：`index.js`（JS/Boa）或 `index.wasm`（Wasm/WASI Preview 2 Component，导出 `wasi:http/incoming-handler@0.2.x`）。
- 每站点 worker 线程串行执行；站点间隔离；热重载失败保留旧 runtime。
- `runtime_timeout` 默认 2s，范围 10ms–10m；请求体上限 1 MiB；响应体上限 16 MiB；Wasm 内存默认 64 MiB。
- Wasm 网络默认完全开放（`inherit_network()` + `allow_ip_name_lookup(true)`），不设目标/地址/端口限制；全部走标准 WASI：`wasi:http`、`wasi:sockets`、`wasi:filesystem`、`wasi:cli`、`wasi:clocks`、`wasi:random`、`wasi:io`、`wasi:config/store`；不得暴露自定义 `tcp_connect`/`http_request` 宿主函数。
- Wasm 文件系统默认不挂载，仅允许 `site:` 只读 / `data:` 每站点 `data_dir/sites/<id>/` 可写；环境变量仅来自 `[wasm.env]`；`wasi:config/store` 只读映射扁平化 `[settings]`。
- 日志不记录请求体/响应体、Authorization/Cookie、密钥、DSN、SQL 参数。
- 完成标准：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全绿，`cargo build --release` 生成 `tessera`，仓库无 Go 源码与 `go.mod`/`go.sum`。
- 每个任务如果生成或更新了 `Cargo.lock`，必须与代码一起提交；后续构建使用 `--locked`。

## Review Focus

- **静态路径穿越/百分号编码/符号链接**：`/static/%2e%2e/%2e%2e/etc/passwd`、`/static/a%2fb`、符号链接指向站点外必须拒绝且不读取宿主文件（Task 3 测试）。
- **重复站点/冲突 Host/默认站点**：多个目录声明相同 id/host 或多个 `default=true` 时按目录名排序先加载者生效，其余拒绝并记录 ERROR，不覆盖已有可用站点（Task 8/9 测试）。
- **JS 异常输入**：处理器返回 thenable/循环对象/非法 status/getter 抛错/未捕获异常必须转 500 通用错误且 worker 存活、下一请求正常（Task 4 测试）。
- **Wasm 异常输入**：trap、调用 `wasi:cli/exit`、返回超大响应、超时后必须返回 500/504，实例销毁重建，下一请求正常（Task 6/7 测试）。
- **热重载期间在途请求**：替换或删除站点时，旧 runtime 被在途请求持有并正常完成；新请求使用新 runtime 或返回 404；无 panic/死锁（Task 9 测试）。

## File Structure

- `Cargo.toml`（workspace、`members = ["crates/*"]`、workspace dependencies）
- `crates/tessera-config/`：`src/{lib,app,site,settings,duration,error}.rs`；config/site.toml 解析校验、`flatten_settings`
- `crates/tessera-template/`：`src/lib.rs`；`TemplateSet`、`RenderBase`
- `crates/tessera-runtime/`：`src/{lib,static_files}.rs`；`RuntimeRequest`/`RuntimeResponse`/`RuntimeError`/`SiteRuntime`、`StaticFiles`
- `crates/tessera-js/`：`src/{lib,worker,module,context,response,timeout}.rs`；Boa 站点 runtime、CommonJS、ctx、模板/静态/定时任务集成
- `crates/tessera-wasm/`：`src/{lib,host,wasi,caps}.rs`；Wasmtime 组件 runtime、WASI 能力、`wasi:config/store`；`tests/fixtures/guest/` 测试组件源码与 `tests/fixtures/wasi_http_guest.wasm`
- `crates/tessera-host/`：`src/{lib,registry,router,middleware,reload,check}.rs`；站点 registry、HTTP 路由、健康检查、热重载、离线校验
- `crates/tessera/`：`src/main.rs`、`tests/cli.rs`；CLI 入口
- `build.ps1`、`README.md`、`.gitignore`、`sites/<id>/` 运行约定

---

### Task 1: Cargo workspace 与 `tessera-config`

**Files:**
- Create: `Cargo.toml`
- Modify: `.gitignore`（加 `/target/`）
- Create: `crates/tessera-config/Cargo.toml`, `src/lib.rs`, `src/app.rs`, `src/site.rs`, `src/settings.rs`, `src/duration.rs`, `src/error.rs`, `tests/config.rs`

**Interfaces:**
- Consumes: 无
- Produces:
  - `pub struct AppConfig { pub server: ServerConfig, pub sites: SitesConfig, pub acme: AcmeConfig }`
  - `pub struct ServerConfig { pub listen: std::net::SocketAddr, pub base_url: Option<String>, pub data_dir: PathBuf, pub trust_proxy: bool }`
  - `pub struct SitesConfig { pub root: PathBuf }`、`pub struct AcmeConfig { pub email: Option<String>, pub directory: Option<String> }`
  - `pub fn default_app_config(base_dir: &Path) -> AppConfig`
  - `pub fn parse_app_config(source: &str, base_dir: &Path) -> Result<AppConfig, ConfigError>`
  - `pub fn load_app_config(path: &Path) -> Result<AppConfig, ConfigError>`
  - `pub fn parse_duration(raw: &str) -> Result<Duration, ConfigError>`
  - `pub enum SiteEntryKind { Js, Wasm }`
  - `pub fn detect_site_entry(site_dir: &Path) -> Result<SiteEntryKind, ConfigError>`
  - `pub struct LoadedSite { pub dir: PathBuf, pub config: SiteConfig, pub entry: SiteEntryKind }`
  - `pub fn parse_site_config(dir_name: &str, source: &str, entry: SiteEntryKind) -> Result<SiteConfig, ConfigError>`
  - `pub fn load_site_config(site_dir: &Path) -> Result<LoadedSite, ConfigError>`
  - `pub fn flatten_settings(settings: &serde_json::Map<String, serde_json::Value>) -> BTreeMap<String, String>`
  - `SiteConfig` 字段：`id: String, base_url: String, default: bool, runtime_timeout: Duration, settings: serde_json::Map<String, serde_json::Value>, domains: Vec<DomainConfig>, certificates: BTreeMap<String, CertificateConfig>, databases: BTreeMap<String, DatabaseConfig>, wasm: Option<WasmConfig>`
  - `WasmConfig { max_memory_bytes: u64, fuel: Option<u64>, env: BTreeMap<String,String>, mounts: Vec<WasmMount> }`，实现 `Default`（`max_memory_bytes = 64 MiB`、`fuel = None`、env/mounts 为空）；`WasmMount { guest: String, source: WasmMountSource, path: PathBuf, writable: bool }`；`WasmMountSource { Site, Data }`
  - `CertificateConfig { zone, extra_domains, dns: DnsConfig, deploy: DeployConfig }`；`DeployConfig::{AliyunAlb { listener_id, region, default, access_key_id, access_key_secret }, Local}`；`DatabaseConfig { driver, dsn, read_dsns, default, max_open_conns, max_idle_conns, conn_max_lifetime, conn_max_idle_time }`

- [ ] **Step 1: 创建 workspace 与 `crates/tessera-config/tests/config.rs` failing tests**

`Cargo.toml`：

```toml
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
version = "2.0.0"
edition = "2024"
rust-version = "1.98"

[workspace.dependencies]
anyhow = "1"
async-trait = "0.1"
axum = "0.8"
boa_engine = "0.22"
bytes = "1"
cap-std = "4"
clap = { version = "4", features = ["derive"] }
futures-util = "0.3"
http = "1"
http-body-util = "0.1"
httpdate = "1"
mime_guess = "2"
minijinja = "3"
notify = "9"
percent-encoding = "2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
sha2 = "0.11"
tempfile = "3"
thiserror = "2"
tokio = { version = "1", features = ["full"] }
tokio-util = { version = "0.7", features = ["io", "rt"] }
toml = "1"
tower = { version = "0.5", features = ["util"] }
tower-http = { version = "0.7", features = ["compression-gzip"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
url = "2"
wasmtime = { version = "52.0.1", features = ["component-model", "async"] }
wasmtime-wasi = { version = "52.0.1", features = ["p2"] }
wasmtime-wasi-http = "52.0.1"
wasmtime-wasi-config = "52.0.1"
```

测试（关键断言）：

```rust
use std::path::Path;
use tessera_config::*;

#[test]
fn app_defaults_and_parse_override() {
    let base = Path::new("/tmp/tessera");
    let cfg = default_app_config(base);
    assert_eq!(cfg.server.listen, "0.0.0.0:8080".parse().unwrap());
    assert_eq!(cfg.sites.root, base.join("sites"));
    assert_eq!(cfg.server.data_dir, base.join("data"));

    let cfg = parse_app_config(
        "[server]\nlisten = \"127.0.0.1:9000\"\nbase_url = \"https://Example.com/\"\n\
         [sites]\nroot = \"www\"\n[acme]\nemail = \"a@b.c\"\n",
        base,
    ).unwrap();
    assert_eq!(cfg.server.listen, "127.0.0.1:9000".parse().unwrap());
    assert_eq!(cfg.server.base_url.as_deref(), Some("https://example.com"));
    assert_eq!(cfg.sites.root, base.join("www"));
    assert_eq!(cfg.acme.email.as_deref(), Some("a@b.c"));
    assert!(parse_app_config("[server]\nunknown = 1\n", base).is_err());
}

#[test]
fn site_requires_exactly_one_entry_and_matching_dir_id() {
    let dir = tempfile::tempdir().unwrap();
    assert!(detect_site_entry(dir.path()).is_err());
    std::fs::write(dir.path().join("index.js"), "").unwrap();
    assert_eq!(detect_site_entry(dir.path()).unwrap(), SiteEntryKind::Js);
    std::fs::write(dir.path().join("index.wasm"), b"\0asm").unwrap();
    assert!(detect_site_entry(dir.path()).is_err());
    let source = "id = \"other\"\nbase_url = \"http://x.example.com\"\n[[domains]]\nhost = \"x.example.com\"\n";
    assert!(parse_site_config("demo", source, SiteEntryKind::Js).is_err());
}

#[test]
fn flat_site_config_parses_wasm_settings_and_flattening() {
    let dir = tempfile::tempdir().unwrap();
    let site_dir = dir.path().join("demo");
    std::fs::create_dir(&site_dir).unwrap();
    std::fs::write(site_dir.join("index.wasm"), b"\0asm").unwrap();
    std::fs::write(site_dir.join("site.toml"), r#"
id = "demo"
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
"#).unwrap();
    let loaded = load_site_config(&site_dir).unwrap();
    assert_eq!(loaded.entry, SiteEntryKind::Wasm);
    assert_eq!(loaded.config.runtime_timeout, std::time::Duration::from_millis(1500));
    assert_eq!(loaded.config.wasm.as_ref().unwrap().mounts.len(), 2);
    let flat = flatten_settings(&loaded.config.settings);
    assert_eq!(flat.get("apiBase").map(String::as_str), Some("https://api.example.com"));
    assert_eq!(flat.get("nested.host").map(String::as_str), Some("db"));
    assert_eq!(flat.get("nested.port").map(String::as_str), Some("5432"));
}

#[test]
fn wasm_tables_rejected_on_js_site_and_duration_limits_enforced() {
    let src = "id = \"demo\"\nbase_url = \"http://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\n[wasm.env]\nA = \"b\"\n";
    assert!(parse_site_config("demo", src, SiteEntryKind::Js).is_err());
    assert!(parse_duration("2s").unwrap() == std::time::Duration::from_secs(2));
    assert!(parse_duration("1m30s").unwrap() == std::time::Duration::from_secs(90));
    assert!(parse_duration("5ms").is_err());
    assert!(parse_duration("11m").is_err());
    assert!(parse_duration("abc").is_err());
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-config`
Expected: 编译失败（crate/类型不存在）。

- [ ] **Step 3: 实现 `tessera-config`**

实现 `error.rs` 的 `ConfigError`（`thiserror`，消息含字段路径）；`duration.rs` 解析 `ms/s/m/h` 及组合如 `1m30s`，范围校验由调用方做；`app.rs` 解析 `[server]`/`[sites]`/`[acme]`，`sites.root`/`data_dir` 相对 `base_dir` 解析，`base_url` 用 `url` 校验并去末尾 `/`/统一 host 小写，`listen` 用 `SocketAddr` 解析，`acme.email/directory` 空串转 `None`；`site.rs` 严格按 spec 5.2 校验 `id == 目录名`、`base_url` host 属于 `domains`、证书/域名/数据库/wasm 字段、互斥入口、`[wasm]` 只能在 Wasm 站点；`settings.rs` 将 TOML settings 转为 JSON object 并实现 `flatten_settings`（嵌套对象 `.` 递归、数组/空表紧凑 JSON、标量字符串转换）；`lib.rs` 导出所有类型/函数。`SiteConfig` 的 `settings` 未配置时为空 Map；`[databases.*]` 解析默认值（`max_open_conns=10`、`max_idle_conns=5`、`conn_max_lifetime=30m`、`conn_max_idle_time=5m`、单连接自动 default、最多一个 default true、连接名正则/保留名）。`wasm.mounts` 解析 `site:`/`data:` 前缀，`guest` 必须以 `/` 开头且不含 `..`，`site:` 强制 `writable=false`，`data:` 可写。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-config`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml .gitignore crates/tessera-config
git commit -m "feat: scaffold Rust workspace and tessera-config"
```

---

### Task 2: `tessera-template`（MiniJinja）

**Files:**
- Create: `crates/tessera-template/Cargo.toml`, `src/lib.rs`, `tests/templates.rs`
- Modify: `Cargo.toml`（members glob 自动包含，无需改）

**Interfaces:**
- Consumes: 无
- Produces:
  - `pub struct RenderBase { pub base_url: String, pub asset_version: String, pub current_path: String, pub year: i32 }`
  - `impl RenderBase { pub fn canonical(&self) -> String }`
  - `pub struct TemplateSet { /* private */ }`
  - `impl TemplateSet { pub fn load(site_dir: &Path) -> Result<Self, TemplateError>; pub fn render(&self, template: &str, data: &serde_json::Value, base: &RenderBase) -> Result<String, TemplateError>; }`
  - `pub enum TemplateError { InvalidName(String), NotFound(String), Parse(String), Render(String), Io(String) }`

- [ ] **Step 1: 写测试**

```rust
#[test]
fn render_merges_base_vars_and_escapes_html() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("templates")).unwrap();
    std::fs::write(
        dir.path().join("templates/home.html"),
        "{{ base_url }}|{{ asset_version }}|{{ current_path }}|{{ canonical }}|{{ year }}|{{ title }}|{{ html }}",
    ).unwrap();
    let set = tessera_template::TemplateSet::load(dir.path()).unwrap();
    let base = tessera_template::RenderBase {
        base_url: "https://example.com/".into(),
        asset_version: "abcdef0123456789".into(),
        current_path: "/about".into(),
        year: 2026,
    };
    assert_eq!(base.canonical(), "https://example.com/about");
    let out = set.render("home.html", &serde_json::json!({
        "title": "T", "html": "<b>x</b>", "year": 1999
    }), &base).unwrap();
    assert_eq!(out, "https://example.com/|abcdef0123456789|/about|https://example.com/about|1999|T|&lt;b&gt;x&lt;/b&gt;");
}

#[test]
fn rejects_bad_names_and_missing_templates() {
    let dir = tempfile::tempdir().unwrap();
    let set = tessera_template::TemplateSet::load(dir.path()).unwrap();
    let base = tessera_template::RenderBase {
        base_url: "https://example.com".into(), asset_version: String::new(),
        current_path: "/".into(), year: 2026,
    };
    assert!(set.render("../x.html", &serde_json::json!({}), &base).is_err());
    assert!(set.render("missing.html", &serde_json::json!({}), &base).is_err());
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-template`
Expected: 编译失败。

- [ ] **Step 3: 实现**

`TemplateSet::load` 只读取站点根目录 `templates/*.html` 普通文件（非递归），用 MiniJinja `Environment::add_template_owned` 添加并把 `default_auto_escape_callback` 设为 HTML；加载时对每个模板调用 `env.get_template(name)` 触发解析，语法错误立即返回 `TemplateError::Parse`；模板目录不存在或为空时返回空 set。`render` 校验模板名为纯 `.html` basename（无 `/`、`\`、`..`、NUL），构造 `serde_json::Map` 先写 5 个基础变量（`canonical` 由 `RenderBase::canonical()`；`base_url` 去末尾 `/` 拼接 `current_path`），再用 `data` 对象覆盖；调用 `env.get_template(template)` 并 `render(context)`，映射错误为 `TemplateError`。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-template`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-template
git commit -m "feat: add MiniJinja template wrapper"
```

---

### Task 3: `tessera-runtime` 共享契约与静态文件服务

**Files:**
- Create: `crates/tessera-runtime/Cargo.toml`, `src/lib.rs`, `src/static_files.rs`, `tests/static_files.rs`

**Interfaces:**
- Consumes: 无
- Produces:
  - `pub struct RuntimeRequest { pub method: http::Method, pub uri: http::Uri, pub host: String, pub headers: http::HeaderMap, pub body: bytes::Bytes }`
  - `pub struct RuntimeResponse { pub status: http::StatusCode, pub headers: http::HeaderMap, pub body: bytes::Bytes }`
  - `pub enum RuntimeError { Timeout, InvalidResponse(String), Failed(String), Unavailable(String) }`
  - `#[async_trait::async_trait] pub trait SiteRuntime: Send + Sync { async fn handle(&self, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError>; fn shutdown(&self); }`
  - `pub struct StaticMount { pub prefix: String, pub dir: String }`
  - `pub struct StaticFiles { /* private */ }`
  - `impl StaticFiles { pub fn new(site_dir: &Path, mounts: &[StaticMount]) -> Result<Self, StaticError>; pub fn serve(&self, req: &RuntimeRequest) -> Result<Option<RuntimeResponse>, StaticError>; }`
  - `pub enum StaticError { InvalidMount(String), Io(String) }`

- [ ] **Step 1: 写 failing tests**

```rust
use bytes::Bytes;
use http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use tessera_runtime::{RuntimeRequest, StaticFiles, StaticMount};

fn req(method: Method, uri: &str, extra: &[(&str, &str)]) -> RuntimeRequest {
    let mut headers = HeaderMap::new();
    for (k, v) in extra { headers.insert(http::HeaderName::from_bytes(k.as_bytes()).unwrap(), HeaderValue::from_str(v).unwrap()); }
    RuntimeRequest { method, uri: uri.parse::<Uri>().unwrap(), host: "x.example.com".into(), headers, body: Bytes::new() }
}

#[test]
fn serves_files_clean_url_etag_and_head() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path();
    std::fs::create_dir_all(site.join("public/dir")).unwrap();
    std::fs::write(site.join("public/hello.txt"), "hi").unwrap();
    std::fs::write(site.join("public/dir/index.html"), "<h1>dir</h1>").unwrap();
    let files = StaticFiles::new(site, &[StaticMount { prefix: "/static".into(), dir: "public".into() }]).unwrap();
    let r = files.serve(&req(Method::GET, "/static/hello.txt", &[])).unwrap().unwrap();
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, Bytes::from_static(b"hi"));
    assert!(r.headers.contains_key("etag"));
    let etag = r.headers.get("etag").unwrap().to_str().unwrap().to_string();
    let r304 = files.serve(&req(Method::GET, "/static/hello.txt", &[("if-none-match", &etag)])).unwrap().unwrap();
    assert_eq!(r304.status, StatusCode::NOT_MODIFIED);
    assert!(r304.body.is_empty());
    let head = files.serve(&req(Method::HEAD, "/static/hello.txt", &[])).unwrap().unwrap();
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    let clean = files.serve(&req(Method::GET, "/static/dir", &[])).unwrap().unwrap();
    assert_eq!(clean.body, Bytes::from_static(b"<h1>dir</h1>"));
    assert_eq!(files.serve(&req(Method::POST, "/static/hello.txt", &[])).unwrap().unwrap().status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(files.serve(&req(Method::GET, "/static/%2e%2e/site.toml", &[])).unwrap().is_none());
    assert!(files.serve(&req(Method::GET, "/static/a%2f..%2fsecret", &[])).unwrap().is_none());
    assert!(files.serve(&req(Method::GET, "/other", &[])).unwrap().is_none());
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-runtime`
Expected: 编译失败。

- [ ] **Step 3: 实现**

`lib.rs` 定义结构体/枚举/trait（`RuntimeResponse::new(status, body)` 可选辅助）；`StaticFiles::new` 校验 prefix（`/` 开头、非空、不以 `/api` 开头、无 `?/#/\`/NUL/`..`/`//`）、重复 prefix、dir 相对路径存在且是站点内目录（canonicalize 后以 `site_dir_canonical` 开头），按 prefix 长度降序保存。`serve`：先按 URL path 解码（`percent_encoding::percent_decode_str`，非法 UTF-8 或含 `\`/NUL/`..` 段直接返回 None），匹配最长 prefix（前缀边界匹配）；非 GET/HEAD 返回 405 `Allow: GET, HEAD`；否则在绑定目录内依次尝试精确文件、`/index.html`、`path.html`；用 cap-std/目录句柄打开防符号链接逃逸；目录返回 None；读取文件生成 `Content-Type`（`mime_guess`）、`ETag`（mtime nanos + len 十六进制，带引号）、`Last-Modified`（`httpdate`）、`Cache-Control`（`.html` → `no-cache`，其他 `public, max-age=3600`）；`If-None-Match` 匹配 ETag 返回 304 空 body；HEAD 返回同头无 body；读取错误返回 `StaticError::Io`（调用方转 500）。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-runtime`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-runtime
git commit -m "feat: add shared runtime contract and static file service"
```

---

### Task 4: `tessera-js` 核心（Boa worker、路由、ctx、require、Promise、超时）

**Files:**
- Create: `crates/tessera-js/Cargo.toml`, `src/lib.rs`, `src/worker.rs`, `src/module.rs`, `src/context.rs`, `src/response.rs`, `tests/common/mod.rs`, `tests/js_core.rs`

**Interfaces:**
- Consumes: `RuntimeRequest`, `RuntimeResponse`, `RuntimeError`, `SiteRuntime`（tessera-runtime）；`SiteConfig` 由 host 转换为 `JsConfig`
- Produces:
  - `pub struct JsConfig { pub site_id: String, pub site_dir: PathBuf, pub base_url: String, pub asset_version: String, pub settings: serde_json::Map<String, serde_json::Value>, pub runtime_timeout: Duration, pub max_request_body: usize, pub max_response_body: usize }`
  - `pub fn spawn_js_runtime(config: JsConfig) -> Result<Arc<dyn SiteRuntime>, JsError>`
  - `pub enum JsError { Io(String), Syntax(String), Load(String), Runtime(String) }`

- [ ] **Step 1: 写 failing tests**（共享辅助 `tests/common/mod.rs` 定义 `cfg/get/rt`，`tests/js_core.rs` 使用 `mod common; use common::*;`）

```rust
// tests/common/mod.rs
use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use std::time::Duration;
use tessera_runtime::RuntimeRequest;
use tessera_js::JsConfig;

pub fn cfg(dir: &std::path::Path, timeout_ms: u64) -> JsConfig {
    JsConfig {
        site_id: "demo".into(), site_dir: dir.to_path_buf(), base_url: "https://demo.example.com".into(),
        asset_version: "v1".into(), settings: serde_json::json!({"k":"v"}).as_object().unwrap().clone(),
        runtime_timeout: Duration::from_millis(timeout_ms), max_request_body: 1 << 20, max_response_body: 16 << 20,
    }
}
pub fn get(rt: &dyn tessera_runtime::SiteRuntime, uri: &str) -> RuntimeRequest {
    RuntimeRequest { method: Method::GET, uri: uri.parse::<Uri>().unwrap(), host: "demo.example.com".into(), headers: HeaderMap::new(), body: Bytes::new() }
}
pub fn rt(method: Method, uri: &str, body: &str) -> RuntimeRequest {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", "application/json".parse().unwrap());
    RuntimeRequest { method, uri: uri.parse::<Uri>().unwrap(), host: "demo.example.com".into(), headers, body: Bytes::from(body.to_string()) }
}

// tests/js_core.rs
mod common;
use common::*;
use http::{Method, StatusCode};
use tessera_js::spawn_js_runtime;

#[tokio::test]
async fn sync_async_ctx_query_body_and_notfound() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.js"), r#"
      var m = require("./lib/m");
      app.get("/api/hello", function (ctx) { return { m: m.v, q: ctx.query.x, h: ctx.headers["x-test"], s: app.settings.k }; });
      app.post("/api/echo", function (ctx) { return ctx.json(201, { body: ctx.body, text: ctx.bodyText }, { "X-A": "1" }); });
      app.get("/api/async", async function () { return { v: await Promise.resolve(42) }; });
      app.notFound(function (ctx) { return ctx.json(404, { path: ctx.path }); });
    "#).unwrap();
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(dir.path().join("lib/m.js"), "exports.v = 7;").unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let mut r = get(runtime.as_ref(), "/api/hello?x=1");
    r.headers.insert("x-test", "yes".parse().unwrap());
    let resp = runtime.handle(r).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["m"], 7); assert_eq!(body["q"], "1"); assert_eq!(body["h"], "yes"); assert_eq!(body["s"], "v");
    let resp = runtime.handle(rt(Method::POST, "/api/echo", r#"{"a":1}"#)).await.unwrap();
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(resp.headers.get("x-a").unwrap(), "1");
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["body"]["a"], 1);
    let resp = runtime.handle(get(runtime.as_ref(), "/api/async")).await.unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap()["v"], 42);
    let resp = runtime.handle(get(runtime.as_ref(), "/missing")).await.unwrap();
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    runtime.shutdown();
}

#[tokio::test]
async fn load_errors_invalid_returns_and_timeout() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.js"), "app.get(\"/x\", function () { return 1; });").unwrap();
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_ok());
    std::fs::write(dir.path().join("index.js"), "app.get(\"/x\", function () {").unwrap();
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err());
    std::fs::write(dir.path().join("index.js"), "app.get(\"/bad\", function () { return ctx.json(99, \"x\"); });").unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/bad")).await.unwrap();
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    std::fs::write(dir.path().join("index.js"), "app.get(\"/hang\", function () { while (true) {} });").unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 20)).unwrap();
    let err = runtime.handle(get(runtime.as_ref(), "/hang")).await.unwrap_err();
    assert!(matches!(err, tessera_runtime::RuntimeError::Timeout));
    std::fs::write(dir.path().join("index.js"), "app.get(\"/never\", function () { return new Promise(function () {}); });").unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 20)).unwrap();
    let err = runtime.handle(get(runtime.as_ref(), "/never")).await.unwrap_err();
    assert!(matches!(err, tessera_runtime::RuntimeError::Timeout));
    std::fs::write(dir.path().join("index.js"), "app.get(\"/req\", function () { require(\"../escape\"); });").unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/req")).await.unwrap();
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-js`
Expected: 编译失败。

- [ ] **Step 3: 实现**

- worker 线程使用 `std::sync::mpsc` 接收 `JsCommand::Request`/`Shutdown`，`handle` 通过 `tokio::sync::oneshot` 返回；`spawn_js_runtime` 等待初始化结果后才返回 `Arc<dyn SiteRuntime>`。
- 加载时创建 Boa `Context`，安装 prelude JS（`__tessera_dispatch`/`__tessera_outcome`，见 spec 7.1 语义），创建全局 `app` 对象并注册 `baseURL`/`assetVersion`/`settings`（深度冻结通过递归 `Object.freeze`/属性不可写实现）与 `get/post/put/patch/delete/head/options/any`/`notFound`；注册仅加载阶段允许；重复路由/保留路径 `/api/healthz`/非法路径抛错导致加载失败；`app.static`/`even`/`cron`/`ctx.render` 在 Task 5 加入，本任务中若调用它们先报加载错误（或实现最小注册占位不允许）。
- CommonJS `require` 在加载阶段加载相对 `.js` 文件：包装为 `(function(module, exports, require){...})`，缓存按 runtime，循环引用返回当前 exports，真实路径必须在站点根目录内；运行期调用 `require` 抛错；只接受 `./`/`../`；拒绝 `../` 越界/绝对路径/非 `.js`；内置模块在阶段 2 前报错。
- 请求执行：把 `RuntimeRequest` 转为 JS `ctx` 对象（`method/path/host/headers/query/body/bodyText/bodyError`；headers 小写多值 join `, `；query 解码取首值；JSON 解析与失败时 bodyError）；路由匹配精确 path，方法匹配失败返回 405 JSON + `Allow`；未命中 `/api/*` 返回 404 JSON；非 API 未命中调用 notFound（若存在）否则 404 纯文本；`ctx.json`/`ctx.text` 返回内部响应标记对象；直接返回对象/数组/标量转 JSON 200；`undefined/null` 204；状态码 200–599 校验、header 值校验；Promise 用 Boa `run_jobs` 驱动，未 settle 保持 pending 至截止时间，超时返回 `RuntimeError::Timeout`；同步循环通过 Boa `RuntimeLimits`（设置 loop iteration limit = `max(10_000, min(50_000_000, timeout_ms * 1000))`、递归/栈限制）终止并映射超时；错误映射为 500 JSON（非 API 纯文本）并记录 tracing（站点/路由/错误摘要）。
- `JsHandle` 持有 `Arc<Inner>` + `mpsc::Sender`；最后一个 Arc 释放时 drop sender，worker 线程退出；`shutdown()` 发送 Shutdown 并返回。请求处理结果超过 `max_response_body` 返回 500。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-js`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js
git commit -m "feat: add Boa JS site runtime core"
```

---

### Task 5: `tessera-js` 静态目录、模板渲染与定时任务

**Files:**
- Modify: `crates/tessera-js/src/worker.rs`, `src/context.rs`, `src/response.rs`, `Cargo.toml`
- Create: `tests/js_platform.rs`

**Interfaces:**
- Consumes: Task 2 `TemplateSet`/`RenderBase`；Task 3 `StaticFiles`/`StaticMount`；`tests/common/mod.rs`
- Produces: `JsConfig` 不变；`app.static(prefix, dir)`、`app.every(ms, fn)`、`app.cron(expr, fn)`、`ctx.render(template, data?, status?)` 完整行为

- [ ] **Step 1: 写 failing tests**（`tests/js_platform.rs`）

```rust
mod common;
use common::*;
use tessera_js::spawn_js_runtime;

#[tokio::test]
async fn render_static_priority_timers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("templates")).unwrap();
    std::fs::create_dir_all(dir.path().join("public")).unwrap();
    std::fs::write(dir.path().join("templates/home.html"), "{{ base_url }}|{{ title }}|{{ html }}").unwrap();
    std::fs::write(dir.path().join("public/hello.txt"), "file").unwrap();
    std::fs::write(dir.path().join("index.js"), r#"
      var n = 0;
      app.static("/static", "public");
      app.get("/", function (ctx) { return ctx.render("home.html", { title: "T", html: "<b>x</b>" }); });
      app.get("/api/count", function () { return { n: n }; });
      app.get("/static/override", function () { return "route"; });
      app.notFound(function (ctx) { return ctx.text(404, "nf:" + ctx.path); });
      app.every(20, function () { n++; });
    "#).unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let home = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(String::from_utf8(home.body.to_vec()).unwrap(), "https://demo.example.com|T|&lt;b&gt;x&lt;/b&gt;");
    assert_eq!(runtime.handle(get(runtime.as_ref(), "/static/hello.txt")).await.unwrap().body, bytes::Bytes::from_static(b"file"));
    assert_eq!(runtime.handle(get(runtime.as_ref(), "/static/override")).await.unwrap().body, bytes::Bytes::from_static(b"route"));
    let missing = runtime.handle(get(runtime.as_ref(), "/static/missing")).await.unwrap();
    assert_eq!(missing.status, http::StatusCode::NOT_FOUND);
    assert_eq!(missing.body, bytes::Bytes::from_static(b"nf:/static/missing"));
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let count: serde_json::Value = serde_json::from_slice(&runtime.handle(get(runtime.as_ref(), "/api/count")).await.unwrap().body).unwrap();
    assert!(count["n"].as_u64().unwrap() >= 1);
    assert_eq!(runtime.handle(get(runtime.as_ref(), "/static/nope")).await.unwrap().status, http::StatusCode::NOT_FOUND);
    let bad_cron = tempfile::tempdir().unwrap();
    std::fs::write(bad_cron.path().join("index.js"), "app.cron(\"bad\", function(){});").unwrap();
    assert!(spawn_js_runtime(cfg(bad_cron.path(), 2000)).is_err());
    let bad_tpl = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(bad_tpl.path().join("templates")).unwrap();
    std::fs::write(bad_tpl.path().join("templates/bad.html"), "{{ unclosed").unwrap();
    std::fs::write(bad_tpl.path().join("index.js"), "app.get(\"/\", function(ctx){ return ctx.render(\"bad.html\", {}); });").unwrap();
    assert!(spawn_js_runtime(cfg(bad_tpl.path(), 2000)).is_err());
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-js`
Expected: 编译失败或测试失败。

- [ ] **Step 3: 实现**

- 加载阶段收集静态挂载（`AppState.static_mounts`），加载完成后调用 `StaticFiles::new`；`app.static` 参数校验见 spec 6.3，重复/非法 `prefix`/目录越界/目录不存在在加载期报错。
- 加载 `TemplateSet::load(site_dir)`；`ctx.render` 将 JS 对象转换为 `serde_json::Value`（失败抛 JS Error），构造 `RenderBase { base_url, asset_version, current_path: ctx.path, year: UTC 当前年 }`，调用 `TemplateSet::render`，返回 HTML 200（`Content-Type: text/html; charset=utf-8`, `Cache-Control: no-cache`），模板错误→500 通用错误。
- 请求路由优先级：精确方法路由 > `any` 路由 > `StaticFiles::serve`（命中挂载前缀时 405 或静态响应）> `app.notFound` > 404（非 API）/404 JSON（`/api/*`）。静态为 None 且非 API 时调用 notFound。
- 定时任务：worker 维护 `next_due` 列表；`app.every` 校验 ms≥1 整数、`handler` 是函数；`app.cron` 解析 5 段 cron（`*`、列表、范围、步长；范围/边界错误加载失败）；`recv_timeout` 等待下一个 due，到点调用 handler（支持 Promise/job queue），单次执行受 `runtime_timeout` 限制并记录错误后继续；旧 runtime drop/Shutdown 后不再触发。
- 模板/静态文件加载失败使 `spawn_js_runtime` 返回错误（热重载保留旧 runtime 由 host 负责）。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-js`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js
git commit -m "feat: add JS static files, templates and timers"
```

---

### Task 6: `tessera-wasm` 核心（Wasmtime + WASI Preview 2 HTTP 入口）

**Files:**
- Create: `crates/tessera-wasm/Cargo.toml`, `src/lib.rs`, `src/host.rs`, `src/wasi.rs`
- Create: `crates/tessera-wasm/tests/fixtures/guest/Cargo.toml`, `src/lib.rs`, `tests/fixtures/wasi_http_guest.wasm`
- Create: `crates/tessera-wasm/tests/common/mod.rs`, `crates/tessera-wasm/tests/wasm_core.rs`

**Interfaces:**
- Consumes: `RuntimeRequest`, `RuntimeResponse`, `RuntimeError`, `SiteRuntime`（tessera-runtime）；`tessera_config::WasmConfig`
- Produces:
  - `pub struct WasmConfig { pub site_id: String, pub site_dir: PathBuf, pub data_dir: PathBuf, pub wasm: tessera_config::WasmConfig, pub settings: serde_json::Map<String, serde_json::Value>, pub runtime_timeout: Duration, pub max_request_body: usize, pub max_response_body: usize }`
  - `pub fn spawn_wasm_runtime(config: WasmConfig) -> Result<Arc<dyn SiteRuntime>, WasmError>`
  - `pub fn check_wasm_component(path: &Path) -> Result<(), WasmError>`
  - `pub enum WasmError { Io(String), Compile(String), MissingExport(String), Load(String), Runtime(String) }`

- [ ] **Step 1: 创建 WASI HTTP 测试组件并写 failing tests**

前置：`rustup target add wasm32-wasip2`。测试组件使用 `wasi`/`wit-bindgen`（或等价的 `wasm32-wasip2` WIT 生成）实现 `wasi:http/incoming-handler@0.2.0` 的 `handle(request, response_out)`，行为：
- `GET /` → 200 `hello from wasm`
- `GET /echo?x=1` → 200 JSON `{method, path, query, header, body}`
- `GET /status/404` → 404 `not found from wasm`
- `GET /trap` → 触发 trap（`unreachable`/panic）
- `GET /hang` → 无限循环
- `GET /big` → 16 MiB+ 响应（使用 `response_out` body stream 输出）
- 非法/缺失导出组件由 `check_wasm_component` 拒绝。

构建并提交 fixture：`cargo build --manifest-path crates/tessera-wasm/tests/fixtures/guest/Cargo.toml --target wasm32-wasip2 --release --target-dir target`，将生成的 `target/wasm32-wasip2/release/<guest-name>.wasm` 复制到 `crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm`。fixture 的 `Cargo.toml` 加 `[workspace]` 使其不加入主 workspace；不要把 fixture 的 `target/` 或临时 `Cargo.lock` 提交（将 `crates/tessera-wasm/tests/fixtures/guest/Cargo.lock` 加入 `.gitignore` 或删除）。

`tests/common/mod.rs` 提供 `write_fixture`、`req`、`cfg`；`tests/wasm_core.rs` 使用 `mod common; use common::*;` 关键断言：

```rust
// tests/common/mod.rs
use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use tessera_runtime::RuntimeRequest;

pub fn write_fixture(dir: &std::path::Path) {
    std::fs::write(dir.join("index.wasm"), include_bytes!("../fixtures/wasi_http_guest.wasm")).unwrap();
}
pub fn req(method: Method, uri: &str, body: &str) -> RuntimeRequest {
    RuntimeRequest { method, uri: uri.parse::<Uri>().unwrap(), host: "wasm.example.com".into(),
        headers: HeaderMap::new(), body: Bytes::from(body.to_string()) }
}
pub fn cfg(dir: &std::path::Path, timeout_ms: u64) -> tessera_wasm::WasmConfig {
    tessera_wasm::WasmConfig {
        site_id: "wasm".into(), site_dir: dir.to_path_buf(), data_dir: dir.join("data"),
        wasm: Default::default(), settings: Default::default(),
        runtime_timeout: std::time::Duration::from_millis(timeout_ms),
        max_request_body: 1 << 20, max_response_body: 16 << 20,
    }
}

// tests/wasm_core.rs
mod common;
use common::*;
use bytes::Bytes;
use http::{Method, StatusCode};
use tessera_runtime::RuntimeError;

#[tokio::test]
async fn basic_http_and_rebuild_after_trap_or_timeout() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)).unwrap();
    let r = runtime.handle(req(Method::GET, "/", "")).await.unwrap();
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, Bytes::from_static(b"hello from wasm"));
    let r = runtime.handle(req(Method::GET, "/status/404", "")).await.unwrap();
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let err = runtime.handle(req(Method::GET, "/trap", "")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
    assert_eq!(runtime.handle(req(Method::GET, "/", "")).await.unwrap().status, StatusCode::OK);
    let rt2 = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 20)).unwrap();
    let err = rt2.handle(req(Method::GET, "/hang", "")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout));
    assert_eq!(rt2.handle(req(Method::GET, "/", "")).await.unwrap().status, StatusCode::OK);
    let err = runtime.handle(req(Method::GET, "/big", "")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-wasm`
Expected: 编译失败。

- [ ] **Step 3: 实现**

- 共享 `wasmtime::Engine`（`Config::wasm_component_model(true)`, `epoch_interruption(true)`, `consume_fuel(true)` 可选；后台 10ms tick 线程 `engine.increment_epoch()`）。`check_wasm_component`: `Component::new(&engine, bytes)` 后检查组件导出了 `wasi:http/incoming-handler` 接口（通过 `component.component_type`/`export_index` 验证），core module 报 `MissingExport`。
- `spawn_wasm_runtime` 在 worker 线程加载组件、构建 `wasmtime_wasi::WasiCtx`（`inherit_network()` + `allow_ip_name_lookup(true)`，env/settings/fs 在 Task 7 完整接入，本任务先空 context），使用 `wasmtime_wasi_http::p2` 的 linker（添加 incoming/outgoing handlers 与 wasmtime-wasi p2）实例化组件；验证导出 `wasi:http/incoming-handler::handle` 可调用。
- 每请求：在 worker 线程用 `tokio::runtime::Builder::new_current_thread().enable_all().build().block_on(...)` 驱动 Wasmtime async store（或将 worker 线程本身设为 current-thread runtime；`handle` 仍通过 oneshot 返回）；用 `wasmtime_wasi_http::types` 构造 `IncomingRequest`/`IncomingBody`（请求体上限 1 MiB），设置 store epoch deadline = now + runtime_timeout、fuel 重置，调用组件 `incoming-handler::handle(req, response_out)`；从 `ResponseOutparam` 获取 `OutgoingResponse` 并读取 status/headers/body，body 通过流式读取累积上限 16 MiB；超时/trap/超大响应映射为 `RuntimeError::Timeout`/`Failed` 并丢弃实例；成功/失败后下一请求若实例已丢弃则重新实例化。`shutdown` 时丢弃实例并通知 worker 退出；最后一个 handle 释放时 worker 退出。
- 错误输出中文/英文均可但测试只匹配枚举；不 panic。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-wasm`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-wasm
git commit -m "feat: add Wasmtime WASI HTTP component runtime"
```

---

### Task 7: `tessera-wasm` 标准 WASI 能力（网络/文件/环境/config store）

**Files:**
- Modify: `crates/tessera-wasm/src/wasi.rs`, `src/host.rs`, `tests/wasm_core.rs`
- Modify/Create: `crates/tessera-wasm/tests/fixtures/guest/src/lib.rs`、`tests/fixtures/wasi_http_guest.wasm`、`tests/common/mod.rs`
- Create: `crates/tessera-wasm/tests/wasi_caps.rs`

**Interfaces:**
- Consumes: Task 6 `WasmConfig`/`spawn_wasm_runtime`；`tessera_config::{WasmMount, WasmMountSource, flatten_settings}`（`flatten_settings` 在 config crate）；`tests/common/mod.rs` 提供 `get/post` 辅助（可在 Task 7 扩展 common）
- Produces: `WasmConfig` 中 `wasm.env`/`wasm.fs.mounts`/`wasm.max_memory_bytes`/`wasm.fuel`/`settings` 全部生效；WASI Preview 2 标准能力开放规则如 spec 8.2

- [ ] **Step 1: 扩展测试组件并写 failing tests**

guest 新增端点（均通过标准 WASI 实现，禁止自定义宿主导入）：
- `GET /env?key=APP_ENV` → 返回该环境变量值或空字符串；
- `GET /settings?key=apiBase` → 通过 `wasi:config/store` `get` 返回值；`POST /settings` 尝试 `set` 并返回错误；
- `GET /read-public?file=hello.txt` → 读取挂载的 `/public` 文件；
- `POST /write-data?file=out.txt` → 写 `/data` 并返回内容；`POST /write-site` 尝试写 `/public` 返回错误；
- `GET /tcp?host=127.0.0.1&port=PORT` → 通过 `wasi:sockets` TCP 连接、写 `ping`、读回响应并返回；
- `GET /udp?host=127.0.0.1&port=PORT` → 通过 `wasi:sockets` UDP 发送 `ping` 并读取回包；
- `GET /outgoing?url=...` → 通过 `wasi:http/outgoing-handler` GET 目标 URL 并返回状态码与 body。

`tests/common/mod.rs` 增加 `get`/`post` 辅助（`get` = `req(Method::GET, uri, "")`，`post` = `req(Method::POST, uri, body)`）；`tests/wasi_caps.rs` 断言：

```rust
mod common;
use common::*;

#[tokio::test]
async fn caps_env_settings_fs_network_no_restrictions() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("public/hello.txt"), "public-data").unwrap();
    std::fs::write(site.join("index.wasm"), include_bytes!("fixtures/wasi_http_guest.wasm")).unwrap();
    let mut wasm_cfg = tessera_config::WasmConfig::default();
    wasm_cfg.env.insert("APP_ENV".into(), "prod".into());
    wasm_cfg.mounts = vec![
        tessera_config::WasmMount { guest: "/public".into(), source: tessera_config::WasmMountSource::Site, path: "public".into(), writable: false },
        tessera_config::WasmMount { guest: "/data".into(), source: tessera_config::WasmMountSource::Data, path: "cache".into(), writable: true },
    ];
    let settings = serde_json::json!({"apiBase":"https://api.example.com","nested":{"port":5432}}).as_object().unwrap().clone();
    let runtime = tessera_wasm::spawn_wasm_runtime(tessera_wasm::WasmConfig {
        site_id: "wasm".into(), site_dir: site.clone(), data_dir: root.path().join("data/sites/wasm"),
        wasm: wasm_cfg, settings, runtime_timeout: std::time::Duration::from_secs(2),
        max_request_body: 1 << 20, max_response_body: 16 << 20,
    }).unwrap();

    // env 不继承宿主环境；只读配置生效
    let body = runtime.handle(get("/env?key=APP_ENV")).await.unwrap().body;
    assert_eq!(body, bytes::Bytes::from_static(b"prod"));
    assert_eq!(runtime.handle(get("/env?key=PATH")).await.unwrap().body, bytes::Bytes::new());
    assert!(String::from_utf8_lossy(&runtime.handle(get("/settings?key=apiBase")).await.unwrap().body).contains("https://api.example.com"));
    assert!(String::from_utf8_lossy(&runtime.handle(get("/settings?key=nested.port")).await.unwrap().body).contains("5432"));
    assert_ne!(runtime.handle(post("/settings", "")).await.unwrap().status, http::StatusCode::OK);

    // 文件挂载：site 只读、data 可写、逃逸拒绝
    assert_eq!(runtime.handle(get("/read-public?file=hello.txt")).await.unwrap().body, bytes::Bytes::from_static(b"public-data"));
    assert!(runtime.handle(post("/write-data?file=a.txt", "x")).await.unwrap().status.is_success());
    assert_ne!(runtime.handle(post("/write-site", "x")).await.unwrap().status, http::StatusCode::OK);
    assert_ne!(runtime.handle(get("/read-public?file=../../site.toml")).await.unwrap().status, http::StatusCode::OK);

    // TCP/UDP/HTTP 出站：本地回环/内网不设限
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tcp_port = tcp.local_addr().unwrap().port();
    tokio::spawn(async move { if let Ok((mut s, _)) = tcp.accept().await { use tokio::io::{AsyncReadExt, AsyncWriteExt}; let mut b = [0u8; 16]; let n = s.read(&mut b).await.unwrap(); s.write_all(&b[..n]).await.unwrap(); } });
    assert_eq!(runtime.handle(get(&format!("/tcp?host=127.0.0.1&port={tcp_port}"))).await.unwrap().body, bytes::Bytes::from_static(b"ping"));
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_port = udp.local_addr().unwrap().port();
    tokio::spawn(async move { let mut b = [0u8; 16]; if let Ok((n, peer)) = udp.recv_from(&mut b).await { let _ = udp.send_to(&b[..n], peer).await; } });
    assert_eq!(runtime.handle(get(&format!("/udp?host=127.0.0.1&port={udp_port}"))).await.unwrap().body, bytes::Bytes::from_static(b"ping"));

    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_port = http.local_addr().unwrap().port();
    tokio::spawn(async move { if let Ok((mut s, _)) = http.accept().await { use tokio::io::{AsyncReadExt, AsyncWriteExt}; let mut buf = [0u8; 512]; let _ = s.read(&mut buf).await; let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await; } });
    let resp = runtime.handle(get(&format!("/outgoing?url=http://127.0.0.1:{http_port}/"))).await.unwrap();
    assert!(String::from_utf8_lossy(&resp.body).contains("ok"));
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-wasm`
Expected: 新端点/能力断言失败。

- [ ] **Step 3: 实现**

- 在 worker 构建 WasiCtx：`inherit_network()`、`allow_ip_name_lookup(true)`（不做任何地址校验回调限制）；`[wasm.env]` 逐项 `.env(k, v)`，不调用 `inherit_env`；args 为空；stdin 空；stdout/stderr 接入自定义捕获流（写入 `tracing`，单请求累计 ≤64 KiB 后丢弃并标记截断）；stdout/stderr 不暴露 terminal 接口。
- 文件系统：按 `wasm.fs.mounts` 解析绝对/相对根：`Site` 源为 `site_dir.join(path)`，canonicalize 后必须位于 site_dir 内且必须存在；`Data` 源为 `data_dir.join(path)`，`create_dir_all` 后 canonicalize 并必须位于 data_dir 内（`data_dir` 由 host 传 `data_dir/sites/<id>`）；用 `wasmtime_wasi::DirPerms`/`FilePerms` 构建只读/读写 preopen，guest 路径使用 mount.guest（必须 `/` 开头、无 `..`、唯一）；mounts 为空则无 preopen。`site` 源若 `writable=true` 直接返回 `WasmError`（config 已校验，双重防御）。
- `[settings]`：用 `tessera_config::flatten_settings` 生成 `BTreeMap`，用 `wasmtime_wasi_config::WasiConfig`/`add_to_linker` 注册只读 config store（`get`/`get-all` 返回扁平值，`set`/`delete` 返回只读错误）。
- 内存/超时：`StoreLimitsBuilder::new().memory_size(max_memory_bytes).build()` 设置 `Store::limiter`；`fuel` 在每次调用前 `set_fuel`，epoch deadline 绑定 `runtime_timeout`；实例 trap/超时丢弃重建；`/exit` 等 `wasi:cli/exit` 由 wasmtime-wasi 转为 trap/exit error，映射为 `RuntimeError::Failed` 且重建实例，不退出宿主进程。
- `wasmtime-wasi-http` 默认 outgoing handler 允许任意目标；确认 loopback/private 可用。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-wasm`
Expected: PASS（Windows 下如果有权限/端口问题需重试，测试使用系统分配端口）。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-wasm
git commit -m "feat: add standard WASI capabilities for Wasm sites"
```

---

### Task 8: `tessera-host` 核心（registry、HTTP 路由、中间件、healthz）

**Files:**
- Create: `crates/tessera-host/Cargo.toml`, `src/lib.rs`, `src/registry.rs`, `src/router.rs`, `src/middleware.rs`, `tests/host_core.rs`（dev-dependencies: `tempfile`, `tower` features `util`）

**Interfaces:**
- Consumes: `tessera-config`、`tessera-runtime`、`tessera-js::spawn_js_runtime`、`tessera-wasm::spawn_wasm_runtime`、`tessera-template`
- Produces:
  - `pub struct HostConfig { pub listen: SocketAddr, pub base_url: Option<String>, pub sites_root: PathBuf, pub data_dir: PathBuf, pub trust_proxy: bool, pub version: String, pub watch_debounce: Duration }`
  - `pub struct Host { /* private */ }`
  - `pub fn build_host(config: HostConfig) -> Result<Host, HostError>`
  - `impl Host { pub fn router(&self) -> axum::Router; pub fn shutdown(&self); pub async fn serve(self, shutdown: impl std::future::Future<Output = ()> + Send + 'static) -> Result<(), HostError>; }`
  - `pub enum HostError { Config(String), Io(String), Bind(String) }`
  - `pub fn normalize_host(raw: &str) -> String`

- [ ] **Step 1: 写 failing tests**（`tests/host_core.rs`）

```rust
#[tokio::test]
async fn routes_sites_default_healthz_redirect_and_errors() {
    let root = tempfile::tempdir().unwrap();
    let sites = root.path().join("sites");
    let a = sites.join("sitea"); let b = sites.join("siteb");
    std::fs::create_dir_all(&a).unwrap(); std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join("site.toml"), "id=\"sitea\"\nbase_url=\"https://a.example.com\"\ndefault=true\n[[domains]]\nhost=\"a.example.com\"\n").unwrap();
    std::fs::write(a.join("index.js"), "app.get(\"/api/who\", function(){ return { site: \"a\" }; }); app.notFound(function(ctx){ return ctx.text(404, \"nf\"); });").unwrap();
    std::fs::write(b.join("site.toml"), "id=\"siteb\"\nbase_url=\"https://b.example.com\"\n[[domains]]\nhost=\"b.example.com\"\n").unwrap();
    std::fs::write(b.join("index.js"), "app.get(\"/\", function(){ return \"b\"; });").unwrap();
    let host = tessera_host::build_host(tessera_host::HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(), base_url: Some("https://a.example.com".into()),
        sites_root: sites, data_dir: root.path().join("data"), trust_proxy: false,
        version: "2.0.0".into(), watch_debounce: std::time::Duration::from_millis(50),
    }).unwrap();
    let app = host.router();
    use tower::ServiceExt;
    let req = |host: &str, uri: &str| {
        axum::http::Request::builder().uri(uri).header("host", host).body(axum::body::Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req("a.example.com", "/api/who")).await.unwrap();
    assert_eq!(resp.status(), 200);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    assert_eq!(&bytes[..], br#"{"site":"a"}"#);
    let resp = app.clone().oneshot(req("a.example.com", "/api/healthz")).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(v["service"], "tessera"); assert_eq!(v["version"], "2.0.0");
    let resp = app.clone().oneshot(req("unknown.example.com", "/api/who")).await.unwrap();
    assert_eq!(resp.status(), 200); // default sitea
    let mut req = req("a.example.com", "/api/who");
    req.headers_mut().insert("x-forwarded-proto", "http".parse().unwrap());
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), 301);
    assert_eq!(resp.headers().get("location").unwrap(), "https://a.example.com/api/who");
    let resp = app.clone().oneshot(req("a.example.com", "/api/nope")).await.unwrap();
    assert_eq!(resp.status(), 404);
    assert_eq!(resp.headers().get("content-type").unwrap(), "application/json; charset=utf-8");
    assert_eq!(resp.headers().get("x-content-type-options").unwrap(), "nosniff");
    host.shutdown();
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-host`
Expected: 编译失败。

- [ ] **Step 3: 实现**

- `normalize_host`: 小写、去端口（IPv6 方括号保留处理）、去末尾 `.`，空/非法返回空。
- `SiteRegistry`：扫描 `sites_root` 下直接子目录（目录名排序），`load_site_config`；仅目录名排序先到先得；解析配置失败记录 ERROR 并跳过；配置有效但 `spawn_js_runtime`/`spawn_wasm_runtime` 失败记录 ERROR，保存为 `SiteEntry { config, runtime: None, error }`，其 `domains` 仍占 Host 路由，请求返回 503；重复 id/host 或额外 `default=true` 拒绝并记录 ERROR；生成 `hosts: HashMap<String, Arc<SiteSlot>>` 与 `default_slot: Option<Arc<SiteSlot>>`。
  - JS 站点：`asset_version` 由 host 对 `public/**` 计算（SHA-256 前 16 hex，按相对路径排序，无 public 为空）；调用 `spawn_js_runtime`；Wasm 站点构造 `WasmConfig`（`data_dir = data_dir/sites/<id>`，`wasm` 来自 config，`settings` 来自 config）；`Host::new/build_host` 先扫描加载（同步；Wasm/JS 初始化完成后返回）。
- `router`: Axum `Router::new().fallback(handler)`；process:
  1. 读取 `Method`/`Uri`/headers；Host 取 `Host` header（缺省用 uri authority 或空），`normalize_host`；
  2. `/api/healthz`：GET/HEAD 200 JSON `{"ok":true,"service":"tessera","version":config.version,"time":RFC3339}`；其他方法 405 `Allow: GET, HEAD`（在重定向/路由前）；
  3. 重定向：取请求 `X-Forwarded-Proto` == http 且存在 https base URL（`config.base_url` 优先，否则匹配站点 `base_url` 若 https）；目标 = base 去尾斜杠 + uri path_and_query；GET/HEAD 301，其他 308；
  4. 匹配站点 runtime；RuntimeRequest 构造（`uri` 含 path/query，`headers` 原样，body 读取 `axum::body::to_bytes(..., max=1MiB+1)`，超过→413 JSON（API）或纯文本，body 太大不调用 runtime）；
  5. 无 runtime → 503；调用 `runtime.handle(req).await` 映射结果：
     - Ok → 响应转换（过滤 hop-by-hop header? 输出 response，禁止 runtime 设置 `Connection`/`Transfer-Encoding`? 简单移除 hop-by-hop；检查 body ≤16MiB 否则 500）；基础安全头若缺失则添加 `X-Content-Type-Options: nosniff`、`X-Frame-Options: SAMEORIGIN`、`Referrer-Policy: strict-origin-when-cross-origin`；
     - Err Timeout → 504 JSON `{"ok":false,"error":"处理超时"}`（`/api/*`）或纯文本 504；
     - Err Unavailable → 503 JSON/纯文本；
     - Err Failed/InvalidResponse → 500 JSON `{"ok":false,"error":"接口处理失败"}`（API）或纯文本 500；
  6. 无 Host 匹配且无默认站点：`/api/*` → 404 JSON `{"ok":false,"error":"接口不存在"}`，其余纯文本 404。
  - gzip：用 `tower_http::CompressionLayer`（默认压缩文本响应，流式不整体缓冲）；错误响应也走中间件。
  - `serve`: `TcpListener::bind(config.listen)` + `axum::serve` with graceful shutdown future；`shutdown` 调用 registry stop（停止 watcher、shutdown runtimes）。
  - `host.shutdown_for_test()` 方法（cfg(test) 或 public(crate)? 测试为 integration 需 `pub fn shutdown_for_test`? 用 `pub fn shutdown(&self)` 公开，CLI/测试可用）。
- 日志：每请求 tracing info 字段 site/method/host/path/status/duration；不记录 body/headers。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-host`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-host
git commit -m "feat: add multi-site host router and registry"
```

---

### Task 9: `tessera-host` 热重载、站点发现与在途请求语义

**Files:**
- Create: `crates/tessera-host/src/reload.rs`
- Modify: `crates/tessera-host/src/{registry,lib}.rs`, `Cargo.toml`
- Create: `crates/tessera-host/tests/host_reload.rs`

**Interfaces:**
- Consumes: Task 8 `HostConfig`/registry；`notify`
- Produces: `notify` watcher 线程、200ms debounce、站点重扫、成功原子替换、失败保留旧 runtime、旧 runtime 在途引用释放后关闭

- [ ] **Step 1: 写 failing tests**

- 新建 temp sites，启动 host `router()`；初始 `GET /` 返回 `v1`；修改 `index.js` 返回 `v2`，用 `tokio::time::sleep(300ms)`/轮询最多 3s 直到响应 `v2`。
- 修改 `index.js` 为语法错误，等待 > debounce，再请求仍为 `v2`（旧 runtime 保留），修复后恢复新响应。
- 修改 `site.toml` 新增 domain 后该新 Host 可用旧 Host 仍可用（配置重载）；删除站点目录后 Host 返回 404（无默认站点）且旧 runtime 不再服务；未知 Host 触发重扫发现随后新建的 site 目录（无需重启）并返回新站点内容。
- 用 `tokio::sync::oneshot` 假 runtime 测试在途请求：构造 registry 单元测试或 host 内部测试，确保 replace 时旧 `Arc<TestRuntime>` 被请求持有，请求完成后才 drop；新请求使用新 runtime；不提前 shutdown 旧实例。
- 删除 `site.toml` 停止 watcher/runtime。

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera-host`
Expected: 新测试失败。

- [ ] **Step 3: 实现**

- `notify::recommended_watcher` 递归监听 `sites_root` 与每个站点目录，事件通过 channel 汇聚到一个 reload 线程，200ms debounce（`config.watch_debounce`，测试可设 50ms）；处理 `site.toml`/`index.js`/`index.wasm`/`lib/**`/`templates/**`/`public/**` 变化。测试关键断言示例：
  ```rust
  // Host router 请求辅助（见 Task 8 test）
  // 初始 GET /api/ver -> "v1"；修改 index.js 返回 "v2" 后，轮询最多 3s 断言变为 "v2"；
  // 将 index.js 写成语法错误并等待 300ms 后仍返回 "v2"；
  // 新建 sites/late/{site.toml,index.js}，请求 Host late.example.com 触发重扫后返回 200；
  // 删除 sites/late 后请求返回 404（无默认站点时）；使用假 SiteRuntime + oneshot
  // 证明旧 runtime Arc 在在途请求完成前保持存活、新请求走新 runtime。
  ```
- 重载单个站点：调用 `load_site_config` + 构建新 runtime（在 registry 写锁外），成功则原子替换 slot 的 `runtime = Some(Arc)`（旧 Arc 由在途请求持有，drop 后 worker 退出；不主动等待/阻塞）；失败记录 ERROR 并保留旧 runtime；同一失败指纹只记一次 ERROR。
- 未知 Host 请求触发 `rescan`（最多每秒一次，`std::sync::OnceLock/Mutex<Instant>` 或原子），加载新增目录/移除删除目录；重复/冲突规则同 Task 8。
- Host Drop/shutdown 停止 watcher 线程（channel closed + join 有界）并 shutdown 所有 runtime；确保 `Host::serve` 退出后 watcher 停止。
- 测试确保在替换/删除时旧请求正常完成、新请求行为正确、无 panic。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera-host`
Expected: PASS（热重载测试允许轮询等待最长 3s，避免固定 sleep 脆弱）。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-host
git commit -m "feat: add site hot reload and discovery"
```

---

### Task 10: `tessera` CLI、`check` 与 `serve`

**Files:**
- Create: `crates/tessera/Cargo.toml`（含 dev-dependency `tempfile`）, `src/main.rs`, `tests/cli.rs`
- Modify: `crates/tessera-js/src/lib.rs`（新增 `check_js_syntax`）、`crates/tessera-wasm/src/lib.rs`（`check_wasm_component` 已完成）、`crates/tessera-host/src/lib.rs`（可选 `check_site` 辅助）
- Modify: root `Cargo.toml`（无需，glob）

**Interfaces:**
- Consumes: `tessera-config`、`tessera-template`、`tessera-js`、`tessera-wasm`、`tessera-host`、clap/tracing
- Produces:
  - `pub fn tessera_js::check_js_syntax(site_dir: &Path) -> Result<(), JsError>`：读取 `index.js` 与 `lib/**/*.js`，用 Boa parser/compile 检查语法（不执行）
  - CLI：`tessera [serve] [--config PATH] [--listen ADDR] [--sites-dir PATH] [--data-dir PATH] [--base-url URL] [--trust-proxy]`、`tessera check [--config PATH] [--sites-dir PATH] [--site PATH]`、`tessera --version`

- [ ] **Step 1: 写 failing CLI 测试**（`tests/cli.rs`）

```rust
use std::process::Command;

fn bin() -> Command { Command::new(env!("CARGO_BIN_EXE_tessera")) }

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
    std::fs::write(site.join("site.toml"), "id=\"bad\"\nbase_url=\"http://bad.example.com\"\n[[domains]]\nhost=\"bad.example.com\"\n").unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("index.js") && err.contains("index.wasm"));

    // 合法 JS 站点 check 通过
    std::fs::remove_file(site.join("index.wasm")).unwrap();
    std::fs::write(site.join("index.js"), "app.get(\"/\", function(){ return \"ok\"; });").unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));

    // 非法 JS 语法 check 失败
    std::fs::write(site.join("index.js"), "app.get(\"/\", function() {").unwrap();
    let out = bin().args(["check", "--site"]).arg(&site).output().unwrap();
    assert!(!out.status.success());
}
```

- [ ] **Step 2: 运行失败测试**

Run: `cargo test -p tessera`
Expected: 编译失败（binary/crate 不存在）。

- [ ] **Step 3: 实现**

- `crates/tessera/Cargo.toml` 依赖 `clap`/`tokio`/`tracing-subscriber`/`tessera-*`。
- `main.rs`：clap derive 定义 `Cli`（`--version` 输出版本 `tessera 2.0.0`，用 `version` 属性和 `name="tessera"`；默认子命令 `serve`）；配置解析：显式 `--config` 必须存在并 `load_app_config`；否则若 `<exe_dir>/config.toml` 存在则加载，否则 `default_app_config(exe_dir)`；应用 CLI 覆盖（listen/base_url/sites_dir/data_dir/trust_proxy；`--sites-dir`/`--data-dir` 相对当前目录解析为绝对/保持 PathBuf；`--listen`/`--base-url` 用与 config 相同校验）；`serve` 初始化 `tracing_subscriber`（stderr），构造 `HostConfig`（version=`env!("CARGO_PKG_VERSION")`，watch debounce 200ms），`build_host`，日志打印启动 addr/sites_root/data_dir/version，`host.serve(shutdown_signal())`，Ctrl-C/SIGTERM（unix signal）触发优雅关闭；所有错误打印 `tessera: <error>` 到 stderr 并 exit 1。
- `check`：`--site DIR` 时校验单站点（`load_site_config`；JS 调 `check_js_syntax`，Wasm 调 `check_wasm_component`；`TemplateSet::load` 校验模板）；否则加载应用配置并扫描 `<sites-root>/*` 所有目录逐个校验，收集错误输出 stderr，任一失败 exit 1；成功输出 `check ok: N site(s)` 到 stdout。不访问网络，不执行 JS/Wasm。
- `tessera-js::check_js_syntax`: 遍历 `index.js` 与 `lib/**/*.js` 普通文件，读取并对每个文件调用 Boa 编译/解析（CJS 包装后 `Script::parse` 或 Boa parser），语法错误返回 `JsError::Syntax`；不执行代码。
- `serve` 错误日志/启动日志格式含 `version=... addr=... sites_root=... data_dir=...`。

- [ ] **Step 4: 运行测试通过**

Run: `cargo test -p tessera`
Expected: PASS；`cargo run -p tessera -- --version` 输出 `tessera 2.0.0`。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera
git commit -m "feat: add tessera CLI with serve and check"
```

---

### Task 11: 移除 Go 实现、切换构建脚本与 README

**Files:**
- Delete: 所有 Go 源码与测试（`*.go`）、`go.mod`、`go.sum`、旧 `dist/**`
- Modify: `build.ps1`、`.gitignore`、`README.md`
- Keep: `sites/guizhouxinfu/`（阶段 5 迁移）、`docs/superpowers/specs` 与 `docs/superpowers/plans`

**Interfaces:**
- Consumes: Tasks 1–10 的 Cargo workspace
- Produces: `build.ps1` 调用 `cargo build --release --locked` 并复制当前平台二进制到 `dist/`；README 描述 Rust 实现、boilerplate 构建/运行命令（`cargo build --release`、`cargo run -p tessera -- check ...`）；仓库无 Go 文件

- [ ] **Step 1: 删除 Go 与旧构建产物**

```bash
git rm -r --cached dist 2>/dev/null || true
# 删除工作区未跟踪的旧 dist 内容（target/ 由 .gitignore 忽略）
rm -rf dist
git rm go.mod go.sum
# 删除所有 Go 源码/测试（保留工作区其他文件）
Get-ChildItem -Recurse -Filter *.go | Remove-Item   # PowerShell；或 git rm 全部 .go
```

`.gitignore` 增加 `/target/`、`/dist/`（保留现有数据/缓存忽略项）。

- [ ] **Step 2: 重写 `build.ps1`**

```powershell
param([switch]$DebugMode)
$ErrorActionPreference = "Stop"
if ($DebugMode) { cargo build --locked } else { cargo build --release --locked }
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
New-Item -ItemType Directory -Force -Path "dist" | Out-Null
$exe = if ($env:OS -eq "Windows_NT") { "target/release/tessera.exe" } else { "target/release/tessera" }
$name = if ($env:OS -eq "Windows_NT") { "dist/tessera-windows-amd64.exe" } else { "dist/tessera-$($IsLinux ? 'linux' : 'macos')-$(rustc -vV | Select-String 'host:' | ForEach-Object { ($_ -split ' ')[-1] })" }
Copy-Item $exe $name -Force
Write-Host "Built $name"
```

> 实现时用兼容 PowerShell 5.1 的写法（避免 `$IsLinux` 三元运算符），Windows 下固定 `dist/tessera-windows-amd64.exe`，Unix 下用 `uname -m` 组合 `dist/tessera-<os>-<arch>`；脚本仅构建当前平台。

- [ ] **Step 3: 更新 README**

将 README 中 Go 相关说明改为 Rust 实现：技术栈（Rust/Tokio/Axum/Boa/Wasmtime/MiniJinja）、构建（`cargo build --release` 或 `.\build.ps1`）、站点入口 `index.js`/`index.wasm`、WASI Preview 2 标准能力（`wasi:http`、`wasi:sockets` 默认开放无限制、`wasi:filesystem` 仅显式 mounts、`wasi:config/store` 映射 `[settings]`）、`tessera check`/`serve` CLI、移除 `-generate` 与 Go 环境变量说明；保持精简。

- [ ] **Step 4: 最终验证**

Run:
```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
```
Expected: 全部通过；`target/release/tessera.exe --version` 输出 `tessera 2.0.0`；`rg -n "go\.mod|go run|go build|xinfu-site" --glob '!target/**' --glob '!dist/**' .` 无匹配（除历史 docs 外，如需要把历史 docs 中的旧命令保留为历史记录则允许）。

- [ ] **Step 5: Commit**

```bash
git add -A
git commit -m "refactor!: replace Go host with Rust phase 1 implementation"
```
