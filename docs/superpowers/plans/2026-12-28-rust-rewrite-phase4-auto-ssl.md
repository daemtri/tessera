# Tessera Rust Phase 4（自动 SSL）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Rust `tessera` 中恢复并替代旧 Go 版自动 SSL：ACME DNS-01 签发/续期，Aliyun/DNSPod DNS，Aliyun ALB/local 部署，兼容现有 `acme-account.key` 与 `ssl-state.json` v2，并接入 `serve`/`check`。

**Architecture:** 新增独立 crate `tessera-ssl`，按 targets/state/dns/acme/deploy/manager 分层；DNS provider、部署驱动、ACME issuer 通过 trait 注入测试替身；`tessera serve` 后台运行巡检任务，`tessera check` 离线校验全局 ALB 默认证书规则。

**Tech Stack:** Rust edition 2024, tokio, async-trait, instant-acme 0.8.6 (`hyper-rustls`+`ring`+`rcgen`), reqwest 0.12 (rustls), hickory-proto 0.26, x509-parser 0.18, time 0.3, axum (tests), tempfile (tests).

**Spec:** `docs/superpowers/specs/2026-12-28-rust-rewrite-phase4-auto-ssl-design.md`

## Global Constraints

- Rust edition 2024，`rust-version = "1.98"`；workspace 版本 `2.0.0`；每个任务若更新 `Cargo.lock` 必须与代码一起提交，后续构建使用 `--locked`。
- 不使用环境变量读取任何配置或凭据；SSL 凭据只来自 `site.toml` 内联字段；`[acme]` 只来自 `config.toml`；不新增 CLI 密钥参数。
- 日志/错误不得包含 AK/SK、SecretId/SecretKey、DSN、ACME 账户私钥、证书私钥/完整链、HTTP 请求体/签名参数、完整云 API 响应体；`IssuedCertificate`/`SslTarget` 不实现会泄露内容的 `Debug` 输出。
- 复用现有生产兼容格式：`data/acme-account.key`（PKCS#8 PEM P-256，0600，存在时不得覆盖）、`data/ssl-state.json`（v2，字段名与目标 key 不变，旧状态可缺 `deploy_driver`/`deploy_region`）。
- 默认值：续期阈值 30 天（`30 * 24h`）、巡检间隔 12 小时、TXT 等待总超时 2m/轮询 2s/单次 DNS 查询 5s、ACME 订单超时 3m、HTTP 超时 30s、TXT 清理 15s、ALB 轮询 2s/等待 60s、分页上限 100 页。
- 遇到证书目标/签发/同步失败只记录日志并继续其他目标，不退出 HTTP 服务；全局 ALB listener default 规则错误时 `serve` 记录 ERROR 并跳过自动 SSL；`tessera check` 离线校验失败返回非零。
- 测试不访问真实外网（ACME/Aliyun/DNSPod/公网 DNS）；使用 mock、fake HTTP server、fake `instant_acme::HttpClient`。所有既有测试必须继续通过。
- 保持 Cargo 跨平台构建；`instant-acme`/`reqwest` 使用 `ring` 后端（不得启用 aws-lc C/CMake）；Linux musl 交叉构建使用 `cargo zigbuild --release --locked --target x86_64-unknown-linux-musl`。

## Review Focus

- **取消/失败/超时后 TXT 清理**：ACME 添加 TXT 后若验证失败、超时或收到取消信号，必须仍删除本次创建的全部 TXT（独立 15s 超时），不能遗留验证记录；测试落在 Task 7/8。
- **旧状态与账户密钥兼容**：缺 `deploy_driver`/`deploy_region` 的 v2 状态、现有 PKCS#8 `acme-account.key` 必须直接复用并视为有效，不重签、不覆盖密钥；测试落在 Task 2/7/8/9。
- **Provision 成功但 Sync 失败 / previous 清理安全**：新状态必须先保存再 Sync，下周期只重试 Sync 不重复签发；previous 仅在不等于默认、不被其他目标使用、不是新证书时才解绑；测试落在 Task 5/9。
- **云 API 错误与脱敏**：Aliyun/DNSPod 返回 HTTP 非 2xx、Code/Response.Error、缺字段或超长响应时返回安全摘要错误，错误文本/日志不出现凭据或请求参数；测试落在 Task 3/4/5。
- **Local 原子替换与权限**：本地部署写入临时文件并 fsync、备份旧对、替换失败回滚，Unix 权限目录 0700/cert 0644/key 0600；指纹不匹配或私钥缺失触发重签；测试落在 Task 6。

---

## File Structure

- 根 `Cargo.toml`：补充 `tessera-ssl` 所需 workspace 依赖；`tokio-util` 增加 `sync` 特性；新增 `time` workspace 依赖。
- 新增 `crates/tessera-ssl/`：
  - `Cargo.toml`
  - `src/lib.rs`：公共导出（`SslError`, `SslTarget`, `SslTargetsError`, `collect_targets`, `SslManager`, `SslManagerConfig`, `TargetError`）
  - `src/targets.rs`：目标聚合与全局 ALB 默认证书校验
  - `src/state.rs`：`ssl-state.json` v2 读写、原子保存
  - `src/test_support.rs`（`#[cfg(test)]`）：fake HTTP server 辅助
  - `src/dns/mod.rs`：`DnsProvider`、`DnsProviderFactory`、默认 provider 解析
  - `src/dns/aliyun.rs`：Aliyun RPC v1 客户端（Alidns + CAS + ALB）与 Aliyun DNS provider
  - `src/dns/dnspod.rs`：DNSPod TC3 客户端与 provider
  - `src/dns/txt.rs`：权威 NS TXT 查询（hickory-proto + UDP）与交集查询
  - `src/deploy/mod.rs`：`IssuedCertificate`、`CertificateDeployer`、`DeployerFactory`
  - `src/deploy/aliyun_alb.rs`：CAS 上传 + ALB 默认/SNI 同步、轮询与清理
  - `src/deploy/local.rs`：本地证书原子部署与指纹校验
  - `src/acme.rs`：账户密钥、challenge 映射、TXT 清理、`AcmeIssuer` 与 `CertificateIssuer`
  - `src/manager.rs`：`SslManager`、状态机、巡检循环、取消
  - `tests/targets.rs`：目标聚合集成测试
- 修改 `crates/tessera/Cargo.toml`：依赖 `tessera-ssl`、`tokio-util`。
- 修改 `crates/tessera/src/main.rs`：`serve` 后台 SSL 任务/取消/有界等待；`check` 全局证书校验；`tests/cli.rs` 增加测试。
- 修改 `README.md`：阶段 4 文档。

---

### Task 1: `tessera-ssl` crate 骨架与证书目标聚合

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/tessera-ssl/Cargo.toml`
- Create: `crates/tessera-ssl/src/lib.rs`
- Create: `crates/tessera-ssl/src/targets.rs`
- Create: `crates/tessera-ssl/src/test_support.rs`
- Test: `crates/tessera-ssl/tests/targets.rs`

**Interfaces:**
- Produces:
  - `pub struct SslTarget { pub id: String, pub site_id: String, pub name: String, pub domains: Vec<String>, pub zone: String, pub dns: DnsConfig, pub deploy: DeployConfig }`（`Clone, PartialEq, Eq`；不派生 `Debug`）
  - `pub enum SslError { Io(String), State(String), Acme(String), Dns(String), Deploy(String), Cancelled }`（`thiserror::Error`）
  - `pub enum SslTargetsError { SitesRoot { path: PathBuf, message: String }, InvalidListenerDefaults { listener_id: String, defaults: usize } }`（`Debug/Error/PartialEq/Eq`）
  - `pub fn collect_targets(app: &AppConfig) -> Result<Vec<SslTarget>, SslTargetsError>`

- [ ] **Step 1: 加依赖并写 failing 目标聚合测试**

在根 `Cargo.toml` 的 `[workspace.dependencies]` 增加（保留现有项）：
```toml
base64 = "0.22"
hickory-proto = "0.26"
hmac = "0.12"
instant-acme = { version = "0.8.6", default-features = false, features = ["hyper-rustls", "ring", "rcgen"] }
rand = "0.9"
rcgen = "0.14"
reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls-webpki-roots"] }
rustls-pki-types = "1"
sha1 = "0.10"
time = { version = "0.3", features = ["formatting", "parsing", "serde"] }
x509-parser = "0.18"
```
并将 `tokio-util` 改为 `features = ["io", "rt", "sync"]`。

创建 `crates/tessera-ssl/Cargo.toml`：
```toml
[package]
name = "tessera-ssl"
version.workspace = true
edition.workspace = true
rust-version.workspace = true

[dependencies]
async-trait.workspace = true
base64.workspace = true
hickory-proto.workspace = true
hmac.workspace = true
instant-acme.workspace = true
percent-encoding.workspace = true
rand.workspace = true
reqwest.workspace = true
rustls-pki-types.workspace = true
serde.workspace = true
serde_json.workspace = true
sha1.workspace = true
sha2 = "0.10"
tessera-config = { path = "../tessera-config" }
thiserror.workspace = true
time.workspace = true
tokio.workspace = true
tokio-util.workspace = true
tracing.workspace = true
url.workspace = true
x509-parser.workspace = true

[dev-dependencies]
axum.workspace = true
bytes.workspace = true
http.workspace = true
http-body-util.workspace = true
rcgen.workspace = true
tempfile.workspace = true
```

先写 `tests/targets.rs`（辅助 `write_site(root, dir, name, cert_toml)` 写 `index.js` 与扁平 `site.toml`）：
```rust
#[test]
fn collects_targets_in_deterministic_order_with_domain_rules() {
    // site zeta: default ALB cert "web" bound to zeta.example.com; extra_domains ["*.zeta.example.com"]; listener lsn-a
    // site alpha: local cert "localcert"; listener-free
    // assert ids == ["zeta/web", "alpha/localcert"] (default ALB first, then others)
    // assert zeta target domains == ["zeta.example.com", "*.zeta.example.com"]
    // assert target.dns/provider/zone/deploy copied verbatim
}

#[test]
fn validates_global_alb_listener_defaults() {
    // same listener with 1 default => Ok
    // same listener with 0 default => Err(InvalidListenerDefaults { listener_id: "lsn-a", defaults: 0 })
    // same listener with 2 default => Err(... defaults: 2)
    // two different listeners each 1 default => Ok
    // Local targets without ALB do not affect the check
}

#[test]
fn skips_invalid_site_directories_and_missing_roots_fail() {
    // invalid site dir (bad site.toml / missing index.js) is skipped; valid sibling still collected
    // app.sites.root pointing to missing path => Err(SitesRoot { .. })
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl`
Expected: 编译失败/测试不存在（crate 尚未实现）。

- [ ] **Step 3: 实现 lib.rs、targets.rs、test_support.rs**

- `src/lib.rs` 导出 `targets` 模块与 `SslError`/`SslTarget`/`SslTargetsError`/`collect_targets`；添加 `#[cfg(test)] pub(crate) mod test_support;`。
- `src/test_support.rs` 提供：
  ```rust
  #[cfg(test)]
  pub(crate) async fn spawn_http(router: axum::Router) -> (String, tokio::task::JoinHandle<()>)
  ```
  绑定 `127.0.0.1:0`，返回 `http://<addr>` 与 spawn 句柄。
- `src/targets.rs`：
  - `collect_targets` 读取 `app.sites.root` 的目录项：`read_dir` 失败返回 `SitesRoot`；仅处理目录并按文件名排序。
  - 对每个目录调用 `tessera_config::load_site_config(dir)`；失败时 `tracing::warn!(site = %name, error = %err.sanitized(), "skipping invalid site for SSL targets")` 并跳过。
  - 遍历 `site.config.certificates`（`BTreeMap` 已排序）：域名先按 `site.config.domains` 声明顺序收集 `certificate == Some(cert_name)` 的 host，再追加 `cert.extra_domains` 并保持去重后的声明顺序；构造 `SslTarget { id: format!("{}/{}", site.config.id, cert_name), site_id, name, domains, zone, dns, deploy }`。
  - 全局校验：统计每个 `listener_id` 的 `DeployConfig::AliyunAlb { default, .. }` 中 `default == true` 的数量；存在该 listener 的目标时数量必须为 1，否则返回 `InvalidListenerDefaults { listener_id, defaults }`。
  - 排序输出：`default == true` 的 ALB 目标在前，其余在后；各自保持生成顺序（目录名/证书名排序）。

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS，lock 文件已更新。

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/tessera-ssl
git commit -m "feat(ssl): scaffold tessera-ssl and aggregate certificate targets"
```

---

### Task 2: `ssl-state.json` v2 状态持久化

**Files:**
- Create: `crates/tessera-ssl/src/state.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`
- Test: `crates/tessera-ssl/src/state.rs`（`#[cfg(test)] mod tests`）

**Interfaces:**
- Consumes: Task 1 的 `SslError`。
- Produces（`pub(crate)`）：
  - `const SSL_STATE_VERSION: u32 = 2`
  - `struct SslCertState { pub domains: Vec<String>, pub cert_identifier: String, pub previous_cert_identifier: Option<String>, pub not_after: OffsetDateTime, pub issued_at: OffsetDateTime, pub deploy_driver: Option<String>, pub deploy_region: Option<String> }`
  - `struct SslStateFile { pub version: u32, pub certificates: BTreeMap<String, SslCertState> }`，`impl SslStateFile { pub fn empty() -> Self }`
  - `fn load_state(path: &Path) -> Result<Option<SslStateFile>, SslError>`
  - `fn save_state(path: &Path, state: &SslStateFile) -> Result<(), SslError>`

- [ ] **Step 1: 写 failing 状态测试**

在 `src/state.rs` 写测试（先仅声明模块/类型占位以编译测试）：
```rust
#[test]
fn loads_legacy_v2_state_without_deploy_fields_and_roundtrips() { /* JSON with issued_at fractional nanos, no deploy_driver/region; assert fields and fractional parse; save -> load equal; serialized omits None options */ }
#[test]
fn save_state_writes_pretty_0600_json_atomically() { /* tempdir; save; file starts "{", ends "\n", no temp files left; #[cfg(unix)] mode & 0o777 == 0o600 */ }
#[test]
fn load_state_handles_missing_corrupt_version_and_missing_certificates() { /* NotFound => Ok(None); invalid JSON => Err(State/Io); version 1 => Err(State); missing certificates key => Err(State) */ }
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl state`
Expected: FAIL（未实现）。

- [ ] **Step 3: 实现 state.rs 并导出模块**

- `SslCertState` 使用 `#[serde(default)]` 对 `domains`/`cert_identifier`/Option 字段；`previous_cert_identifier`/`deploy_driver`/`deploy_region` 使用 `skip_serializing_if = "Option::is_none"`；`not_after`/`issued_at` 使用 `#[serde(with = "time::serde::rfc3339")]`。
- `SslStateFile` 使用 `#[serde(default)] certificates: BTreeMap`（缺失时显式判定：可先用 `Option<BTreeMap>` raw 解析或检查原始 JSON 后再转换，确保缺 `certificates` 返回 `SslError::State`）。
- `load_state`：文件不存在（`ErrorKind::NotFound`）返回 `Ok(None)`；读取/解析失败/版本不为 2/缺 `certificates` 返回 `Err(SslError::State/..)`。
- `save_state`：`version` 强制写 2；目录不存在创建并设置 0700（Unix）；同目录临时文件（`create_new`，唯一名含 pid+计数器）写 pretty JSON + `\n`，同步 0600，`sync_all` 后 rename 到目标；错误清理临时文件并映射 `SslError::Io/State`。
- 在 `lib.rs` 加 `mod state;`。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): persist ssl-state.json v2 atomically"
```

---

### Task 3: DNS trait、Aliyun RPC 客户端与 Aliyun DNS provider

**Files:**
- Create: `crates/tessera-ssl/src/dns/mod.rs`
- Create: `crates/tessera-ssl/src/dns/aliyun.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`（`mod dns;`）
- Test: `crates/tessera-ssl/src/dns/aliyun.rs`（`#[cfg(test)] mod tests`）

**Interfaces:**
- Consumes: `SslTarget`, `SslError`, `test_support::spawn_http`。
- Produces（均 `pub(crate)`，除非注明）：
  - `dns/mod.rs`:
    ```rust
    #[async_trait]
    pub trait DnsProvider: Send + Sync {
        async fn add_txt(&self, zone: &str, rr: &str, value: &str, ttl: u32) -> Result<String, SslError>;
        async fn delete_record(&self, zone: &str, record_id: &str) -> Result<(), SslError>;
        async fn authoritative_servers(&self, zone: &str) -> Result<Vec<String>, SslError>;
    }
    ```
  - `dns/aliyun.rs`:
    - `struct AliyunEndpoints { pub alidns: String, pub cas: String, pub alb: String }`
    - `struct AliyunRpcClient`，方法：
      - `fn new(access_key_id: &str, access_key_secret: &str, region: &str, alidns_endpoint: Option<&str>) -> Result<Self, SslError>`
      - `#[cfg(test)] fn for_test(access_key_id: &str, access_key_secret: &str, endpoints: AliyunEndpoints, timestamp: OffsetDateTime, nonce: &str) -> Self`
      - `async fn call_rpc(&self, endpoint: &str, version: &str, action: &str, params: BTreeMap<String, String>) -> Result<serde_json::Map<String, serde_json::Value>, SslError>`
      - `async fn add_domain_record(&self, domain: &str, rr: &str, record_type: &str, value: &str, ttl: u32) -> Result<String, SslError>`
      - `async fn delete_domain_record(&self, record_id: &str) -> Result<(), SslError>`
      - `async fn describe_domain_info(&self, domain: &str) -> Result<Vec<String>, SslError>`
    - `fn sign_rpc(method: &str, secret: &str, params: &BTreeMap<String, String>) -> String`
    - `struct AliyunDnsProvider`，`impl AliyunDnsProvider { pub fn from_target(target: &SslTarget) -> Result<Self, SslError> }`，实现 `DnsProvider`。

- [ ] **Step 1: 写 failing Aliyun 单元测试**

在 `dns/aliyun.rs` 测试：
```rust
#[test]
fn rpc_signature_matches_fixed_vector() {
    // params: AccessKeyId=test-key, Action=AddDomainRecord, DomainName=example.com, Format=JSON,
    // RR=_acme-challenge, SignatureMethod=HMAC-SHA1, SignatureNonce=fixed-nonce, SignatureVersion=1.0,
    // TTL=600, Timestamp=2026-01-02T03:04:05Z, Type=TXT, Value=token-value, Version=2015-01-09
    // assert sign_rpc("POST", "test-secret", &params) == "KSuSF/+/qrKYbTPHBcWYrJY0Gsg="
}
#[test] fn percent_encoding_encodes_space_star_slash_only_as_rfc3986() { /* "a b*~/" -> "a%20b%2A~%2F" */ }
#[tokio::test]
async fn rpc_call_signs_form_and_maps_errors_without_secrets() { /* fake axum server captures form; assert Action/Version/TTL/Value/AccessKeyId + Signature matches fixed vector with for_test; error JSON {Code:"InvalidDomainName.NoExist",RequestId:"req-1",Message:"bad"}; assert Err contains Code/req-1, not "test-secret" */ }
#[tokio::test]
async fn aliyun_dns_provider_handles_add_delete_and_authoritative_servers() { /* fake server AddDomainRecord->{RecordId:"rec-1"}, DescribeDomainInfo->{DnsServers:{DnsServer:["ns1.example.com","ns2.example.com"]}}, DeleteDomainRecord->{}; assert values and TTL default 600/custom; missing keys Err */ }
```
另测 `json` 信封错误：HTTP 200 带 `Code` 必须返回 Err。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl dns::aliyun`
Expected: FAIL（未实现）。

- [ ] **Step 3: 实现 DNS trait 与 Aliyun 客户端/provider**

- `call_rpc`：合并 `Action/Version/Format=JSON/AccessKeyId/SignatureMethod=HMAC-SHA1/SignatureVersion=1.0/SignatureNonce/Timestamp`（UTC `YYYY-MM-DDTHH:MM:SSZ`）；生成签名；按 RFC3986 percent-encode 所有参数，以 `application/x-www-form-urlencoded` POST `endpoint.trim_end_matches('/') + "/"`；请求超时 30s；读取响应体上限 1 MiB（chunk 累加，超限拒绝）；空响应报错；HTTP ≥400 或 JSON `Code` 非空时返回 `SslError::Dns` 摘要（含 action、HTTP 状态、Code、RequestId、Message 截断 200 字符，不含 AK/SK/参数）。
- `sign_rpc`：HMAC-SHA1，密钥 `secret + "&"`；`StringToSign = "POST&%2F&" + percent_encode(canonical_query)`；Base64 标准编码。`percent_encode` 仅保留 `A-Za-z0-9-_.~`，其余 UTF-8 字节 `%XX` 大写。
- `AliyunDnsProvider::from_target`：检查 `target.dns.provider.eq_ignore_ascii_case("aliyun")`；裁剪后 `access_key_id`/`access_key_secret` 为空返回 `SslError::Dns("aliyun DNS provider requires access_key_id and access_key_secret")`；TTL 为 0 用 600；endpoint 使用 `target.dns.endpoint.as_deref()`；调用 `AliyunRpcClient::new(..., "cn-hangzhou", endpoint)`（DNS 客户端 region 固定即可，CAS/ALB 在 Task 5 按目标 region 重新构造）。
- 接口细节：`add_domain_record` 参数 `DomainName`/`RR`/`Type=record_type`/`Value`/`TTL`，取 `RecordId`（缺失报错）；`delete_domain_record` 参数 `RecordId`；`describe_domain_info` 解析 `DnsServers.DnsServer` 数组为非空字符串，缺失报错。版本 `2015-01-09`。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): add Aliyun RPC client and DNS provider"
```

---

### Task 4: DNSPod provider、权威 TXT 查询与 DNS provider 工厂

**Files:**
- Create: `crates/tessera-ssl/src/dns/dnspod.rs`
- Create: `crates/tessera-ssl/src/dns/txt.rs`
- Modify: `crates/tessera-ssl/src/dns/mod.rs`
- Test: `dns/dnspod.rs`、`dns/txt.rs`、`dns/mod.rs` 内 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `DnsProvider`, `AliyunDnsProvider`, `SslTarget`, `SslError`。
- Produces（`pub(crate)`）：
  - `dns/dnspod.rs`:
    - `fn dnspod_authorization(secret_id: &str, secret_key: &str, host: &str, path: &str, action: &str, timestamp: &str, payload: &[u8]) -> String`
    - `struct DnspodProvider`，`impl DnspodProvider { pub fn from_target(target: &SslTarget) -> Result<Self, SslError> }`，实现 `DnsProvider`。
  - `dns/txt.rs`:
    - `trait TxtLookup: Send + Sync { async fn query_txt(&self, server: &str, fqdn: &str) -> Result<Vec<String>, SslError>; }`
    - `struct SystemTxtLookup`（实现 `TxtLookup`）
    - `async fn query_txt_udp(addr: SocketAddr, fqdn: &str) -> Result<Vec<String>, SslError>`（5s 超时）
    - `async fn lookup_txt_from_servers(fqdn: &str, servers: &[String], lookup: &dyn TxtLookup) -> Result<Vec<String>, SslError>`
  - `dns/mod.rs`:
    - `trait DnsProviderFactory: Send + Sync { fn create(&self, target: &SslTarget) -> Result<Arc<dyn DnsProvider>, SslError>; }`
    - `struct DefaultDnsProviderFactory`（`aliyun`→`AliyunDnsProvider::from_target`，`dnspod`→`DnspodProvider::from_target`，其他→`SslError::Dns`）

- [ ] **Step 1: 写 failing 测试**

`dns/dnspod.rs` 测试：
```rust
#[test]
fn tc3_authorization_matches_fixed_vector() {
    let auth = dnspod_authorization("test-secret-id", "test-secret-key", "dnspod.tencentcloudapi.com", "/", "DeleteRecord", "1767323045", br#"{"Domain":"example.com","RecordId":123}"#);
    assert_eq!(auth, "TC3-HMAC-SHA256 Credential=test-secret-id/2026-01-02/dnspod/tc3_request, SignedHeaders=content-type;host;x-tc-action, Signature=f3ec4bb363f1a676828d4ccd1e24bbfb310a6b9a33e7a4cc9169956853207459");
}
#[tokio::test]
async fn dnspod_client_sends_headers_and_parses_actions() { /* fake axum server asserts Content-Type/X-TC-Action/X-TC-Version/X-TC-Timestamp/Authorization/Host/path; CreateRecord -> RecordId 99; DeleteRecord with id; DescribeDomainList returns DomainList with Name exact zone + EffectiveDNS ["ns1.dnspod.net","ns2.dnspod.net"]; error Response.Error -> Err contains code/request id not secret */ }
#[tokio::test]
async fn dnspod_provider_requires_credentials_and_custom_endpoint_ttl() { /* empty secret_id/key => Err; endpoint override path /api/ observed; TTL 600 default and custom */ }
```
`dns/txt.rs` 测试：
```rust
#[test]
fn intersection_requires_all_servers_to_agree() { /* mock lookup: ns1 [a,b], ns2 [b,c] => ["b"]; error on one => Err; empty servers => Err */ }
#[tokio::test]
async fn query_txt_udp_parses_txt_answers_from_fake_dns_server() { /* bind tokio UdpSocket 127.0.0.1:0; construct DNS TXT response via hickory-proto; assert values returned; timeout/error on no response with short injected timeout? query_txt_udp fixed 5s; test normal + invalid response */ }
```
`dns/mod.rs` 测试：factory 对未知 provider 返回 `SslError::Dns`，对 aliyun/dnspod 缺凭据返回错误；`DefaultDnsProviderFactory` 可构造目标。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl dns`
Expected: FAIL。

- [ ] **Step 3: 实现 DNSPod、TXT 查询与工厂**

- `dnspod_authorization`：按 spec §9.2 的 TC3 算法（HMAC-SHA256；UTC 日期由 timestamp 秒计算；canonical request：`POST\n{path}\n\ncontent-type:application/json; charset=utf-8\nhost:{host}\nx-tc-action:{lower(action)}\n\ncontent-type;host;x-tc-action\n{hex(sha256(payload))}`；scope `date/dnspod/tc3_request`；返回完整 Authorization 头）。使用 `hmac`+`sha2 0.10`+`sha1`（sha1 仅 Aliyun 用）。
- `DnspodClient`（内部）：POST `endpoint.trim_end_matches('/') + "/"`；路径取 URL 的 path（空则 `/`，去尾斜杠加 `/`）；host 用 URL host（有显式端口时含端口）；headers `Content-Type`, `X-TC-Action`, `X-TC-Version: 2021-03-23`, `X-TC-Timestamp`, `Authorization`；请求体 `serde_json::to_vec`；HTTP 超时 30s；响应体上限 1 MiB；JSON 解析 `Response`；有 `Error` 对象返回错误（Code/RequestId/Message 截断，不含 secret）；Action：`CreateRecord`（Domain/SubDomain/RecordType="TXT"/RecordLine="默认"/Value/TTL）、`DeleteRecord`（Domain/RecordId 正整数，否则错误）、`DescribeDomainList`（Type="ALL"/Keyword=zone/Limit=100/Offset=0；`DomainList` 中 Name 精确匹配 zone（小写去尾点）取 `EffectiveDNS` 去空白/尾点非空，否则错误）。
- `DnspodProvider::from_target`：provider `dnspod`；`secret_id`/`secret_key` 非空否则 `SslError::Dns`；TTL 0→600；endpoint 用 `target.dns.endpoint` 或默认 `https://dnspod.tencentcloudapi.com`；测试用内部 `for_test(endpoint, fixed_timestamp, ...)` 或字段注入。
- `dns/txt.rs`：使用 `hickory-proto` 0.26 构造 `TXT` 查询（随机 ID、RecursionDesired=false），UDP 发送到 `addr`，5s 超时读取响应，解析 answer 中 TXT 记录（拼接多段字符串）；响应 ID 不匹配/解析失败/truncated 返回 `SslError::Dns`。`SystemTxtLookup::query_txt` 用 `tokio::net::lookup_host((server, 53))` 取地址后调 `query_txt_udp`；`lookup_txt_from_servers` 逐 NS 查询取交集（保持第一台 NS 的顺序），空服务器/任一查询失败返回错误。
- `dns/mod.rs` 加 `DnsProviderFactory`/`DefaultDnsProviderFactory`。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): add DNSPod provider and authoritative TXT lookup"
```

---

### Task 5: Aliyun CAS/ALB 客户端与 ALB 部署驱动

**Files:**
- Modify: `crates/tessera-ssl/src/dns/aliyun.rs`
- Create: `crates/tessera-ssl/src/deploy/mod.rs`
- Create: `crates/tessera-ssl/src/deploy/aliyun_alb.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`（`mod deploy;`）
- Test: `dns/aliyun.rs` 与 `deploy/aliyun_alb.rs` 内 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `AliyunRpcClient`, `SslTarget`, `DeployConfig`, `SslError`。
- Produces（`pub(crate)`）：
  - `dns/aliyun.rs` 新增：
    ```rust
    pub struct ListenerCertificate { pub certificate_id: String, pub is_default: bool, pub status: String }
    pub async fn upload_user_certificate(&self, name: &str, cert_pem: &str, key_pem: &str) -> Result<String, SslError>;
    pub async fn list_listener_certificates(&self, listener_id: &str) -> Result<Vec<ListenerCertificate>, SslError>;
    pub async fn update_listener_attribute(&self, listener_id: &str, cert_id: &str) -> Result<(), SslError>;
    pub async fn associate_additional_certificates(&self, listener_id: &str, cert_ids: &[String]) -> Result<(), SslError>;
    pub async fn dissociate_additional_certificates(&self, listener_id: &str, cert_ids: &[String]) -> Result<(), SslError>;
    ```
  - `deploy/mod.rs`:
    ```rust
    pub struct IssuedCertificate { pub cert_pem: String, pub key_pem: String, pub not_after: OffsetDateTime, pub issued_at: OffsetDateTime } // 不派生 Debug
    #[async_trait]
    pub trait CertificateDeployer: Send + Sync {
        async fn provision(&self, target: &SslTarget, issued: &IssuedCertificate) -> Result<String, SslError>;
        async fn validate(&self, target: &SslTarget, cert_id: &str) -> Result<(), SslError>;
        async fn sync(&self, target: &SslTarget, cert_id: &str, previous_id: Option<&str>, other_cert_ids: &BTreeSet<String>) -> Result<(), SslError>;
    }
    pub trait DeployerFactory: Send + Sync { fn create(&self, target: &SslTarget) -> Result<Arc<dyn CertificateDeployer>, SslError>; }
    pub struct DefaultDeployerFactory { pub data_dir: PathBuf }
    ```
    此任务 `DefaultDeployerFactory::create` 对 `AliyunAlb` 返回 `AliyunAlbDeployer`，对 `Local` 返回 `Err(SslError::Deploy("local deployer not implemented".into()))`（Task 6 替换）。
  - `deploy/aliyun_alb.rs`：`struct AliyunAlbDeployer` 实现 `CertificateDeployer`；内部 `trait AlbApi: Send + Sync` 抽象 `upload_user_certificate/list_listener_certificates/update_listener_attribute/associate_additional_certificates/dissociate_additional_certificates`；真实实现包装 `Arc<AliyunRpcClient>`；测试注入 fake `AlbApi`。构造 `from_target(target) -> Result<Self, SslError>`；`#[cfg(test)] fn for_test(api, poll_interval, sync_timeout, now: OffsetDateTime) -> Self`。

- [ ] **Step 1: 写 failing 测试**

`dns/aliyun.rs` 新增测试：
```rust
#[tokio::test]
async fn upload_user_certificate_appends_region_suffix_and_sends_cert_pem() { /* fake server returns {"CertId":"123"}; expect "123-cn-hangzhou"; assert params Name/Cert/Key received */ }
#[tokio::test]
async fn list_listener_certificates_follows_next_token_and_parses_entries() { /* two pages NextToken; returns cert IDs/IsDefault/Status; missing Certificates => Err */ }
#[tokio::test]
async fn alb_mutation_actions_send_indexed_certificate_params() { /* UpdateListenerAttribute Certificates.1.CertificateId; Associate/Dissociate Certificates.1.CertificateId, Certificates.2.CertificateId */ }
```
`deploy/aliyun_alb.rs` fake `AlbApi` 测试：
```rust
#[tokio::test]
async fn provision_uploads_cert_with_utc_timestamp_name() { /* target alpha/web, fixed now 2026-01-02T03:04:05Z => name "alpha-web-20260102T030405Z"; returns uploaded id */ }
#[tokio::test]
async fn validate_rejects_local_identifiers_and_non_alb_driver() { /* valid id Ok; "local:abc" Err */ }
#[tokio::test]
async fn sync_default_updates_only_when_listener_default_differs() { /* default already cert_id => no update call; different/missing => update called */ }
#[tokio::test]
async fn sync_additional_associates_waits_active_and_dissociates_previous_when_safe() {
    // cert absent -> associate; fake list returns Pending then Associated; assert order
    // previous present active and not default/used -> dissociate then removed
    // previous == cert_id / default / in other_cert_ids / absent => no dissociate
}
#[tokio::test]
async fn sync_poll_times_out_with_safe_error() { /* timeout 20ms poll 5ms while cert stays Pending; Err mentions cert id/status */ }
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl deploy::aliyun_alb dns::aliyun`
Expected: FAIL。

- [ ] **Step 3: 实现 CAS/ALB 客户端方法与 ALB 驱动**

- `dns/aliyun.rs`：
  - `upload_user_certificate`：CAS 版本 `2020-04-07`，Action `UploadUserCertificate` 参数 `Name`/`Cert`/`Key`；取 `CertId`（缺失报错）；返回 `format!("{cert_id}-cn-hangzhou")`；使用 `self.endpoints.cas`。
  - `list_listener_certificates`：ALB 版本 `2020-06-16`，`ListenerId`/`MaxResults=100`/可选 `NextToken`；最多 100 页；解析 `Certificates` 数组（缺失或非数组报错；每项 `CertificateId` 缺失报错，`IsDefault` bool 缺省 false，`Status` 字符串缺省 ""）；NextToken 为空停止。
  - `update_listener_attribute`：`ListenerId` + `Certificates.1.CertificateId`。
  - `associate_additional_certificates` / `dissociate_additional_certificates`：空列表 no-op；参数 `ListenerId` + `Certificates.{i+1}.CertificateId`。
- `deploy/aliyun_alb.rs`：
  - `AliyunAlbDeployer::from_target`：仅 `DeployConfig::AliyunAlb`；裁剪 `access_key_id`/`access_key_secret` 为空返回 `SslError::Deploy("aliyun-alb requires access_key_id and access_key_secret")`；region 非空（默认已由 config 提供）；用 `AliyunRpcClient::new(ak, sk, region, None)` 构造真实 `AlbApi`；默认 `poll_interval=2s`, `sync_timeout=60s`, `now=system`。
  - `provision`：`name = format!("{}-{}-{}", target.site_id, target.name, now_utc.format("%Y%m%dT%H%M%SZ"))`；调用 upload；错误映射带上下文（不含 cert/key）。
  - `validate`：目标必须是 `AliyunAlb` 且 `!cert_id.starts_with("local:")`；否则 `SslError::Deploy`。
  - `sync`：按 spec §10.1：列出证书 -> 默认情况检查/更新；非默认情况存在且活跃（`status.is_empty() || status.eq_ignore_ascii_case("Associated")`）或等待活跃/不存在则 associate 后等待活跃；然后按 previous 安全规则（非空、!=cert_id、!=default_id、不在 other_cert_ids、存在于列表；活跃才 dissociate；随后等待从列表消失）；轮询间隔/超时按字段；INFO 日志只含 certificate/listener/cert_identifier。
- `deploy/mod.rs` 导出 trait/结构/工厂。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): add Aliyun ALB deployer"
```

---

### Task 6: Local 部署驱动与 DeployerFactory 完成

**Files:**
- Create: `crates/tessera-ssl/src/deploy/local.rs`
- Modify: `crates/tessera-ssl/src/deploy/mod.rs`
- Test: `deploy/local.rs`（`#[cfg(test)] mod tests`）

**Interfaces:**
- Consumes: `CertificateDeployer`, `IssuedCertificate`, `SslTarget`, `SslError`, `Sha256`（sha2 0.10）。
- Produces（`pub(crate)`）：
  - `struct LocalDeployer { data_dir: PathBuf }`，`fn new(data_dir: PathBuf) -> Self`，实现 `CertificateDeployer`。
  - 私有辅助 `fn provision_files(&self, target: &SslTarget, issued: &IssuedCertificate, rename: &dyn Fn(&Path, &Path) -> std::io::Result<()>) -> Result<String, SslError>`、`fn cert_dir(&self, target: &SslTarget) -> PathBuf`、`fn local_fingerprint(cert_pem: &str) -> String`。
  - `DefaultDeployerFactory::create` 对 `DeployConfig::Local` 返回 `LocalDeployer::new(self.data_dir.clone())`。

- [ ] **Step 1: 写 failing Local 测试**

```rust
#[tokio::test]
async fn provision_writes_fullchain_and_key_with_fingerprint_and_permissions() {
    // tempdir; target site "alpha", cert "web", DeployConfig::Local
    // provision issuer cert/key; assert paths <dir>/certs/alpha/web/fullchain.pem + privkey.pem
    // content exact; cert_id == "local:<lowercase sha256 hex>"
    // #[cfg(unix)] dir mode 0700, cert 0644, key 0600
}
#[tokio::test]
async fn provision_replaces_existing_pair_atomically() { /* second provision with new content; validate new fingerprint; old backup/temp files absent */ }
#[tokio::test]
async fn provision_rolls_back_when_second_rename_fails() {
    // pre-create old pair; call provision_files with rename closure that allows cert temp rename then fails key temp rename
    // assert Err; old cert/key content unchanged; no temp/backup leftovers
}
#[tokio::test]
async fn validate_detects_missing_mismatch_and_empty_key_and_sync_matches_validate() {
    // after provision Ok; missing fullchain Err; modified fullchain Err; empty key Err; sync calls same validation
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl deploy::local`
Expected: FAIL。

- [ ] **Step 3: 实现 LocalDeployer 并接入工厂**

- 目标目录 `<data_dir>/certs/<site_id>/<name>/`；创建目录并在 Unix 设置 0700。
- 临时文件写入：在目标目录创建唯一临时文件（pid+计数器，`create_new`），写入内容后按 Unix 设置权限（fullchain 0644 / key 0600）、`sync_all`、关闭。
- 替换：旧 fullchain/privkey 存在时先 rename 为备份；rename 临时文件到正式名；任一步失败按逆序恢复旧备份、清理临时文件并返回 `SslError::Deploy/Io`；成功后删除备份；返回 `format!("local:{}", hex_lower(sha256(cert_pem.as_bytes())))`。
- `validate`：读取 fullchain 与 fingerprint 比较；privkey 必须存在、是普通文件且大小 >0；错误返回 `SslError::Deploy`。
- `sync`：调用 `validate`。
- `deploy/mod.rs` 导出 `local` 模块；`DefaultDeployerFactory` Local 分支启用。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS（Unix 权限断言在 `#[cfg(unix)]` 下）。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): add local certificate deployer"
```

---

### Task 7: ACME 账户密钥、challenge 映射与 TXT 记录辅助

**Files:**
- Create: `crates/tessera-ssl/src/acme.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`（`mod acme;`）
- Test: `acme.rs`（`#[cfg(test)] mod tests`）

**Interfaces:**
- Consumes: `DnsProvider`, `SslError`, `base64`, `instant_acme::Key`, `rustls_pki_types`。
- Produces（`pub(crate)`）：
  - `const DEFAULT_ACME_DIRECTORY: &str = "https://acme-v02.api.letsencrypt.org/directory";`
  - `fn load_or_create_account_key(data_dir: &Path) -> Result<(instant_acme::Key, rustls_pki_types::PrivateKeyDer<'static>), SslError>`
  - 私有辅助 `fn encode_account_key_pem(der: &[u8]) -> String`、`fn decode_account_key_pem(raw: &[u8]) -> Result<Vec<u8>, SslError>`（测试同模块可调）。
  - `fn challenge_record(zone: &str, identifier: &str) -> Result<(String, String), SslError>`（返回 `(rr, fqdn)`）
  - `struct TxtRecord { pub rr: String, pub fqdn: String, pub value: String }`
  - `async fn add_txt_records(dns: &dyn DnsProvider, zone: &str, ttl: u32, records: &[TxtRecord], cancel: &CancellationToken, cleanup_timeout: Duration) -> Result<Vec<String>, SslError>`
  - `async fn cleanup_txt_records(dns: &dyn DnsProvider, zone: &str, ids: &[String], timeout: Duration) -> usize`（返回失败数量；整体受 timeout 约束；单个失败/超时记 WARN 并继续）

- [ ] **Step 1: 写 failing 测试**

```rust
#[test]
fn account_key_generation_reuse_and_invalid_file_handling() {
    // tempdir; load_or_create creates acme-account.key 0600 (cfg unix), PEM has "BEGIN PRIVATE KEY"
    // second call returns same key der/bytes, file bytes unchanged
    // invalid PEM or non-PRIVATE KEY or bad base64 => Err and existing file bytes unchanged
}
#[test]
fn challenge_record_maps_root_www_wildcard_nested_and_rejects_outside_zone() {
    // ("guizhouxinfu.com","guizhouxinfu.com") => ("_acme-challenge","_acme-challenge.guizhouxinfu.com")
    // ("guizhouxinfu.com","www.guizhouxinfu.com") => ("_acme-challenge.www","_acme-challenge.www.guizhouxinfu.com")
    // ("guizhouxinfu.com","*.guizhouxinfu.com") => root mapping
    // ("guizhouxinfu.com","a.b.guizhouxinfu.com") => ("_acme-challenge.a.b", ...)
    // case/trailing-dot normalization; "evil.com" and "notguizhouxinfu.com" and empty => Err
}
#[tokio::test]
async fn add_txt_records_cleans_up_already_added_on_failure_and_on_cancel() {
    // mock DnsProvider records calls; 3 records, fail on 2nd add => first deleted, Err
    // cancel before/at 2nd record => cleanup called, Err(Cancelled)
}
#[tokio::test]
async fn cleanup_txt_records_continues_after_failures_and_bounds_time() {
    // mock delete fails for id1, succeeds id2, id3 => returns 1 and all attempted
    // mock delete never returns (sleep) with timeout small => bounded and remaining not awaited forever
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl acme`
Expected: FAIL。

- [ ] **Step 3: 实现 ACME 基础函数**

- 账户密钥：
  - 路径 `<data_dir>/acme-account.key`。
  - 读取现有文件：PEM 必须为 `-----BEGIN PRIVATE KEY-----` / `-----END PRIVATE KEY-----`；去除空白后 base64 标准解码；用 `instant_acme::Key::from_pkcs8_der(PrivatePkcs8KeyDer::from(der.clone()))` 验证；构造 `PrivateKeyDer::Pkcs8(...)` 返回。任何错误返回 `SslError::Acme/State`，不修改文件。
  - 不存在：创建数据目录（Unix 0700）；`Key::generate_pkcs8()` 生成 `(key, pkcs8)`；`pkcs8.secret_pkcs8_der()` 得 DER，base64 编码为 64 字符换行的 PKCS#8 PEM；`OpenOptions::new().write(true).create_new(true)` 创建 0600（`#[cfg(unix)]` 设置权限）；若已存在（并发）则重新读取现有文件；不覆盖现有文件。
- `challenge_record`：按 spec §8 规则，返回 `(rr, fqdn)`；zone/identifier 去空白小写去尾点；identifier 去 `*.`；必须等于 zone 或后缀 `.{zone}`；空值报错。
- `add_txt_records`：依次调用 `dns.add_txt(zone, &rec.rr, &rec.value, ttl)`；每次开始前检查 `cancel.is_cancelled()`；添加失败或取消时调用 `cleanup_txt_records`（独立 `cleanup_timeout`）并返回原错误/`Cancelled`。
- `cleanup_txt_records`：使用单个 deadline = now + timeout；对每个 id 调用 `dns.delete_record(zone, id)`，用 `tokio::time::timeout_at(deadline, ...)` 限制剩余时间；失败/超时计数并 `tracing::warn!`（zone、record_id、错误摘要；不含凭据）；时间耗尽后剩余 id 计为失败并结束。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): add ACME account key and DNS-01 record helpers"
```

---

### Task 8: ACME 订单签发流程（`AcmeIssuer`）

**Files:**
- Modify: `crates/tessera-ssl/src/acme.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`（如导出需要）
- Test: `acme.rs`（`#[cfg(test)] mod tests` 增加 fake ACME `HttpClient`、mock DNS、fake `TxtLookup` 测试）

**Interfaces:**
- Consumes: Task 7 helpers、Task 4 `TxtLookup`/`lookup_txt_from_servers`、Task 5 `IssuedCertificate`、`DnsProvider`、`DnsConfig`、`CancellationToken`。
- Produces（`pub(crate)`）：
  ```rust
  pub struct AcmeIssuerConfig {
      pub data_dir: PathBuf,
      pub email: Option<String>,
      pub directory: Option<String>,
      pub wait_timeout: Duration,    // default 120s
      pub poll_interval: Duration,   // default 2s
      pub order_timeout: Duration,   // default 180s
      pub cleanup_timeout: Duration, // default 15s
  }
  impl AcmeIssuerConfig {
      pub fn new(data_dir: PathBuf, email: Option<String>, directory: Option<String>) -> Self;
  }
  pub struct AcmeIssuer { /* cfg, txt_lookup, http_factory */ }
  impl AcmeIssuer {
      pub fn new(cfg: AcmeIssuerConfig) -> Self;
      #[cfg(test)]
      pub fn with_test_transport(cfg: AcmeIssuerConfig, txt_lookup: Arc<dyn TxtLookup>, http_factory: Arc<dyn Fn() -> Box<dyn instant_acme::HttpClient> + Send + Sync>) -> Self;
  }
  #[async_trait]
  pub trait CertificateIssuer: Send + Sync {
      async fn issue(&self, dns: &dyn DnsProvider, zone: &str, domains: &[String], ttl: u32, cancel: &CancellationToken) -> Result<IssuedCertificate, SslError>;
  }
  impl CertificateIssuer for AcmeIssuer { ... }
  ```
- `fn wait_for_txt(record: &TxtRecord, servers: &[String], lookup: &dyn TxtLookup, poll_interval: Duration, wait_timeout: Duration, cancel: &CancellationToken) -> Result<(), SslError>`（供测试与实现使用）

- [ ] **Step 1: 写 failing ACME 流程测试**

在 `acme.rs` 测试模块内实现 `FakeAcmeHttp`（实现 `instant_acme::HttpClient`，基于 `http::Response<Full<Bytes>>` + `instant_acme::BytesResponse::from`；内部状态含 base URL `https://acme.test/`、directory/newNonce/newAccount/newOrder/authorization/challenge/order/finalize/cert URLs；用 `tokio::sync::Mutex` 或 `std::sync::Mutex` 维护状态；每次响应带 `Replay-Nonce` 头；按 instant-acme 需要的 JSON 形态响应）以及 `MockDns`/`FakeTxtLookup`。测试：
```rust
#[test]
fn acme_issuer_config_defaults_match_spec() { /* wait=120s poll=2s order=180s cleanup=15s */ }
#[tokio::test]
async fn issue_completes_dns01_order_and_cleans_txt_records() {
    // domains ["guizhouxinfu.com","www.guizhouxinfu.com","*.guizhouxinfu.com"]
    // fake authz: root pending, www pending, wildcard pending (or wildcard shares fqdn root)
    // fake DNS records: expect 3 TXT adds; root + wildcard same fqdn "_acme-challenge.guizhouxinfu.com", values two distinct; www rr "_acme-challenge.www"
    // fake TxtLookup returns expected values for each fqdn; fake ACME eventually ready/valid + cert PEM generated by rcgen for SANs
    // assert IssuedCertificate cert_pem/key_pem non-empty, not_after equals generated cert not_after
    // assert delete_record called for all 3 ids after success
}
#[tokio::test]
async fn issue_skips_valid_authorizations_and_still_finalizes() { /* authz status valid => no add_txt/delete; returns cert */ }
#[tokio::test]
async fn issue_cleans_txt_on_failure_and_on_partial_add() {
    // failure during challenge ready or order invalid => Err; all added ids deleted
    // failure on second add_txt => first deleted, Err; fake ACME finalize not called
}
#[tokio::test]
async fn issue_cleans_txt_and_returns_cancelled_when_cancelled_during_wait() {
    // txt lookup always missing; cancel token after add; issue returns before wal wait_timeout; all ids deleted; elapsed bounded
}
#[tokio::test]
async fn issue_times_out_waiting_for_txt_and_cleans() { /* wait_timeout 30ms poll 5ms; fake lookup missing; Err mentions fqdn/timeout; cleanup called */ }
#[tokio::test]
async fn email_contact_update_failure_warns_but_issuance_continues() { /* fake account update POST returns 500; issue still succeeds */ }
```
Fake ACME 生成的证书可用 `rcgen::generate_simple_self_signed(names)`（若 rcgen 0.14 API 名称不同，按实际 API 生成包含 SAN 的证书 PEM；测试只需 leaf 证书 PEM 含可解析 `NotAfter`）。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl acme`
Expected: FAIL（未实现）。

- [ ] **Step 3: 实现 `AcmeIssuer`**

- `AcmeIssuerConfig::new` 设置上述默认超时；目录解析：`cfg.directory` 有非空值用其值，否则 `DEFAULT_ACME_DIRECTORY`。
- `issue`：
  1. 校验 `domains` 非空、`zone` 非空；加载/生成账户密钥（Task 7）；根据 `http_factory` 选择 `Account::builder_with_http(factory())` 或 `Account::builder()`；用 `(Key, PrivateKeyDer::Pkcs8(...))` 调 `create_from_key(..., directory_url)`；错误映射 `SslError::Acme`。若 `cfg.email` 有值：`account.update_contacts(&[format!("mailto:{email}")])`，失败只 `tracing::warn!` 并继续。
  2. `identifiers = domains.iter().map(Identifier::Dns).collect()`；`order = account.new_order(&NewOrder::new(&identifiers))`。
  3. 第一遍遍历 `order.authorizations()`：`Valid` 跳过；`Pending` 取 `challenge(ChallengeType::Dns01)`（缺失报错），`value = challenge.key_authorization().dns_value()`，`identifier = challenge.identifier().to_string()`，`(rr, fqdn) = challenge_record(zone, &identifier)`，收集 `TxtRecord`；其他状态报错。**不持有授权/挑战引用跨 await**。
  4. 调用 `add_txt_records(dns, zone, ttl, &records, cancel, cleanup_timeout)`；`ttl` 由 manager 传入 `target.dns.ttl`（默认 600），provider 使用该值作为记录 TTL（也不得忽略自定义 TTL）。
  5. `record_ids = add_txt_records(...).await?`；若 `records` 非空：查询 `authoritative_servers(zone)`，对每个 record 调 `wait_for_txt`（总 `wait_timeout`，间隔 `poll_interval`，支持 cancel）；等待完成后执行认证与下发。
  6. 用取消选择包裹后续步骤：`tokio::select! { _ = cancel.cancelled() => Err(SslError::Cancelled), res = self.verify_finalize(&mut order, ...) => res }`；`verify_finalize`：第二遍 `order.authorizations()` 对 pending authz 的 `dns-01` challenge 调 `set_ready()`；`order.poll_ready(&RetryPolicy::new().initial_delay(poll_interval).timeout(order_timeout))` 必须 `OrderStatus::Ready`；`let key_pem = order.finalize().await?`；`let cert_pem = order.poll_certificate(&retry_policy).await?`；解析 leaf 证书 `not_after`（`x509-parser` `parse_x509_pem` + `X509Certificate::from_der` + `validity().not_after.timestamp()` → `OffsetDateTime::from_unix_timestamp`）；`issued_at = OffsetDateTime::now_utc()`；返回 `IssuedCertificate`。
  7. 无论 verify 成功/失败/取消：调用 `cleanup_txt_records(dns, zone, &record_ids, cfg.cleanup_timeout).await`；失败数量 >0 记 WARN；返回 verify 结果。注意清理必须在 select 返回之后执行，不能放在被取消的 future 内。
  8. `wait_for_txt`：deadline = now + wait_timeout；循环检查 `cancel.is_cancelled()`；调用 `lookup_txt_from_servers(fqdn, servers, lookup)`，若返回列表包含期望 value 则返回 Ok；否则 sleep `poll_interval`；超时返回 `SslError::Acme(format!("waiting for TXT record {fqdn} timed out"))`；lookup 错误记录为 last error 并在超时错误中包含（不打印 TXT value 以外敏感? values are public challenge tokens okay）。
- 所有 `instant_acme::Error` 转 `SslError::Acme(err.to_string())`（错误文本不含密钥；不要格式化 key/credentials）。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): implement ACME DNS-01 issuance"
```

---

### Task 9: `SslManager` 生命周期状态机与后台循环

**Files:**
- Create: `crates/tessera-ssl/src/manager.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`（导出公共类型/`SslManagerConfig`/`SslManager`/`TargetError`；`mod manager;`）
- Test: `crates/tessera-ssl/src/manager.rs`（`#[cfg(test)] mod tests`）

**Interfaces:**
- Consumes: `SslTarget`, `SslError`, `state.rs`, `dns::DnsProviderFactory`/`DefaultDnsProviderFactory`, `deploy::DeployerFactory`/`DefaultDeployerFactory`/`IssuedCertificate`, `acme::AcmeIssuer`/`AcmeIssuerConfig`/`CertificateIssuer`。
- Produces（公共）：
  ```rust
  pub const DEFAULT_RENEW_BEFORE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
  pub const DEFAULT_CHECK_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
  pub struct SslManagerConfig {
      pub data_dir: PathBuf,
      pub acme_email: Option<String>,
      pub acme_directory: Option<String>,
      pub renew_before: Duration,
      pub check_interval: Duration,
  }
  impl SslManagerConfig {
      pub fn new(data_dir: PathBuf, acme_email: Option<String>, acme_directory: Option<String>) -> Self;
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct TargetError { pub certificate: String, pub message: String }
  pub struct SslManager { /* ... */ }
  impl SslManager {
      pub fn new(config: SslManagerConfig, targets: Vec<SslTarget>) -> Self;
      pub async fn ensure(&self, cancel: &CancellationToken) -> Vec<TargetError>;
      pub async fn run(self, cancel: CancellationToken);
  }
  ```
  内部测试注入：
  ```rust
  pub(crate) trait Clock: Send + Sync { fn now(&self) -> OffsetDateTime; }
  pub(crate) struct ManagerDeps {
      pub issuer: Arc<dyn CertificateIssuer>,
      pub dns_factory: Arc<dyn DnsProviderFactory>,
      pub deploy_factory: Arc<dyn DeployerFactory>,
      pub clock: Arc<dyn Clock>,
  }
  pub(crate) fn with_deps(config: SslManagerConfig, targets: Vec<SslTarget>, deps: ManagerDeps) -> Self;
  ```

- [ ] **Step 1: 写 failing 状态机测试**

在 `manager.rs` 测试用 fake `CertificateIssuer`（记录 issue 调用、返回预设 `IssuedCertificate` 或错误）、fake `DnsProviderFactory`（记录 create 次数或返回错误）、fake `CertificateDeployer`（记录 provision/validate/sync 调用与参数，可配置 validate/sync/provision 结果）、fixed `Clock`；辅助写 `SslTarget`（ALB default/non-default 或 Local，DNS/部署凭据无关）。
```rust
#[test] fn manager_config_new_uses_spec_defaults() { /* 30d, 12h */ }
#[tokio::test] async fn valid_state_only_syncs_and_clears_previous() { /* save state valid domains/not_after>now+30d/previous Some; validate Ok; assert no issue/provision; sync called with cert_id/previous/other set; after ensure previous None persisted */ }
#[tokio::test] async fn expiring_or_mismatched_state_issues_provisions_saves_then_syncs() {
    // cases: no state; expiring exactly <= now+30d; domains mismatch; deploy_driver mismatch; deploy_region mismatch; aliyun cert_identifier "local:..." invalid; validate Err
    // assert issue -> provision -> state saved before sync (fake deployer sync reads state file to verify new cert id present) -> sync -> previous cleared if applicable
}
#[tokio::test] async fn provision_failure_preserves_old_state_and_dns_errors_isolated() { /* provision Err => state file unchanged; next target still processed; issue Err/dns factory Err logged, target error returned, others continue */ }
#[tokio::test] async fn sync_failure_keeps_new_state_and_next_cycle_retries_without_issue() { /* sync Err after state saved; next ensure sees valid state and calls validate+sync only, no issue; previous remains until sync success */ }
#[tokio::test] async fn previous_certificate_is_recorded_only_for_non_default_alb() { /* non-default aliyun previous old id => new state previous Some(old); default => previous None; local => None; same new id => None */ }
#[tokio::test] async fn default_targets_processed_before_others_and_other_cert_ids_exclude_current() { /* targets order input non-default then default; assert calls order default first; sync other_cert_ids includes other targets' cert ids but not current */ }
#[tokio::test] async fn legacy_state_missing_driver_region_is_valid_for_alb() { /* JSON state absent deploy fields => no issue, sync only */ }
#[tokio::test] async fn ensure_is_serialized_and_honors_cancel_between_targets() { /* second ensure waits first; cancel stops before next target */ }
```
测试中状态文件通过 `state::save_state(&config.data_dir.join("ssl-state.json"), ...)` 预置；断言持久化后 `load_state` 内容。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl manager`
Expected: FAIL。

- [ ] **Step 3: 实现 manager.rs 与公共导出**

- `SslManager::new` 组装默认依赖：`AcmeIssuer::new(AcmeIssuerConfig::new(data_dir, email, directory))`、`DefaultDnsProviderFactory`、`DefaultDeployerFactory { data_dir }`、`SystemClock`；`with_deps` 用于测试。
- 字段：`config`, `targets`, `deps`, `ensure_lock: tokio::sync::Mutex<()>`。
- `ensure`：取锁（取消已触发也直接返回空）；`load_state(state_path)`；`Err` 时 `tracing::warn!(error=%err, "failed to load SSL state; starting from empty state")` 并用 `SslStateFile::empty()`；按 `targets` 顺序逐个处理（检查 `cancel.is_cancelled()` 则停止）；每个目标捕获 `Result<(), (String,String)>`（错误上下文 + message），失败记录 `tracing::error!(certificate=%target.id, dns_provider=%target.dns.provider, deploy_driver=deploy_driver_name(&target.deploy), error=%message, "SSL certificate processing failed")` 并 push `TargetError`；成功/失败后继续。返回 `Vec<TargetError>`。
- `ensure_target`：
  - `deployer = deps.deploy_factory.create(target)`（错误→返回）；`prev = state.certificates.get(&target.id).cloned()`；`now = deps.clock.now()`。
  - `state_valid(target, prev.as_ref(), now, config.renew_before)`: 检查 prev 存在、`cert_identifier` 非空、`domains == target.domains`、deploy_driver if Some equals driver、ALB: cert_identifier 不以 `local:` 开头且 deploy_region if Some equals region、`not_after > now + renew_before`。
  - valid 时 `deployer.validate(target, &prev.cert_identifier).await`；失败则视 invalid（继续重签路径，不返回 validate 错误）。
  - valid 路径：`other_ids = other_cert_ids(&state, &target.id)`；`deployer.sync(target, &prev.cert_identifier, prev.previous_cert_identifier.as_deref(), &other_ids).await?`；若 previous Some 且非空：`prev.previous_cert_identifier=None; state.certificates.insert(id, prev); save_state(...)`；返回 Ok。
  - 重签路径：`dns = deps.dns_factory.create(target)?`；`issued = deps.issuer.issue(dns.as_ref(), &target.zone, &target.domains, target.dns.ttl, cancel).await?`；`new_id = deployer.provision(target, &issued).await?`；构造新 `SslCertState { domains: target.domains.clone(), cert_identifier: new_id.clone(), previous_cert_identifier: previous_for_new(...), not_after: issued.not_after, issued_at: issued.issued_at, deploy_driver: Some(driver_name.to_string()), deploy_region: region.map(str::to_string) }`；`state.certificates.insert(id, new_state)`；先 `save_state`（失败返回错误）；`tracing::info!(certificate=%id, dns_provider=%..., deploy_driver=%..., domains=%target.domains.join(","), cert_identifier=%new_id, not_after=%issued.not_after.format(...RFC3339), "SSL certificate updated")`；`deployer.sync(target, &new_id, new_previous.as_deref(), &other_ids).await?`；若 new_previous Some 清空并再保存。
  - `other_cert_ids`: 遍历 state.certificates 排除当前 key，收集 `cert_identifier` 非空且不在空集合；`BTreeSet<String>`。
  - previous 规则：仅 `DeployConfig::AliyunAlb { default: false, .. }` 时，若 prev.cert_identifier 非空且 `!= new_id`，`Some(prev.cert_identifier)`；默认/Local/无 prev/相同 → None。
  - 错误包装：`format!("deployer: {err}")` / `format!("dns provider: {err}")` / `format!("issue certificate: {err}")` / `format!("provision certificate: {err}")` / `format!("sync certificate: {err}")` / `format!("save state: {err}")`，全部使用 `SslError` 的 Display（无凭据）；不要 `{:?}` 输出 targets。
- `run(self, cancel)`：循环调用 `ensure(&cancel)`（内部记录错误；若返回非空可选 `tracing::error!("SSL certificate check failed")` 不重复逐条）；然后 `tokio::select! { _ = cancel.cancelled() => break, _ = tokio::time::sleep(self.config.check_interval) => {} }`。启动立即调用一次 ensure。
- 导出 `SslManagerConfig`, `SslManager`, `TargetError`, constants 在 `lib.rs`。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy -p tessera-ssl --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-ssl/src
git commit -m "feat(ssl): add certificate manager lifecycle and renewal loop"
```

---

### Task 10: CLI `serve`/`check` 接入与回归测试

**Files:**
- Modify: `crates/tessera/Cargo.toml`
- Modify: `crates/tessera/src/main.rs`
- Modify: `crates/tessera/tests/cli.rs`

**Interfaces:**
- Consumes: `tessera_ssl::{collect_targets, SslManager, SslManagerConfig, SslTargetsError}`。
- Produces：`serve` 后台 SSL 任务与 15s 关闭等待；`check` 多站点扫描全局证书校验。

- [ ] **Step 1: 写 failing CLI 测试**

在 `tests/cli.rs` 增加（复用现有测试辅助风格；用 `tempfile` 写临时 `config.toml` 和站点目录；证书配置示例：`[[domains]] host="alpha.example.com" certificate="web"`，`[certificates.web] zone="example.com"`，`[certificates.web.dns] type="aliyun"`，`[certificates.web.deploy] driver="aliyun-alb" listener_id="lsn-test" region="cn-hangzhou" default=<bool>`；入口 `index.js` 写 `app.get("/", function(){ return "ok"; });`）：
```rust
#[test]
fn check_validates_global_alb_listener_defaults() {
    // one site / lsn-test default=false => check --config fails, stderr contains "lsn-test" and "default"
    // set default=true => check --config succeeds, stdout contains "check ok: 1 site(s)"
    // add second site same listener default=true => fails
}
#[test]
fn serve_disables_ssl_on_invalid_targets_but_serves_http() {
    // allocate ephemeral listen port; config.toml [server] listen="127.0.0.1:<port>" base_url="http://127.0.0.1:<port>" [sites] root="sites"
    // site with aliyun-alb default=false (invalid global defaults)
    // spawn `tessera.exe serve --config ...`, poll TCP connect + GET /api/healthz until 200; stderr contains "auto ssl disabled"; kill child and wait
}
```
另保持现有 `check --site` 单站点行为不受全局规则影响（可加 `check --site` on default=false site 仍成功）。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera`
Expected: FAIL（全局校验未实现/`check` 通过或二进制行为不符）。

- [ ] **Step 3: 实现 CLI 接入**

- `crates/tessera/Cargo.toml` 增加 `tessera-ssl = { path = "../tessera-ssl" }`、`tokio-util.workspace = true`。
- `serve_command`：
  - 在移动 `app` 字段前保存 `ssl_targets` 与 `ssl_config = SslManagerConfig::new(data_dir.clone(), app.acme.email.clone(), app.acme.directory.clone())`；`collect_targets(&app)` 失败时 `tracing::error!(error = %err, "auto ssl disabled: invalid certificate targets")` 并按无目标处理；不返回错误。
  - 构造 `HostConfig` / `build_host` 后：创建 `let cancel = tokio_util::sync::CancellationToken::new();`；若有 targets，`tokio::spawn(SslManager::new(ssl_config, ssl_targets).run(cancel.clone()))` 保存 JoinHandle。
  - `host.serve(async move { shutdown_signal().await; shutdown_cancel.cancel(); }).await`；返回后 `cancel.cancel()`；若有 SSL handle，`tokio::time::timeout(Duration::from_secs(15), &mut handle).await`；超时则 `handle.abort()` 并 `tracing::warn!("ssl task did not stop within shutdown grace period")`；若 join 返回 Err 记录 WARN；然后返回 HTTP serve 结果。
  - 无证书目标时不创建/不等待 SSL 任务。
- `check_command`：
  - `let sites_root = app.sites.root.clone();`（不要移动 `app.sites.root`）；站点扫描与失败收集照旧；在判断 failures 之前，若 `args.site.is_none()` 且 `failures.is_empty()` 调用 `collect_targets(&app)`，Err 时加入 failures（`format!("certificates: {err}")`）；输出/退出码沿用现有逻辑。`--site` 路径不调用。
- 保持现有 CLI 测试全部通过。

- [ ] **Step 4: 运行测试与检查**

Run: `cargo test -p tessera -p tessera-ssl`；`cargo fmt --all -- --check`；`cargo clippy --workspace --all-targets -- -D warnings`
Expected: PASS。

- [ ] **Step 5: Commit**

```bash
git add crates/tessera Cargo.lock
git commit -m "feat: wire auto SSL into serve and check"
```

---

### Task 11: README 文档更新与全量验证

**Files:**
- Modify: `README.md`
- (No source changes except fixes if checks fail)

**Interfaces:**
- Consumes: Tasks 1–10。

- [ ] **Step 1: 更新 README**

修改并核对：
- 移除/改写“`[certificates.*]` 仅解析校验、证书签发/部署属于后续阶段”“自动 SSL/ACME 尚未实现”等过时描述；说明阶段 4 已实现自动 SSL。
- 在配置章节补充证书配置示例说明：`[certificates.<name>]` 的 `zone`/`extra_domains`、`[certificates.<name>.dns]`（`aliyun` 用 `access_key_id`/`access_key_secret`，`dnspod` 用 `secret_id`/`secret_key`，可选 `endpoint`/`ttl`）、`[certificates.<name>.deploy]`（`aliyun-alb`：`listener_id`/`region`/`default` + 内联凭据；`local`：仅 `driver = "local"`）。
- 新增“自动 SSL”章节说明：`[acme] email/directory`（空目录=Let's Encrypt 生产）、启动立即巡检 + 每 12 小时、到期前 30 天续期、DNS-01 流程与权威 NS 等待、状态文件 `data/ssl-state.json` v2、账户密钥 `data/acme-account.key`（兼容旧 Go 格式）、`local` 输出 `<data_dir>/certs/<site>/<cert>/{fullchain.pem,privkey.pem}` 与权限、ALB 默认/SNI 同步及 previous 清理、失败隔离与非致命行为、`tessera check` 全局 ALB listener 恰好一个 default 的校验。
- 更新“安全与限制/尚未实现”列表（保留阶段 2 完整 DB/内置库与阶段 3 反向代理未实现；删除自动 SSL 未实现；说明证书私钥/AK/SK 不写日志）。
- 不添加生产密钥；示例仅用占位符带注释。

- [ ] **Step 2: 运行文档与全量验证**

Run（逐项；cargo 网络不可用时仅构建命令可用代理 `HTTP_PROXY`/`HTTPS_PROXY=http://127.0.0.1:7897`）：
```powershell
rg -n "证书签发.*后续|自动 SSL.*未|尚未.*SSL|ACME.*仅|仅.*解析.*校验" README.md
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
cargo zigbuild --release --locked --target x86_64-unknown-linux-musl
.\target\release\tessera.exe --version
```
Expected：README 关键词无过时表述；fmt/clippy/test/release/zigbuild 均成功；`tessera 2.0.0`；注意 workspace 既有 unused dependency manifest warnings 允许（不得新增 clippy 警告）。

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: document automatic SSL support"
```

---

## 验证与后续

- 计划内任务全部完成后进行最终全分支审查；随后单独执行生产部署（保留现有 `acme-account.key`/`ssl-state.json`，备份旧二进制/服务/配置/站点，替换 Linux musl 二进制并重启，验证无新签发、ALB 默认证书与站点/联系表单正常）。
- 若测试或编译暴露依赖 API 差异（如 `instant-acme`/`hickory-proto` 方法名），以本计划约束的行为与测试为准调整实现，不放松超时、兼容与脱敏要求。
