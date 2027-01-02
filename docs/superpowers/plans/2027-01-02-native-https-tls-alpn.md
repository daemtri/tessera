# 本地 HTTPS 托管与 TLS-ALPN-01 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** tessera 用本地部署证书自己对外提供 HTTPS，并新增 `challenge = "tls-alpn-01"`；`dns-01`、`http-01`、`tls-alpn-01` 三种验证方式都能配合 `local` 部署 + 原生 HTTPS 使用。

**Architecture:** `tessera-host` 新增可选 `https_listen` TLS 监听，按 SNI 从 `<data_dir>/certs/<site>/<cert>/` 读取/缓存本地证书并复用站点路由；同一监听支持 ALPN `acme-tls/1`，按共享内存 `TlsAlpn01ChallengeStore` 动态生成带 `acmeIdentifier` 扩展的临时证书。`tessera-ssl` 负责 ACME `tls-alpn-01` 订单与清理；`tessera-config`/`main.rs` 负责配置与接线。

**Tech Stack:** Rust edition 2024、Tokio、Axum、rustls 0.23、tokio-rustls 0.26、hyper-util 0.1、rcgen 0.14、instant-acme 0.8.6。

**Spec:** `docs/superpowers/specs/2027-01-02-native-https-tls-alpn-design.md`

## Global Constraints

- `server.https_listen` 可选，缺省/空串为 `None`（行为不变）；`--https-listen` 可覆盖；与 `server.listen` 相同地址报错。
- `challenge` 支持 `dns-01`（默认）/`http-01`/`tls-alpn-01`；`tls-alpn-01` 与 `http-01` 一样禁止 `zone`、`[certificates.<name>.dns]`、通配符；错误消息使用方式大写前缀。
- 存在 `tls-alpn-01` 目标时必须配置 `server.https_listen`，由 `collect_targets` 返回 `TlsAlpnListenerMissing`。
- 原生 HTTPS 只读取 `local` 部署证书目录；`dns-01`/`http-01`/`tls-alpn-01` 与部署/HTTPS 托管解耦；通配符仅 `dns-01`。
- 不新增第三方依赖库，只复用 workspace 现有 `rustls`、`tokio-rustls`、`rustls-pemfile`、`rustls-pki-types`、`rcgen`、`hyper`、`hyper-util`、`x509-parser`。
- 不修改 `ssl-state.json` 格式、`local` 文件布局、ALB 行为；切换验证方式不强制重签；不记录私钥/PEM/key authorization。
- HTTP 监听与现有重定向语义不变；不新增直连 HTTP→HTTPS 自动重定向。
- 每个任务结束运行对应测试并提交。

## Review Focus

- TLS-ALPN-01 活跃 challenge 时 ALPN `acme-tls/1` 握手返回带 critical `acmeIdentifier` 扩展（SHA-256 摘要）的域名证书；无活跃 challenge 时该 SNI + `acme-tls/1` 握手必须失败而不是回落到普通证书 — Task 4 host 测试覆盖。
- 普通 HTTPS 客户端只在没有 `acme-tls/1` 时拿到本地部署证书；通配符本地证书匹配单层 SNI，未知 SNI 或缺失/损坏文件握手失败 — Task 3/4 测试覆盖。
- `dns-01`、`http-01` 站点配合 `local` 部署 + `https_listen` 也必须能通过 HTTPS 访问（不仅 `tls-alpn-01`）— Task 4 集成测试覆盖。
- 本地证书文件被续期原子替换后，新 TLS 握手必须使用新证书且无需重启 — Task 3/4 测试覆盖。
- `tls-alpn-01` 订单失败/超时/取消/成功后必须清理共享表；配 `zone`/`dns`/通配符或缺 `https_listen` 必须在配置/`tessera check` 阶段失败 — Task 1/2/5 测试覆盖。

---

### Task 1: `https_listen` 与 `tls-alpn-01` 配置/模型/目标校验

**Files:**
- Modify: `crates/tessera-config/src/app.rs`
- Modify: `crates/tessera-config/src/site.rs`
- Test: `crates/tessera-config/tests/config.rs`
- Modify: `crates/tessera-ssl/src/targets.rs`
- Test: `crates/tessera-ssl/tests/targets.rs`
- Modify: `crates/tessera-ssl/src/acme.rs`（`IssueChallenge::TlsAlpn01` 占位 + 标签）
- Modify: `crates/tessera-ssl/src/manager.rs`
- Modify: `crates/tessera/src/main.rs`（`--https-listen` 参数/覆盖）

**Interfaces:**
- Produces:
  ```rust
  // tessera-config
  pub struct ServerConfig { pub listen: SocketAddr, pub https_listen: Option<SocketAddr>, /* ... */ }
  pub enum CertificateChallenge { Dns01 { zone: String, dns: DnsConfig }, Http01, TlsAlpn01 }
  // tessera-ssl
  pub enum SslTargetsError { /* ... */ TlsAlpnListenerMissing { certificate: String } }
  pub(crate) enum IssueChallenge<'a> { Dns01 { .. }, Http01, TlsAlpn01 }
  ```

- [ ] **Step 1: 写失败配置测试**（`crates/tessera-config/tests/config.rs`）

新增测试：
- `app_https_listen_defaults_parses_and_validates`：默认 `None`；`[server]\nhttps_listen = "0.0.0.0:443"` 解析为 `Some`；空串/空白为 `None`；非法 `"bad"` 报错包含 `server.https_listen`；与 `listen` 相同地址报错（`listen = "127.0.0.1:8443"\nhttps_listen = "127.0.0.1:8443"`）。
- `site_certificate_tls_alpn01_parses_and_validates`：
  - `challenge = " TLS-ALPN-01 "`、无 `zone`/`dns`、精确 `extra_domains` 解析为 `CertificateChallenge::TlsAlpn01`，`method() == "tls-alpn-01"`；
  - 带 `zone = "example.com"` 报错含 `TLS-ALPN-01 不需要 zone`；
  - 带 `[certificates.web.dns]` 报错含 `TLS-ALPN-01 不需要 dns 配置`；
  - 绑定域名或 `extra_domains` 含 `*.demo.example.com` 报错含 `TLS-ALPN-01 不支持通配符域名 *.demo.example.com`；
  - `challenge = "tls-alpn-01"` 仍校验重复域名/至少一个绑定域名。

- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-config https_listen tls_alpn`（或分别跑）预期编译/断言失败。

- [ ] **Step 3: 实现配置**

- `app.rs`：`ServerConfig.https_listen: Option<SocketAddr>`；`RawServerConfig.https_listen: Option<String>`；`default_app_config` 置 `None`；解析 trim 后空→None、非空 parse `SocketAddr` 失败 `ConfigError::invalid("server.https_listen", ...)`；解析出的 `https_listen` 与 `listen` 相等时报 `ConfigError::invalid("server.https_listen", "不能与 server.listen 相同")`。
- `site.rs`：`CertificateChallenge::TlsAlpn01` + `method()`；`RawCertificate.challenge` 解析接受 `"tls-alpn-01"`；非 DNS 方式公共校验使用方式标签（`HTTP-01` / `TLS-ALPN-01`）生成 `zone`/`dns`/通配符错误；非法值提示 `challenge 无效（支持 dns-01、http-01、tls-alpn-01）`。确保现有 HTTP-01 消息完全不变。
- `targets.rs`：新增 `TlsAlpnListenerMissing { certificate: String }` 错误变体及 Display（包含 `server.https_listen` 与证书 ID）；`collect_targets` 在收集后若任一 `target.challenge == CertificateChallenge::TlsAlpn01` 且 `app.server.https_listen.is_none()` 返回该错误。
- `main.rs`：`ServeArgs` 增加 `#[arg(long, value_name = "ADDR")] https_listen: Option<String>`；`merge_serve` 合并；`apply_serve_overrides` 在临时 TOML 中加入 `https_listen` 并覆盖 `app.server.https_listen`。
- `acme.rs`：`IssueChallenge` 增加 `TlsAlpn01`；通配符守卫覆盖 `Http01 | TlsAlpn01`；`issue` 中 `TlsAlpn01` 分支暂时返回 `SslError::Acme("tls-alpn-01 issuance is not implemented".to_string())`；`verify_finalize` `challenge_type_label` 支持 `TlsAlpn01 => "tls-alpn-01"`。
- `manager.rs`：`ensure_target` 的 `Http01` 分支扩展为 `Http01 | TlsAlpn01`，分别构造对应 `IssueChallenge`；`challenge_dns_provider` 返回 `"-"`；测试 `IssuedVia`/`FakeIssuer` 支持 `TlsAlpn01`；新增 `tlsalpn01_target_skips_dns_factory_and_issues`（复制 HTTP-01 用例，断言 `via == IssuedVia::TlsAlpn01`、DNS factory 0 次、状态保存 `cert-new`）与 `valid_state_under_tlsalpn01_only_syncs`。

- [ ] **Step 4: 写/更新 targets 测试**（`crates/tessera-ssl/tests/targets.rs`）

- 新增 `collects_tls_alpn01_target_and_requires_https_listen`：构造带 `[certificates.web] challenge = "tls-alpn-01"`、`deploy.driver = "local"` 的站点；`AppConfig` 默认（`https_listen=None`）调用 `collect_targets` 返回 `SslTargetsError::TlsAlpnListenerMissing { certificate: "site/web" }`；设置 `app.server.https_listen = Some("0.0.0.0:443".parse().unwrap())` 后收集成功且 `challenge == TlsAlpn01`。
- 既有 targets 测试中的 `ServerConfig` 不需要字面重建（走 `parse_app_config`）；检查编译。

- [ ] **Step 5: 运行测试**：`cargo test -p tessera-config`、`cargo test -p tessera-ssl`、`cargo test -p tessera --test cli` 全部 PASS。

- [ ] **Step 6: 提交**：`git add` 相关文件；`git commit -m "feat: configure HTTPS listener and tls-alpn-01 challenge"`

---

### Task 2: TLS-ALPN-01 共享表、ACME 签发与管理器接线

**Files:**
- Modify: `crates/tessera-ssl/src/challenge.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`
- Modify: `crates/tessera-ssl/src/acme.rs`
- Modify: `crates/tessera-ssl/src/manager.rs`
- Test: `crates/tessera-ssl/src/challenge.rs` 内单元测试、`acme.rs` 测试模块、`manager.rs` 测试

**Interfaces:**
- Produces:
  ```rust
  pub struct TlsAlpn01ChallengeStore { /* Arc<Mutex<HashMap<String, [u8; 32]>>> */ }
  impl TlsAlpn01ChallengeStore {
      pub fn new() -> Self;
      pub fn insert(&self, domain: &str, digest: [u8; 32]);
      pub fn remove(&self, domain: &str);
      pub fn lookup(&self, domain: &str) -> Option<[u8; 32]>;
  }
  // AcmeIssuerConfig / SslManagerConfig:
  pub tls_alpn01_challenges: Arc<TlsAlpn01ChallengeStore>;
  pub fn with_tls_alpn01_challenges(self/mut self, store: Arc<TlsAlpn01ChallengeStore>) -> Self;
  ```

- [ ] **Step 1: 写失败 store 测试与 ACME 测试**

- `challenge.rs`：新增 `TlsAlpn01ChallengeStore` 单元测试：`insert_lookup_remove_and_normalize_domain`（大小写、尾点规范化、覆盖、删除幂等）、`tls_store_clone_shares_state`。
- `acme.rs` fake 扩展：`FakeAcmeConfig.challenge_type` 支持 `"tls-alpn-01"`；`FakeAcmeHttp` 增加 `tls_alpn01_store: Option<Arc<TlsAlpn01ChallengeStore>>` 与 `tls_alpn01_observed: Arc<Mutex<Vec<(String, [u8; 32])>>>`，构造器 `new_with_tls_alpn01_store(config, store)`；`/authz/` 与 `/chal/` 按 `challenge_type` 返回；POST `/chal/{index}` 若 `challenge_type == "tls-alpn-01"`，用该授权域名的规范化 identifier（`runtime.spec.identifier` 去 `*.`）查 store，缺失返回 400 `"tls-alpn-01 token not served"`，命中记录 `(domain, digest)`。
- 新增 ACME 测试：
  - `issue_tls_alpn01_completes_order_and_cleans_tokens`：两域名；fake tls-alpn-01 + store；断言签发成功、`challenge_ready_calls()==2`、observed 两条域名的 32 字节 digest、store 清理为空、无 DNS 调用；
  - `issue_tls_alpn01_rejects_wildcard_domains`：`Err` 含 `wildcard`；
  - `issue_tls_alpn01_errors_when_dns01_only_offered`：默认 dns-01 fake，`Err` 含 `no tls-alpn-01 challenge offered`；
  - `issue_tls_alpn01_cleans_tokens_when_challenge_ready_fails`、`issue_tls_alpn01_cleans_tokens_on_order_timeout`、`issue_tls_alpn01_cleans_tokens_on_cancel`（仿照 HTTP-01 用例，store 用域名 `example.com`/`www.example.com` 查询为空）。
- `manager.rs`：`manager_config_carries_tls_alpn01_challenge_store`（`Arc::ptr_eq`）；`acme_issuer_config_defaults_match_spec` 补 `cfg.tls_alpn01_challenges.lookup("missing").is_none()`。

- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-ssl tls_alpn01` 预期编译/断言失败。

- [ ] **Step 3: 实现**

- `challenge.rs`：实现 `TlsAlpn01ChallengeStore`，域名规范化函数 `trim().trim_end_matches('.').to_ascii_lowercase()`，锁 poison 恢复，与 HTTP store 同风格。`lib.rs` 导出。
- `acme.rs`：`AcmeIssuerConfig` 增加字段/构造器/`with_tls_alpn01_challenges`；`AcmeIssuer::issue` 删除占位错误并实现 `IssueChallenge::TlsAlpn01` 分支：
  - 第一遍授权遍历（与 HTTP-01 相同状态处理），查找 `ChallengeType::TlsAlpn01`（缺失报 `no tls-alpn-01 challenge offered for identifier {identifier}`）；取域名 `authz.identifier().to_string()`（去首尾空白/小写由 store 负责）与 `challenge.key_authorization().digest()` 转 `[u8; 32]`（长度不符报错）；收集 `Vec<(String, [u8; 32])>`；
  - 写入 `self.cfg.tls_alpn01_challenges.insert(domain, digest)`；`tokio::select!` cancel + `timeout(self.cfg.order_timeout, self.verify_finalize(&mut order, ChallengeType::TlsAlpn01, cancel))`；无论结果返回前对本次全部域名 `remove`；不调用任何 DNS 方法。
- `manager.rs`：字段/`with_tls_alpn01_challenges`；`SslManager::new` 传递给 `AcmeIssuerConfig`。

- [ ] **Step 4: 运行测试**：`cargo test -p tessera-ssl` 全部 PASS。

- [ ] **Step 5: 提交**：`git commit -m "feat: issue certificates via ACME TLS-ALPN-01"`

---

### Task 3: 宿主本地证书 SNI 映射与文件缓存

**Files:**
- Modify: `crates/tessera-host/Cargo.toml`（加入 `rustls`、`rustls-pemfile`、`rustls-pki-types`、`rcgen` 依赖；测试开发依赖按需）
- Modify: `crates/tessera-host/src/registry.rs`
- Create: `crates/tessera-host/src/tls.rs`
- Modify: `crates/tessera-host/src/lib.rs`（`mod tls;`）

**Interfaces:**
- Produces:
  ```rust
  // registry.rs
  impl SiteRegistry {
      pub(crate) fn local_certificate_dir_for(&self, host: &str) -> Option<PathBuf>;
  }
  // tls.rs
  pub(crate) struct LocalCertCache { /* Mutex<HashMap<PathBuf, CachedCert>> */ }
  impl LocalCertCache {
      pub(crate) fn new() -> Self;
      pub(crate) fn load(&self, dir: &Path) -> Option<Arc<rustls::sign::CertifiedKey>>;
  }
  ```

- [ ] **Step 1: 写失败测试**

- `registry.rs` 测试模块新增：
  - `local_certificate_dir_prefers_exact_and_matches_single_label_wildcard`：创建带多个站点/证书的 sites 目录（如站点 `alpha` 域名 `a.example.com` 绑定证书 `exact` local、`wild` 证书 `extra_domains = ["*.example.com"]` local；另一个站点证书 `deploy.driver = "aliyun-alb"` 不匹配）；`SiteRegistry::scan` 后断言 `local_certificate_dir_for("a.example.com")` 返回 exact 证书目录、`local_certificate_dir_for("b.example.com")` 返回 wildcard 证书目录、`local_certificate_dir_for("a.b.example.com")` 不匹配 wildcard 返回 None（除非 exact）、未知域名 None。
- `tls.rs` 单元测试：
  - `local_cert_cache_loads_and_refreshes_cert_files`：用 `rcgen` 生成自签证书/私钥写入临时目录 `fullchain.pem`/`privkey.pem`；`load` 返回 `Some`；覆盖为另一张 SAN/长度不同的证书后再次 `load` 返回不同证书链（证书 DER 不同）；缺失文件/损坏 PEM/不匹配密钥返回 `None`。

- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-host local_cert` 预期失败。

- [ ] **Step 3: 实现**

- `registry.rs`：
  ```rust
  pub(crate) fn local_certificate_dir_for(&self, host: &str) -> Option<PathBuf> {
      let host = normalize_host(host);
      if host.is_empty() { return None; }
      let state = read_lock(&self.state);
      let mut exact = None;
      let mut wildcard = None;
      for (site_id, slot) in &state.slots {
          for (cert_name, cert) in &slot.config.certificates {
              if !matches!(cert.deploy, tessera_config::DeployConfig::Local) { continue; }
              let mut patterns: Vec<&str> = slot.config.domains.iter()
                  .filter(|d| d.certificate.as_deref() == Some(cert_name.as_str()))
                  .map(|d| d.host.as_str()).collect();
              patterns.extend(cert.extra_domains.iter().map(String::as_str));
              for pattern in patterns {
                  let matched = if let Some(base) = pattern.strip_prefix("*.") {
                      host.strip_suffix(base)
                          .and_then(|p| p.strip_suffix('.'))
                          .is_some_and(|label| !label.is_empty() && !label.contains('.'))
                  } else { pattern == host };
                  if matched {
                      let dir = self.config.data_dir.join("certs").join(site_id).join(cert_name);
                      if !pattern.starts_with("*.") { exact.get_or_insert(dir); }
                      else { wildcard.get_or_insert(dir); }
                  }
              }
          }
      }
      exact.or(wildcard)
  }
  ```
  注意 `state.slots` 按键排序，先到先得保持确定性。
- `tls.rs`：
  ```rust
  pub(crate) fn load_certified_key(dir: &Path) -> Option<Arc<CertifiedKey>> {
      let cert_pem = std::fs::read(dir.join("fullchain.pem")).ok()?;
      let key_pem = std::fs::read(dir.join("privkey.pem")).ok()?;
      let certs = rustls_pemfile::certs(&mut std::io::Cursor::new(cert_pem))
          .collect::<Result<Vec<_>, _>>().ok()?;
      if certs.is_empty() { return None; }
      let key = rustls_pemfile::private_key(&mut std::io::Cursor::new(key_pem)).ok()??;
      let signing_key = rustls::crypto::ring::sign::any_supported_type(&key).ok()?;
      let certified = CertifiedKey::new(certs, signing_key);
      // 若 rustls 提供 keys_match() 则校验；不匹配返回 None
      Some(Arc::new(certified))
  }
  ```
  `LocalCertCache::load` 读取两文件 metadata（modified + len），命中缓存则返回缓存值；元数据变化或未命中时读取解析，成功写入缓存；失败移除缓存并返回 `None`。主机权限/错误不写日志或只 debug（不输出 PEM）。
- `Cargo.toml` 加入对应 workspace 依赖。

- [ ] **Step 4: 运行测试**：`cargo test -p tessera-host --lib local_cert`（及 registry 相关）PASS。

- [ ] **Step 5: 提交**：`git commit -m "feat: resolve local site certificates for HTTPS"`

---

### Task 4: 宿主 HTTPS 监听与 TLS-ALPN-01 握手响应

**Files:**
- Modify: `crates/tessera-host/Cargo.toml`（加入 `tokio-rustls`、`hyper`、`hyper-util`、`rcgen`；dev 依赖 `x509-parser`、`rustls` 等）
- Modify: `crates/tessera-host/src/lib.rs`
- Modify: `crates/tessera-host/src/tls.rs`
- Modify: all `HostConfig` literals in tests/main（补 `https_listen: None, tls_alpn_challenges: None`）
- Test: `crates/tessera-host/tests/host_tls.rs`（新建）

**Interfaces:**
- Produces:
  ```rust
  pub trait TlsAlpnChallengeLookup: Send + Sync + std::fmt::Debug {
      fn lookup(&self, domain: &str) -> Option<[u8; 32]>;
  }
  // HostConfig 新增
  pub https_listen: Option<SocketAddr>,
  pub tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>,
  ```
- `tls.rs` 内部：
  ```rust
  pub(crate) fn build_tls_server_config(
      registry: Arc<SiteRegistry>,
      tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>,
  ) -> Result<Arc<rustls::ServerConfig>, String>;
  pub(crate) async fn serve_https(
      listener: tokio::net::TcpListener,
      acceptor: tokio_rustls::TlsAcceptor,
      router: axum::Router,
      shutdown: tokio::sync::watch::Receiver<bool>,
  );
  ```

- [ ] **Step 1: 写失败的 TLS 集成测试**（`crates/tessera-host/tests/host_tls.rs`）

测试辅助：自定义 rustls 客户端 `ServerCertVerifier` 接受自签证书并捕获叶子证书 DER；`rustls::ClientConfig` 使用 ring provider；按需设置 ALPN；`tokio_rustls::TlsConnector` 连接 `127.0.0.1:https_port`；HTTP/1.1 请求用 `tokio::io::AsyncWriteExt` 写入并读到 `\r\n\r\n` 或使用简单解析断言状态行 200。

- 站点 fixture：`site.toml` 的 `base_url = "https://tls.example.com"`、域 `tls.example.com`（证书 `web`，`challenge = "dns-01"` + local，或 `challenge = "tls-alpn-01"`）、`index.js` 返回固定响应；在 `<data>/certs/site/web/` 用 rcgen 写 `fullchain.pem`/`privkey.pem`（SAN 含域名）；`HostConfig { https_listen: Some("127.0.0.1:0"), .. }`。注意需要先取实际端口：测试先 bind 临时 `TcpListener` 取 port 再 drop 或让 Host::serve 使用指定端口（可创建空闲端口辅助）。
- 测试：
  1. `https_serves_local_cert_for_dns01_and_http01_sites`：分别用 `challenge = "dns-01"` 与 `challenge = "http-01"`（`http-01` 站点配 `deploy.driver = "local"`）站点；启动 Host::serve；客户端 ALPN `http/1.1` SNI `tls.example.com`；握手成功、捕获证书 DER 与本地写入证书一致、`GET /api/healthz` 返回 200；证明其他验证模式同样被原生 HTTPS 服务。
  2. `https_wildcard_cert_and_unknown_sni`：本地证书 SAN `*.example.com`，站点域 `*.example.com` 绑定证书；客户端 SNI `a.example.com` 握手成功且请求命中站点；SNI `other.test` 握手失败；无本地证书站点的 SNI 失败。
  3. `https_reloads_replaced_certificate_without_restart`：第一次握手捕获旧证书 DER；覆盖本地证书文件为另一张 SAN/新密钥的证书（长度/内容不同）；第二次握手捕获新 DER 且 != 旧 DER。
  4. `tls_alpn01_serves_acme_challenge_cert_and_fails_when_inactive`：
     - 测试 lookup 表含 `"tls.example.com" => digest [u8;32]`；HostConfig `tls_alpn_challenges: Some(...)`；
     - 客户端 ALPN 仅 `acme-tls/1`、SNI `tls.example.com`：握手成功，协商 ALPN == `acme-tls/1`；用 `x509-parser` 解析捕获叶子证书：SAN 含 `tls.example.com`；存在 OID `1.3.6.1.5.5.7.1.31` 扩展且 critical；扩展 DER 值为 OCTET STRING 包裹 32 字节摘要（可断言扩展 value 包含摘要字节）。握手后服务端连接关闭（客户端读返回 0/EOF 或读错误均可）。
     - 清空 lookup 表（或换域名）后再次 ALPN `acme-tls/1` 握手必须失败（即使本地证书文件存在）。
     - 同域名客户端 ALPN `http/1.1` 仍拿到本地部署证书并成功访问站点。

- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-host --test host_tls` 预期编译/断言失败。

- [ ] **Step 3: 实现**

- `lib.rs`：新增 `TlsAlpnChallengeLookup` trait；`HostConfig` 新增 `https_listen`、`tls_alpn_challenges`；所有字面量补字段（`main.rs` 先填 `None`，Task 5 接线）。
- `tls.rs`：
  - 新增 `AcmeTlsResolver { registry: Arc<SiteRegistry>, tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>, local_cache: LocalCertCache }` 实现 `rustls::server::ResolvesServerCert`（derive/fmt Debug 手动实现避免 registry 不可 Debug——`ResolvesServerCert` 要求 `Debug`，手动 `impl Debug for AcmeTlsResolver` 输出简化信息）。`resolve`:
    - 取 SNI 并 `normalize_host`；空则 None。
    - 检查 `client_hello.alpn()` 是否包含 `b"acme-tls/1"`：若是，则仅当 `tls_alpn_challenges.lookup(domain)` 为 Some(digest) 时生成 challenge 证书返回；否则返回 None。
    - 否则 `registry.local_certificate_dir_for(domain)` → `local_cache.load(&dir)`。
  - `build_acme_challenge_key(domain: &str, digest: &[u8; 32]) -> Result<Arc<rustls::sign::CertifiedKey>, String>`：`rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)`；`CertificateParams::new(vec![domain.to_string()])`；`params.custom_extensions.push(rcgen::CustomExtension::new_acme_identifier(digest))`；`params.self_signed(&key_pair)`；证书 DER → `CertificateDer`；`key_pair.serialize_der()` → `PrivatePkcs8KeyDer` → `PrivateKeyDer::Pkcs8` → `rustls::crypto::ring::sign::any_supported_type`；`CertifiedKey::new(vec![cert_der], signing_key)`。
  - `build_tls_server_config`：`ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider())).with_safe_default_protocol_versions()?.with_no_client_auth().with_cert_resolver(Arc::new(resolver))`；设置 `alpn_protocols = vec![b"acme-tls/1".to_vec(), b"h2".to_vec(), b"http/1.1".to_vec()]`。
  - `serve_https`：accept loop select `shutdown.changed()` 与 `listener.accept()`；每个连接任务 `handshake_timeout = 10s`；`TlsAcceptor::accept`；检查 `tls.get_ref().1.alpn_protocol() == Some(b"acme-tls/1")` → 直接 drop；否则用 `hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new())` + `hyper::service::service_fn` + `router.clone().oneshot(req.map(axum::body::Body::new))`（注入 `ConnectInfo(peer)` 扩展），`serve_connection_with_upgrades(TokioIo::new(tls), service)`；连接 future 与 shutdown 信号 select，关闭时 `graceful_shutdown()` 后限时等待。握手失败 debug 日志不含证书/密钥。
- `lib.rs` `Host::serve`：
  - 绑定 HTTP listener 后，若 `config.https_listen` Some(a)：`TcpListener::bind(a).await` 失败 → `HostError::Bind(...)`；构建 tls config（失败 → `HostError::Config`）；创建 `watch::channel(false)`；spawn `serve_https` task；日志 `"tessera https listening"`。
  - 关闭时发送 watch true，并在 HTTP 排空结束后对 https task 做 `timeout(SHUTDOWN_DRAIN_TIMEOUT)` 等待/超时 abort；确保现有清理（registry.shutdown、stop_watcher）保持。
  - 现有 tests 构造 HostConfig 更新字段；无 https_listen 时行为/时序不变。

- [ ] **Step 4: 运行测试**：`cargo test -p tessera-host --test host_tls` 与 `cargo test -p tessera-host` 全部 PASS。

- [ ] **Step 5: 提交**：`git commit -m "feat: serve native HTTPS and ACME TLS-ALPN-01 handshakes"`

---

### Task 5: 主程序接线、CLI 测试、文档与全量验证

**Files:**
- Modify: `crates/tessera/src/main.rs`
- Test: `crates/tessera/tests/cli.rs`
- Modify: `README.md`

**Interfaces:**
- Consumes: Task 1 `ServerConfig.https_listen`/`CertificateChallenge::TlsAlpn01`/`--https-listen`；Task 2 `TlsAlpn01ChallengeStore`/`with_tls_alpn01_challenges`；Task 4 `HostConfig.https_listen`/`tls_alpn_challenges`/`TlsAlpnChallengeLookup`。
- Produces: 无新公开 API。

- [ ] **Step 1: 写 CLI 测试**（`crates/tessera/tests/cli.rs`）

- `check_tls_alpn01_requires_https_listen`：创建 `sites/tlsalpn` 站点 `challenge = "tls-alpn-01"`、`deploy.driver = "local"`；`config.toml` 无 `https_listen` → `check --config` 失败，stderr 含 `server.https_listen`/证书 ID；配置 `https_listen = "127.0.0.1:0"`（合法地址）→ check 成功输出 `check ok: 1 site(s)`。
- `serve_rejects_invalid_https_listen_override`：`serve --https-listen bad` 配默认/临时 config 退出码 1 且 stderr 含 `invalid CLI override` / `https_listen`（不实际监听）。
- 更新已有 `write_ssl_site_config` 等无需改动（DNS-01 配置继续有效）。

- [ ] **Step 2: 实现 main 接线**

- `main.rs`：新增：
  ```rust
  #[derive(Debug)]
  struct TlsAlpnStoreLookup(std::sync::Arc<tessera_ssl::TlsAlpn01ChallengeStore>);
  impl tessera_host::TlsAlpnChallengeLookup for TlsAlpnStoreLookup {
      fn lookup(&self, domain: &str) -> Option<[u8; 32]> { self.0.lookup(domain) }
  }
  ```
- `serve_command`：`has_http01`/`has_tls_alpn` 分别判断 `CertificateChallenge::Http01` / `TlsAlpn01`；创建 `http01_challenges` 与 `tls_alpn01_challenges`；`SslManagerConfig::new(...).with_http01_challenges(...).with_tls_alpn01_challenges(...)`；`HostConfig { https_listen: app.server.https_listen, acme_challenges: ..., tls_alpn_challenges: has_tls_alpn.then(|| Arc::new(TlsAlpnStoreLookup(...)) as Arc<dyn TlsAlpnChallengeLookup>) }`。
- 复制 `app.server.https_listen` 在移动 `app.server.*` 字段前完成；`collect_targets` 错误分支保持空 targets/无监听证书互不影响。
- 注意 `main.rs` 的 `HostConfig` 字面量中 Task 4 占位的 `None` 替换为真实值。

- [ ] **Step 3: README 更新**

- 顶部功能：自动 SSL 支持 DNS-01 / HTTP-01 / TLS-ALPN-01；新增“本地 HTTPS 托管”（`server.https_listen` 使用 local 部署证书直接提供 HTTPS，支持所有验证方式与通配符证书来 SNI）。
- `config.toml` 示例/字段表补 `https_listen`。
- 证书配置：`challenge` 增加 `tls-alpn-01`，规则（无 zone/dns/通配符；需 `https_listen`）；`local` 部署证书由宿主 HTTPS 使用；示例说明三种方式均可配合 local。
- 自动 SSL：补 TLS-ALPN-01 流程（`acme-tls/1` 临时证书、摘要、清理）；更新 local 部署说明（`https_listen` 时本进程直接用，文件更新自动生效）。
- 安全与限制：替换“本进程不终止 TLS”为原生 HTTPS 与前置 ALB/Nginx 两种模式说明；写明自托管端口要求：`tls-alpn-01` 需公网 TCP 443 直达，`http-01` 需 HTTP 80 可达（可 `listen = "0.0.0.0:80"` 或转发），通配符只能 DNS-01。

- [ ] **Step 4: 全量验证**：`cargo test -p tessera --test cli`、`cargo test --workspace --quiet`、对改动 crate 运行 `cargo clippy --no-deps -- -D warnings` 与 rustfmt 格式化改动文件；已知基线 fmt/clippy 问题记录 ruling。

- [ ] **Step 5: 提交**：`git commit -m "docs: document native HTTPS and TLS-ALPN-01"`
