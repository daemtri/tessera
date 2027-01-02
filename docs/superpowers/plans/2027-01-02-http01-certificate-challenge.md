# 自动证书 HTTP-01 验证 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让每个站点证书分组可选 `dns-01` 或 `http-01` 验证；`http-01` 无需 DNS provider 配置，由 tessera 宿主进程响应 ACME 验证文件。

**Architecture:** `tessera-config` 用 `CertificateChallenge` 枚举承载 `dns-01`（`zone` + `DnsConfig`）或 `http-01`；`tessera-ssl` 在内存 `Http01ChallengeStore` 登记 token，ACME 签发按验证方式走 DNS-01 或 HTTP-01 并保证清理；`tessera-host` 在 HTTPS 重定向与站点路由之前按只读 lookup trait 响应 `/.well-known/acme-challenge/<token>`；`main` 将同一份 store 接入两侧。

**Tech Stack:** Rust edition 2024、Tokio、Axum、instant-acme 0.8.6、serde/TOML、tracing。

**Spec:** `docs/superpowers/specs/2027-01-02-http01-certificate-challenge-design.md`

## Global Constraints

- 缺省 `challenge` 为 `dns-01`，现有 DNS-01 配置与行为保持完全兼容。
- `challenge` 仅接受 `dns-01` / `http-01`（trim + 小写后匹配；显式空串非法）。
- `http-01` 禁止 `zone` 与 `[certificates.<name>.dns]`，并禁止绑定域名或 `extra_domains` 中出现通配符。
- HTTP-01 只由宿主进程响应 `/.well-known/acme-challenge/<token>`（在 HTTPS 重定向与站点路由之前），不写磁盘、不依赖外部 Nginx。
- 不新增第三方依赖/crate；只用现有 `instant-acme`、`axum`、`tokio`、`std::sync` 等。
- 不修改 `ssl-state.json` 格式；切换验证方式不强制重签；不新增 CLI/环境变量；日志不输出 key authorization 或凭据。
- 配置错误沿用中文与字段路径风格；`http-01` 不要求公网可达性之外的运行时检测，80 端口/ALB 转发作为部署前提写入 README。
- 每个任务完成后运行对应验证并单独提交。

## Review Focus

- HTTP-01 已启用时，对未知或非法 token 的 GET/HEAD（包括带 `X-Forwarded-Proto: http`）必须返回 404，不能落入 301 HTTPS 重定向 — Task 2 的 host 测试覆盖。
- HTTP-01 订单被取消、challenge ready 失败或超时时，已登记 token 必须从共享表清空 — Task 3 的 ACME 测试覆盖。
- 把已持有有效证书的站点切换为 `http-01` 后不得触发重签或调用 DNS provider — Task 1 的 `valid_state_under_http01_only_syncs` 覆盖。
- `http-01` 配 `zone`、配 `dns`、配通配符时必须在配置解析/`tessera check` 阶段失败 — Task 1 配置测试与 Task 4 CLI 测试覆盖。
- 未配置任何 HTTP-01 目标（`acme_challenges: None`）的宿主不得拦截该路径，旧行为（含重定向）保持不变 — Task 2 的 disabled 测试覆盖。

---

### Task 1: 配置验证方式模型与 SSL 目标/管理器分流

**Files:**
- Modify: `crates/tessera-config/src/site.rs`
- Modify: `crates/tessera-config/src/lib.rs`
- Test: `crates/tessera-config/tests/config.rs`
- Modify: `crates/tessera-ssl/src/targets.rs`
- Test: `crates/tessera-ssl/tests/targets.rs`
- Modify: `crates/tessera-ssl/src/dns/mod.rs`, `crates/tessera-ssl/src/dns/aliyun.rs`, `crates/tessera-ssl/src/dns/dnspod.rs`
- Modify: `crates/tessera-ssl/src/acme.rs`
- Modify: `crates/tessera-ssl/src/manager.rs`
- Modify: `crates/tessera-ssl/src/deploy/local.rs`, `crates/tessera-ssl/src/deploy/aliyun_alb.rs`（仅测试构造 `SslTarget`）
- Modify: `crates/tessera-host/src/sites/workspace.rs`（测试中 `certificates["web"].zone` 断言改为匹配 `CertificateChallenge::Dns01`）

**Interfaces:**
- Produces（`tessera-config`，并在 `lib.rs` re-export）:
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum CertificateChallenge {
      Dns01 { zone: String, dns: DnsConfig },
      Http01,
  }
  impl CertificateChallenge {
      pub fn method(&self) -> &'static str; // "dns-01" | "http-01"
  }
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct CertificateConfig {
      pub challenge: CertificateChallenge,
      pub extra_domains: Vec<String>,
      pub deploy: DeployConfig,
  }
  ```
- Produces（`tessera-ssl`）:
  ```rust
  pub struct SslTarget {
      pub id: String,
      pub site_id: String,
      pub name: String,
      pub domains: Vec<String>,
      pub challenge: CertificateChallenge,
      pub deploy: DeployConfig,
  }
  #[derive(Clone)]
  pub(crate) enum IssueChallenge<'a> {
      Dns01 { dns: &'a dyn DnsProvider, zone: &'a str, ttl: u32 },
      Http01,
  }
  pub(crate) trait CertificateIssuer: Send + Sync {
      async fn issue(
          &self,
          challenge: IssueChallenge<'_>,
          domains: &[String],
          cancel: &CancellationToken,
      ) -> Result<IssuedCertificate, SslError>;
  }
  ```
- Consumes: 现有 `DnsConfig`、`DeployConfig`、`SslError`、`DnsProviderFactory`。

- [ ] **Step 1: 编写失败的配置解析测试**（`crates/tessera-config/tests/config.rs`）

新增以下测试（放在 `site_certificate_validation_errors` 附近），并更新既有 `site_certificates_parse_and_validate` / `site_certificate_debug_redacts_credentials` 中 `web.zone`/`web.dns`/`edge.dns` 直接字段访问为匹配 `challenge` 的 `CertificateChallenge::Dns01 { zone, dns }` 分支（测试期望值保持不变：`zone == "example.com"`、`dns.provider == "aliyun"` 等；`debug` 测试中先从匹配分支取出 `dns` 再 `format!("{:?}", dns)`）。新增测试：

```rust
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
        err.to_string().contains("HTTP-01 不支持通配符域名 *.demo.example.com"),
        "{err}"
    );

    let wildcard_extra = format!(
        "{header}[certificates.web]\nchallenge = \"http-01\"\nextra_domains = [\"*.demo.example.com\"]\n[certificates.web.deploy]\ndriver = \"local\"\n"
    );
    let err = parse_site_config("demo", &wildcard_extra, SiteEntryKind::Js).unwrap_err();
    assert!(
        err.to_string().contains("HTTP-01 不支持通配符域名 *.demo.example.com"),
        "{err}"
    );
}

#[test]
fn site_certificate_invalid_challenge_value_is_rejected() {
    let header = "base_url = \"https://demo.example.com\"\n[[domains]]\nhost = \"demo.example.com\"\ncertificate = \"web\"\n";
    for bad in ["tls-alpn-01", ""] {
        let src = format!(
            "{header}[certificates.web]\nchallenge = \"{bad}\"\nzone = \"example.com\"\n[certificates.web.dns]\ntype = \"aliyun\"\n[certificates.web.deploy]\ndriver = \"local\"\n"
        );
        let err = parse_site_config("demo", &src, SiteEntryKind::Js).unwrap_err();
        assert!(err.to_string().contains("challenge 无效"), "{bad}: {err}");
    }
}
```

- [ ] **Step 2: 运行配置测试确认失败**

Run: `cargo test -p tessera-config site_certificate_`
Expected: 编译失败（`CertificateChallenge` 未定义）或新断言失败。

- [ ] **Step 3: 实现配置解析与校验**

`crates/tessera-config/src/site.rs`：
- 新增 `CertificateChallenge` 与 `method()`；`CertificateConfig` 改为 `challenge/extra_domains/deploy`。
- `RawCertificate` 增加 `challenge: Option<String>`。
- 重写 `parse_certificates` 每个证书的解析顺序：
  1. 校验证书名、至少一个绑定域名。
  2. 解析 `challenge`：`None => "dns-01"`；`Some(raw)` 先 `trim().to_ascii_lowercase()`，仅 `"dns-01" | "http-01"` 合法，否则 `ConfigError::invalid(format!("{cert_field}.challenge"), "challenge 无效（支持 dns-01、http-01）")`。
  3. 若为 `http-01`：`raw.zone.is_some()` 返回 `ConfigError::invalid(format!("{cert_field}.zone"), "HTTP-01 不需要 zone")`；`raw.dns.is_some()` 返回 `ConfigError::invalid(format!("{cert_field}.dns"), "HTTP-01 不需要 dns 配置")`。
  4. 解析 `extra_domains`（仍校验非空数组、每项 `normalize_domain(..., true)`、去重）；组装 SAN（绑定域名声明顺序 + extras，去重，跨证书域名唯一，数量 1–100）。
  5. 若为 `http-01`：遍历绑定域名与 `extra_domains`，任一项以 `"*."` 开头则返回 `ConfigError::invalid(&cert_field, format!("HTTP-01 不支持通配符域名 {host}"))`。
  6. 若为 `dns-01`：`zone` 必填/规范化，所有 SAN 必须 `domain_in_zone(host, &zone)`（沿用现有错误字段与提示）；`dns` 必填并调用 `parse_dns`（逻辑不变）。
  7. `deploy` 必填并调用 `parse_deploy`（不变）。
  8. 构造 `CertificateChallenge::Dns01 { zone, dns }` 或 `CertificateChallenge::Http01` 及 `CertificateConfig`。
- `crates/tessera-config/src/lib.rs` 导出 `CertificateChallenge`。

- [ ] **Step 4: 运行配置测试确认通过**

Run: `cargo test -p tessera-config`
Expected: 全部 PASS。

- [ ] **Step 5: 更新 SslTarget、DNS provider 与测试构造**

- `crates/tessera-ssl/src/targets.rs`：`SslTarget` 字段用 `challenge: CertificateChallenge` 替换 `zone`/`dns`；`collect_targets` 写入 `challenge: cert.challenge.clone()`。
- `crates/tessera-ssl/tests/targets.rs`：断言改为 `assert_eq!(zeta.challenge, CertificateChallenge::Dns01 { zone: "zeta.example.com".into(), dns: DnsConfig { ... } })`（其余字段同原断言），alpha 同理；新增：
  ```rust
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
  ```
- `crates/tessera-ssl/src/dns/aliyun.rs`（`AliyunDnsProvider::from_target`）与 `dnspod.rs`（`DnspodProvider::from_target`）：先匹配
  ```rust
  let CertificateChallenge::Dns01 { dns, .. } = &target.challenge else {
      return Err(SslError::Dns("http-01 targets do not use a DNS provider".to_string()));
  };
  ```
  然后把函数体里的 `target.dns` 替换为 `dns`；`dns/mod.rs` 的 `DefaultDnsProviderFactory::create` 同样提取 `Dns01 { dns, .. }`，`Http01` 返回 `SslError::Dns("dns provider requested for http-01 target".to_string())`，并按 `dns.provider` 分支。所有 `make_target` 测试辅助函数改为 `challenge: CertificateChallenge::Dns01 { zone: "example.com".to_string(), dns: DnsConfig { ... } }`。在 `dns/mod.rs` 测试中新增 `default_factory_rejects_http01_target`（构造 `challenge: CertificateChallenge::Http01` 的目标，断言 `SslError::Dns` 且消息含 `"http-01"`）。
- `crates/tessera-ssl/src/deploy/local.rs` 与 `deploy/aliyun_alb.rs` 的测试 `make_target` 同样把 `zone`/`dns` 字段包进 `CertificateChallenge::Dns01`。
- `crates/tessera-host/src/sites/workspace.rs:1541`：`certificates["web"].zone` 断言改为匹配 `loaded.config.certificates["web"].challenge` 的 `CertificateChallenge::Dns01 { zone, .. } => assert_eq!(zone, "example.com")`（需 `use tessera_config::CertificateChallenge;` 或用全路径）。

- [ ] **Step 6: 更新 ACME 接口与管理器分流（HTTP-01 暂时返回未实现错误）**

`crates/tessera-ssl/src/acme.rs`：
- 定义 `pub(crate) enum IssueChallenge<'a> { Dns01 { dns: &'a dyn DnsProvider, zone: &'a str, ttl: u32 }, Http01 }`（`#[derive(Clone, Copy)]` 可加）。
- 更新 `CertificateIssuer::issue` 与 `AcmeIssuer::issue` 签名。`AcmeIssuer::issue` 先做公共校验（`domains.is_empty()`、空域名、`cancel.is_cancelled()`），然后：
  ```rust
  let IssueChallenge::Dns01 { dns, zone, ttl } = challenge else {
      return Err(SslError::Acme("http-01 issuance is not implemented".to_string()));
  };
  ```
  保留原有 `zone.trim().is_empty()` 校验及后续 DNS-01 逻辑原样（`dns` 变量即 `&dyn DnsProvider`）。
- 更新 acme.rs 测试中所有 `.issue(&dns, "guizhouxinfu.com", &domains, 600, &cancel)`（及 ttl 300 的那处）为：
  ```rust
  .issue(
      IssueChallenge::Dns01 { dns: &dns, zone: "guizhouxinfu.com", ttl: 600 },
      &domains,
      &cancel,
  )
  ```

`crates/tessera-ssl/src/manager.rs`：
- `ensure_target` 在状态有效分支之后、签发之前按 `target.challenge` 分流：
  ```rust
  let (issued, dns_provider) = match &target.challenge {
      CertificateChallenge::Dns01 { zone, dns } => {
          let provider = self
              .deps
              .dns_factory
              .create(target)
              .map_err(|err| stage_error("dns provider", err))?;
          let issued = self
              .deps
              .issuer
              .issue(
                  IssueChallenge::Dns01 {
                      dns: provider.as_ref(),
                      zone: zone.as_str(),
                      ttl: dns.ttl,
                  },
                  &target.domains,
                  cancel,
              )
              .await
              .map_err(|err| stage_error("issue certificate", err))?;
          (issued, dns.provider.as_str())
      }
      CertificateChallenge::Http01 => {
          let issued = self
              .deps
              .issuer
              .issue(IssueChallenge::Http01, &target.domains, cancel)
              .await
              .map_err(|err| stage_error("issue certificate", err))?;
          (issued, "-")
      }
  };
  ```
  删除旧的无条件 `dns_factory.create` / `issue` 调用；保留后续 `provision`/状态保存/`sync` 不变。
- 日志：`ensure()` 错误日志与成功日志用 `challenge = %target.challenge.method()` 和 `dns_provider = %...`（HTTP-01 为 `"-"`，可加辅助函数 `challenge_dns_provider(target)`），不输出凭据。
- 测试：更新 `FakeIssuer`、`IssueCall` 与 `make_target`：
  ```rust
  #[derive(Clone, Debug, PartialEq, Eq)]
  enum IssuedVia {
      Dns01 { zone: String, ttl: u32 },
      Http01,
  }
  struct IssueCall { via: IssuedVia, domains: Vec<String> }
  ```
  `FakeIssuer::issue` 按 `IssueChallenge` 记录 `via`（Dns01 继续按 `zone` 查 `fail_zones`；Http01 记 `IssuedVia::Http01`）。更新既有断言 `issue_calls[0].zone`/`issue_calls[0].ttl` 为 `assert_eq!(issue_calls[0].via, IssuedVia::Dns01 { zone: "example.com".into(), ttl: 300 }, "case {case}");`。
  新增辅助与测试：
  ```rust
  fn make_http01_target(id: &str, zone: &str) -> SslTarget {
      let (site_id, name) = id.split_once('/').expect("target id has slash");
      SslTarget {
          id: id.to_string(),
          site_id: site_id.to_string(),
          name: name.to_string(),
          domains: vec![zone.to_string(), format!("www.{zone}")],
          challenge: CertificateChallenge::Http01,
          deploy: DeployConfig::Local,
      }
  }

  #[tokio::test]
  async fn http01_target_skips_dns_factory_and_issues() {
      let env = TestEnv::new();
      let target = make_http01_target("site/cert", "example.com");
      let manager = env.manager(vec![target.clone()]);
      let errors = manager.ensure(&CancellationToken::new()).await;
      assert!(errors.is_empty(), "unexpected errors: {errors:?}");
      assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
      let issue_calls = env.issuer.calls.lock().expect("issuer calls");
      assert_eq!(issue_calls.len(), 1);
      assert_eq!(issue_calls[0].via, IssuedVia::Http01);
      assert_eq!(issue_calls[0].domains, target.domains);
      drop(issue_calls);
      assert_eq!(
          env.world.provision_calls.lock().expect("provision calls").as_slice(),
          &["site/cert".to_string()]
      );
      let state = env.load_state().expect("state");
      assert_eq!(state.certificates["site/cert"].cert_identifier, "cert-new");
  }

  #[tokio::test]
  async fn valid_state_under_http01_only_syncs() {
      let env = TestEnv::new();
      let target = make_http01_target("site/cert", "example.com");
      let cert = cert_state_for(&target, "cert-valid", env.now + TimeDuration::days(60));
      env.save_state(&state_with(&target, cert));
      let manager = env.manager(vec![target.clone()]);
      let errors = manager.ensure(&CancellationToken::new()).await;
      assert!(errors.is_empty(), "unexpected errors: {errors:?}");
      assert!(env.issuer.calls.lock().expect("issuer calls").is_empty());
      assert_eq!(env.dns_factory.calls.load(Ordering::SeqCst), 0);
      assert_eq!(
          env.world.validate_calls.lock().expect("validate calls").as_slice(),
          &[("site/cert".to_string(), "cert-valid".to_string())]
      );
      assert_eq!(env.world.sync_calls.lock().expect("sync calls").len(), 1);
  }
  ```
- 确保 `manager.rs` 测试导入 `CertificateChallenge`（`use tessera_config::{CertificateChallenge, DeployConfig, DnsConfig};`）。

- [ ] **Step 7: 运行 tessera-ssl 测试**

Run: `cargo test -p tessera-ssl`
Expected: 全部 PASS（含新增 target/manager/DNS factory 测试与既有 DNS-01 ACME 测试）。

- [ ] **Step 8: 提交**

```bash
git add crates/tessera-config crates/tessera-ssl
git commit -m "feat: add certificate challenge selection model"
```

---

### Task 2: HTTP-01 challenge 共享表与宿主验证文件路由

**Files:**
- Create: `crates/tessera-ssl/src/challenge.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`
- Modify: `crates/tessera-host/src/lib.rs`
- Modify: `crates/tessera-host/src/router.rs`
- Test: `crates/tessera-host/tests/host_http01.rs`（新建）
- Modify（仅补 `acme_challenges: None`）: `crates/tessera/src/main.rs`、`crates/tessera-host/src/registry.rs`、`crates/tessera-host/src/lib.rs` 内测试、`crates/tessera-host/tests/host_admin_demo.rs`、`host_core.rs`、`host_db.rs`、`host_js_builtins.rs`、`host_proxy.rs`、`host_reload.rs`、`host_sites_capability.rs`

**Interfaces:**
- Produces（`tessera-ssl`）:
  ```rust
  #[derive(Clone, Debug, Default)]
  pub struct Http01ChallengeStore { /* Arc<Mutex<HashMap<String, String>>> */ }
  impl Http01ChallengeStore {
      pub fn new() -> Self;
      pub fn insert(&self, token: &str, key_authorization: &str);
      pub fn remove(&self, token: &str);
      pub fn lookup(&self, token: &str) -> Option<String>;
  }
  ```
- Produces（`tessera-host`）:
  ```rust
  pub trait AcmeChallengeLookup: Send + Sync + std::fmt::Debug {
      fn lookup(&self, token: &str) -> Option<String>;
  }
  // HostConfig 新增字段
  pub acme_challenges: Option<Arc<dyn AcmeChallengeLookup>>,
  ```
- Consumes: 无（宿主只依赖 trait；store 由 Task 3/4 接线）。

- [ ] **Step 1: 编写 challenge store 单元测试**

新建 `crates/tessera-ssl/src/challenge.rs`，加入 `#[cfg(test)] mod tests`，测试：
```rust
#[test]
fn insert_lookup_remove_roundtrip() {
    let store = Http01ChallengeStore::new();
    assert_eq!(store.lookup("tok"), None);
    store.insert("tok", "tok.thumb");
    assert_eq!(store.lookup("tok").as_deref(), Some("tok.thumb"));
    store.remove("tok");
    assert_eq!(store.lookup("tok"), None);
    store.remove("tok"); // idempotent
}

#[test]
fn clone_shares_state_and_insert_overwrites() {
    let a = Http01ChallengeStore::new();
    let b = a.clone();
    a.insert("tok", "v1");
    b.insert("tok", "v2");
    assert_eq!(a.lookup("tok").as_deref(), Some("v2"));
    b.remove("tok");
    assert_eq!(a.lookup("tok"), None);
}
```
在 `crates/tessera-ssl/src/lib.rs` 声明 `mod challenge; pub use challenge::Http01ChallengeStore;`（先建测试再补实现；实现用 `Arc<Mutex<HashMap<String, String>>>`，锁 poison 用 `.lock().unwrap_or_else(|e| e.into_inner())`）。

- [ ] **Step 2: 实现并运行 store 测试**

Run: `cargo test -p tessera-ssl challenge`
Expected: PASS。

- [ ] **Step 3: 编写失败的宿主验证文件路由测试**

新建 `crates/tessera-host/tests/host_http01.rs`。构造一个带正常站点（`base_url = "https://a.example.com"`，`[[domains]] host = "a.example.com"`，entry `index.js` 返回 `"site"`）的临时目录；定义：

```rust
#[derive(Debug)]
struct TestLookup(std::collections::HashMap<String, String>);

impl tessera_host::AcmeChallengeLookup for TestLookup {
    fn lookup(&self, token: &str) -> Option<String> {
        self.0.get(token).cloned()
    }
}
```

用 helper 构造 `HostConfig`（`acme_challenges: Some(Arc::new(TestLookup(...)))` 或 `None`）并 `build_host(...).unwrap().router()`；用 `tower::ServiceExt::oneshot` 发请求。测试用例与断言：

1. `serves_challenge_before_redirect_and_host_routing`：
   - lookup 含 `"tok_1" => "tok_1.thumbprint"`。
   - GET `/.well-known/acme-challenge/tok_1`，Host 用 `unknown.example.com`，带 `x-forwarded-proto: http`：期望 `200`，body == `tok_1.thumbprint`，`content-type == "text/plain; charset=utf-8"`，`cache-control == "no-store"`，无 `location`。
   - 同样请求 Host `a.example.com` + `x-forwarded-proto: http` 仍为 `200`（不被 301 重定向）。
2. `head_and_non_get_methods_on_challenge_path`：
   - HEAD 有效 token：`200`，body 为空，`cache-control: no-store`。
   - POST 有效 token：`405`，`allow == "GET, HEAD"`，`cache-control: no-store`。
3. `missing_or_invalid_token_returns_404_without_redirect`：
   - GET 未知 token、GET `/.well-known/acme-challenge/`（空 token）、GET `/.well-known/acme-challenge/bad.token`、GET `/.well-known/acme-challenge/tok/extra`、HEAD 未知 token，均 Host `a.example.com` + `x-forwarded-proto: http`：期望 `404`，`cache-control: no-store`，无 `location`（不落入 301，也不落入站点 runtime），HEAD 响应体为空。
4. `challenge_path_not_intercepted_when_lookup_disabled`：
   - `acme_challenges: None`，GET `/.well-known/acme-challenge/tok_1`，Host `a.example.com` + `x-forwarded-proto: http`：期望 `301` 且 `location == "https://a.example.com/.well-known/acme-challenge/tok_1"`。

同时给所有现有 `HostConfig` 字面量（`grep -rn "HostConfig {" crates`）补 `acme_challenges: None`（`main.rs` 先填 `None`，Task 4 再接线）。

- [ ] **Step 4: 运行宿主测试确认失败**

Run: `cargo test -p tessera-host --test host_http01`
Expected: 编译失败（`AcmeChallengeLookup` / `acme_challenges` 未定义）或断言失败。

- [ ] **Step 5: 实现宿主 trait/字段与路由**

`crates/tessera-host/src/lib.rs`：
- 新增 `AcmeChallengeLookup` trait（带 `Debug` 约束），`HostConfig` 新增 `pub acme_challenges: Option<Arc<dyn AcmeChallengeLookup>>`。

`crates/tessera-host/src/router.rs`：
- 常量 `const ACME_CHALLENGE_PREFIX: &str = "/.well-known/acme-challenge/";`
- 在 `handle_inner` 开头（`is_api` 计算之后、`/api/healthz` 与 `wants_https_redirect` 之前）调用：
  ```rust
  if let Some(resp) = handle_acme_challenge(&state, &req) {
      return (resp, "host".into());
  }
  ```
- 实现 `fn handle_acme_challenge(state: &HostState, req: &Request) -> Option<Response>`：
  - `let lookup = state.config.acme_challenges.as_ref()?;`
  - `let token = req.uri().path().strip_prefix(ACME_CHALLENGE_PREFIX)?;`
  - token 合法性：非空、不含 `/`、仅 `[A-Za-z0-9_-]`。
  - 方法校验优先：非 `GET`/`HEAD` → `text_error(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed")` + `Allow: GET, HEAD`。
  - `GET`/`HEAD`：合法且 `lookup.lookup(token)` 为 `Some(value)` → `200`，`Content-Type: text/plain; charset=utf-8`，body 为 `value`；否则 `text_error(StatusCode::NOT_FOUND, "Not Found")`（token 非法同样 404）。
  - 所有响应加 `Cache-Control: no-store`；`HEAD` 时把 body 置为空 `Body::empty()`。
  - 不访问 `state.registry`、不调用 runtime/proxy，不产生重定向。
- 用现有 `text_error` / `TEXT_CONTENT_TYPE` 与 `header::CACHE_CONTROL`。

- [ ] **Step 6: 运行宿主测试确认通过**

Run: `cargo test -p tessera-host --test host_http01` 然后 `cargo test -p tessera-host`
Expected: 全部 PASS。

- [ ] **Step 7: 提交**

```bash
git add crates/tessera-ssl/src/challenge.rs crates/tessera-ssl/src/lib.rs crates/tessera-host crates/tessera/src/main.rs
git commit -m "feat: serve ACME HTTP-01 challenge files from host"
```

---

### Task 3: ACME HTTP-01 签发流程与共享表接线

**Files:**
- Modify: `crates/tessera-ssl/src/acme.rs`
- Modify: `crates/tessera-ssl/src/manager.rs`
- Modify: `crates/tessera-ssl/src/lib.rs`（如需要导出/配置字段无需额外导出）

**Interfaces:**
- Consumes: Task 1 的 `IssueChallenge`、`CertificateIssuer` 签名；Task 2 的 `Http01ChallengeStore`。
- Produces:
  ```rust
  // AcmeIssuerConfig
  pub http01_challenges: Arc<Http01ChallengeStore>;
  impl AcmeIssuerConfig {
      pub fn with_http01_challenges(self, store: Arc<Http01ChallengeStore>) -> Self;
  }
  // SslManagerConfig
  pub http01_challenges: Arc<Http01ChallengeStore>;
  impl SslManagerConfig {
      pub fn with_http01_challenges(mut self, store: Arc<Http01ChallengeStore>) -> Self;
  }
  ```
  `AcmeIssuer::issue(IssueChallenge::Http01, ...)` 完整实现；`verify_finalize(&self, order: &mut Order, challenge_type: ChallengeType, cancel: &CancellationToken)`（`ChallengeType` 是 `Clone` 非 `Copy`，循环内用 `challenge_type.clone()`）。

- [ ] **Step 1: 编写失败的 HTTP-01 ACME 测试**

在 `crates/tessera-ssl/src/acme.rs` 测试模块扩展 fake：
- `FakeAcmeConfig` 增加 `challenge_type: &'static str`（默认 `"dns-01"`；`fake_acme_config` 中设置）。
- `/authz/` 与 `/chal/` 响应的 `challenges[0].type` 使用 `guard.config.challenge_type`。
- `FakeAcmeHttp` 增加字段：
  ```rust
  http01_store: Option<Arc<Http01ChallengeStore>>,
  http01_observed: Arc<Mutex<Vec<(String, String)>>>,
  ```
  提供 `FakeAcmeHttp::new_with_http01_store(config, store)`（`new` 委托为 `None`）与 `fn http01_observed(&self) -> Vec<(String, String)>`。
- 在 `POST /chal/{index}` 分支、标记 ready 之前，若 `challenge_type == "http-01"`：
  - 取 `runtime.token`，用 `http01_store.as_ref()` 查找；store 缺失或 `lookup` 返回 `None` 时返回 `problem_response(400, "http-01 token not served", &nonce)`；
  - 命中时把 `(token, value)` push 到 `http01_observed`。

新增测试（使用现有 `acme_test_config`、`test_issuer`；store 通过 `cfg.http01_challenges = store.clone()` 或 `with_http01_challenges` 注入）：

```rust
#[tokio::test]
async fn issue_http01_completes_order_and_cleans_tokens() {
    let dir = tempdir().expect("tempdir");
    let domains = vec!["example.com".to_string(), "www.example.com".to_string()];
    let store = Arc::new(Http01ChallengeStore::new());
    let mut fake_cfg = fake_acme_config(&domains);
    fake_cfg.challenge_type = "http-01";
    let fake = FakeAcmeHttp::new_with_http01_store(fake_cfg, store.clone());
    let dns = MockDns::new();
    let lookup = FakeTxtLookup::new(&dns);
    let cfg = acme_test_config(dir.path()).with_http01_challenges(store.clone());
    let issuer = test_issuer(cfg, &lookup, &fake);
    let cancel = CancellationToken::new();

    let issued = issuer
        .issue(IssueChallenge::Http01, &domains, &cancel)
        .await
        .expect("http-01 issuance should succeed");

    assert!(!issued.cert_pem.is_empty());
    assert!(fake.finalize_called());
    assert_eq!(fake.challenge_ready_calls(), 2);
    let observed = fake.http01_observed();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0].0, "token-1");
    assert!(observed[0].1.starts_with("token-1."));
    assert!(observed[0].1.len() > "token-1.".len());
    assert_eq!(observed[1].0, "token-2");
    assert!(observed[1].1.starts_with("token-2."));
    assert_eq!(store.lookup("token-1"), None);
    assert_eq!(store.lookup("token-2"), None);
    assert!(dns.add_calls().is_empty(), "http-01 must not add TXT");
}
```

另外新增并断言：
- `issue_http01_rejects_wildcard_domains`：`domains = ["*.example.com"]`，`IssueChallenge::Http01` 返回 `Err`，消息含 `"wildcard"`（在建立账户/订单之前校验）。
- `issue_http01_errors_when_dns01_only_offered`：默认 fake（`challenge_type = "dns-01"`），`IssueChallenge::Http01` 返回 `Err`，消息含 `"no http-01 challenge offered"`，store 仍为空。
- `issue_http01_cleans_tokens_when_challenge_ready_fails`：`challenge_type = "http-01"` 且 `challenge_ready_fails = true`；返回 `Err`，`store.lookup("token-1") == None`。
- `issue_http01_cleans_tokens_on_order_timeout`：`challenge_type = "http-01"`、`order_never_ready = true`，配置 `cfg.order_timeout = Duration::from_millis(80)`；返回 `Err` 包含 `"timed out"`，store 为空。
- `issue_http01_cleans_tokens_on_cancel`：`challenge_type = "http-01"`、`stall_path = Some("/chal/1".to_string())`；`tokio::spawn` 运行 `issue`，循环（带 2s 超时）等待 `store.lookup("token-1").is_some()` 后 `cancel.cancel()`；`await` 结果为 `Err(SslError::Cancelled)`，`store.lookup("token-1") == None`。
- 管理器配置测试（`manager.rs`）：`manager_config_carries_http01_challenge_store`：`let store = Arc::new(Http01ChallengeStore::new()); let cfg = SslManagerConfig::new(...).with_http01_challenges(store.clone()); assert!(Arc::ptr_eq(&cfg.http01_challenges, &store));`；并在 `acme_issuer_config_defaults_match_spec` 补 `cfg.http01_challenges.lookup("missing").is_none()`。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-ssl issue_http01`
Expected: 编译失败（`http01_challenges` 字段/构造方法缺失）或断言失败。

- [ ] **Step 3: 实现 store 配置接线与 HTTP-01 签发**

`crates/tessera-ssl/src/acme.rs`：
- `AcmeIssuerConfig` 增加 `pub http01_challenges: Arc<Http01ChallengeStore>`；`new` 初始化为 `Arc::new(Http01ChallengeStore::new())`；`with_http01_challenges` 返回设置后的 `Self`。
- `AcmeIssuer::issue`：
  - 公共校验（domains 非空、无空域名、cancel）后，若 `IssueChallenge::Http01` 且任一声明域名以 `"*."` 开头，返回 `SslError::Acme("http-01 does not support wildcard domains".to_string())`（无需网络/账户）。
  - 抽取/保持公共的账户构建、联系人更新、订单创建逻辑；按 `challenge` 分支：
    - `Dns01 { dns, zone, ttl }`：保留现有 zone 非空校验、TXT 收集/添加/等待/清理与 `verify_finalize(..., ChallengeType::Dns01, ...)` 行为完全一致。
    - `Http01`：第一遍遍历授权（跳过 `Valid`，其他状态保持现有错误语义）：查找 `authz.challenge(ChallengeType::Http01)`，缺失报错 `no http-01 challenge offered for identifier {identifier}`；token 取 `challenge.token.trim()`，空则报错 `empty http-01 challenge token for identifier {identifier}`；key authorization 取 `challenge.key_authorization().as_str().to_string()`；收集 `Vec<(String, String)>`。遍历后把全部 token `insert` 到 `self.cfg.http01_challenges`。然后在 `tokio::select!`（cancel）+ `tokio::time::timeout(self.cfg.order_timeout, self.verify_finalize(&mut order, ChallengeType::Http01, cancel))` 下完成签发；无论结果（成功/错误/超时/取消）都在返回前 `remove` 本次插入的全部 token。HTTP-01 不调用 `dns`、不等待 TXT。
  - `verify_finalize` 增加 `challenge_type: ChallengeType` 参数，第二遍遍历时使用 `authz.challenge(challenge_type.clone())`；缺失错误信息按类型输出 `no dns-01 challenge offered...` / `no http-01 challenge offered...`（保持既有 dns 测试断言）。
- `crates/tessera-ssl/src/manager.rs`：
  - `SslManagerConfig` 增加 `pub http01_challenges: Arc<Http01ChallengeStore>`；`new` 初始化空 store；新增 `with_http01_challenges`。
  - `SslManager::new` 构造 `AcmeIssuerConfig::new(...).with_http01_challenges(config.http01_challenges.clone())`（在移动 config 之前 clone）。

- [ ] **Step 4: 运行 tessera-ssl 全量测试**

Run: `cargo test -p tessera-ssl`
Expected: 全部 PASS（含新增 HTTP-01 测试与既有 DNS-01 测试）。

- [ ] **Step 5: 提交**

```bash
git add crates/tessera-ssl
git commit -m "feat: issue certificates via ACME HTTP-01"
```

---

### Task 4: 主程序接线与 CLI 校验测试

**Files:**
- Modify: `crates/tessera/src/main.rs`
- Test: `crates/tessera/tests/cli.rs`

**Interfaces:**
- Consumes: Task 2 `AcmeChallengeLookup`、`HostConfig.acme_challenges`；Task 3 `Http01ChallengeStore`、`SslManagerConfig::with_http01_challenges`；Task 1 `CertificateChallenge`。
- Produces: 无公共 API 变更。

- [ ] **Step 1: 编写 CLI 检查测试**

在 `crates/tessera/tests/cli.rs` 新增：

```rust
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
    assert!(
        err.contains("HTTP-01 不支持通配符域名"),
        "stderr={err}"
    );
}
```

- [ ] **Step 2: 实现 main 接线**

`crates/tessera/src/main.rs`：
- 新增（文件模块级）：
  ```rust
  #[derive(Debug)]
  struct StoreLookup(std::sync::Arc<tessera_ssl::Http01ChallengeStore>);

  impl tessera_host::AcmeChallengeLookup for StoreLookup {
      fn lookup(&self, token: &str) -> Option<String> {
          self.0.lookup(token)
      }
  }
  ```
- `serve_command` 中：
  - `collect_targets` 得到 `ssl_targets` 后计算：
    ```rust
    let has_http01 = ssl_targets
        .iter()
        .any(|target| matches!(target.challenge, tessera_config::CertificateChallenge::Http01));
    let http01_challenges = std::sync::Arc::new(tessera_ssl::Http01ChallengeStore::new());
    let ssl_config = tessera_ssl::SslManagerConfig::new(
        data_dir.clone(),
        app.acme.email.clone(),
        app.acme.directory.clone(),
    )
    .with_http01_challenges(http01_challenges.clone());
    ```
  - `HostConfig.acme_challenges`：
    ```rust
    acme_challenges: has_http01.then(|| {
        std::sync::Arc::new(StoreLookup(http01_challenges.clone()))
            as std::sync::Arc<dyn tessera_host::AcmeChallengeLookup>
    }),
    ```
  - 若 `collect_targets` 错误分支产生空列表，则 `has_http01 == false`、`acme_challenges == None`（旧行为）。
- 确认没有移动后使用问题（`ssl_targets` 仍传给 `SslManager::new`）。

- [ ] **Step 3: 运行 CLI 测试与编译**

Run: `cargo test -p tessera --test cli check_accepts_http01_certificate_and_rejects_wildcard_http01` 然后 `cargo test -p tessera --test cli`
Expected: 全部 PASS。

- [ ] **Step 4: 提交**

```bash
git add crates/tessera/src/main.rs crates/tessera/tests/cli.rs
git commit -m "feat: wire HTTP-01 challenges into serve"
```

---

### Task 5: README 文档与全量验证

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: 前四个任务实现的配置与行为；无代码 API 变更。

- [ ] **Step 1: 更新 README**

- 顶部功能列表“自动 SSL”改为说明支持 ACME DNS-01 与 HTTP-01，仍支持 Aliyun/DNSPod DNS 与 Aliyun ALB/local 部署。
- “证书配置”章节：
  - 示例中 `[certificates.<name>]` 增加 `challenge = "dns-01"`（注明可省略，默认）。
  - 增加 `http-01` 示例：`challenge = "http-01"`、不写 `zone`、不写 `[certificates.<name>.dns]`、`deploy` 照常配置（示例用 `local` 或 `aliyun-alb`）。
  - 字段说明补充：`challenge` 取值 `dns-01` / `http-01`；`http-01` 禁止 `zone` 与 `dns` 表，禁止任何通配符域名（通配符只能用 `dns-01`）；切换验证方式不强制重签。
- “自动 SSL”章节：
  - 巡检与续期同上；补充 HTTP-01 流程：签发期间在内存登记 token，宿主在 `/.well-known/acme-challenge/<token>` 返回 key authorization，签发结束/失败/超时/取消后清理；不调用 DNS provider；不修改 `ssl-state.json` 格式。
  - 保留 DNS-01 现有描述。
- “安全与限制”：
  - 自动 SSL 说明增加 HTTP-01 前提：公网 80 端口的 `http://<domain>/.well-known/acme-challenge/<token>` 必须转发到 tessera（如 ALB HTTP 80 监听转发，或 Nginx 反代该路径）；宿主自身 HTTPS 重定向不会拦截该路径。通配符证书必须使用 DNS-01。

- [ ] **Step 2: 全量验证**

Run（在仓库根目录）:
```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
Expected: 全部通过；若 `cargo fmt --check` 失败，先 `cargo fmt` 再重跑上述命令。

- [ ] **Step 3: 提交**

```bash
git add README.md
# 若 fmt/clippy 修正了其它已修改文件，一并加入
git commit -m "docs: document HTTP-01 certificate validation"
```
