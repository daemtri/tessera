# 自动证书 HTTP-01 验证支持设计

**状态：** 已批准
**日期：** 2027-01-02

## 1. 背景与目标

当前自动证书只支持 ACME DNS-01：每个 `[certificates.<name>]` 必须配置 `zone` 与 `[certificates.<name>.dns]`，宿主也没有 HTTP 文件验证入口。目标：

- 每个证书分组可显式选择 `dns-01` 或 `http-01` 验证方式。
- `http-01` 不需要配置 DNS provider（不写 `dns`，也不需要 `zone`），由 tessera 宿主进程自行响应 `/.well-known/acme-challenge/<token>`。
- 保持现有 `dns-01` 配置与行为完全向后兼容。

## 2. 范围与非目标

### 2.1 范围

- `tessera-config`：新增 `challenge` 字段解析与两种验证方式的校验规则。
- `tessera-ssl`：HTTP-01 订单签发流程、内存 challenge 表、`SslManager` 按验证方式分流、日志。
- `tessera-host`：在 HTTPS 重定向与站点路由之前响应 ACME 验证文件路径。
- `tessera`：把共享 challenge 表接入宿主与 SSL 管理器。
- 测试与 README 文档。

### 2.2 非目标

- 不实现 TLS-ALPN-01。
- 不支持 HTTP-01 签发通配符证书（Let's Encrypt 限制；通配符必须继续用 DNS-01）。
- 不走外部 Nginx/Caddy 读取 challenge 文件的方式；只由 tessera 宿主进程内响应。
- 不新增 DNS provider、部署驱动、CLI 参数或环境变量。
- 不修改 `ssl-state.json` 格式，不因切换验证方式强制重签。
- 不修改站点管理台的可视化表单（证书配置仍作为高级 TOML 表由原始 TOML 保存/校验处理）。

## 3. 配置模型

### 3.1 TOML 形态

`[certificates.<name>]` 新增可选字段 `challenge`，取值 `dns-01`（默认）或 `http-01`：

```toml
# HTTP-01：不需要 zone 与 [certificates.<name>.dns]
[[domains]]
host = "inkos.guizhouxinfu.com"
certificate = "web"

[certificates.web]
challenge = "http-01"

[certificates.web.deploy]
driver = "aliyun-alb"
listener_id = "<alb-listener-id>"
default = true
access_key_id = "<aliyun-ak-id>"
access_key_secret = "<aliyun-ak-secret>"
```

```toml
# DNS-01：与现有配置一致，challenge 可省略
[certificates.web]
zone = "example.com"
challenge = "dns-01"   # 可省略，默认即为 dns-01

[certificates.web.dns]
type = "aliyun"
access_key_id = "<aliyun-ak-id>"
access_key_secret = "<aliyun-ak-secret>"

[certificates.web.deploy]
driver = "local"
```

### 3.2 校验规则

`challenge` 去首尾空白并转小写后匹配；缺失视为 `dns-01`。非法值报错字段 `certificates.<name>.challenge`：`challenge 无效（支持 dns-01、http-01）`。

- **`dns-01`**：保持现有全部规则不变——`zone` 必填，`[certificates.<name>.dns]` 必填，绑定域名与 `extra_domains` 必须在 `zone` 内，允许单层通配符。
- **`http-01`**：
  - 禁止出现 `zone`（出现即报错 `HTTP-01 不需要 zone`）。
  - 禁止出现 `[certificates.<name>.dns]`（出现即报错 `HTTP-01 不需要 dns 配置`）。
  - 绑定域名与 `extra_domains` 均不得包含通配符（`*.` 开头即报错，提示 `HTTP-01 不支持通配符域名 <host>`）。
  - `extra_domains` 仍须是非空数组、每项是合法精确域名（小写、去尾点、非通配符），去重后与绑定域名合计 1–100 个。
- 其余证书规则两种方式共用：证书名正则、每个证书至少绑定一个域名、同一域名不能属于多个证书、ALB listener 默认证书全局唯一、空数组/未知字段报错。

### 3.3 Rust 类型

`tessera-config` 新增（并从 `lib.rs` 导出）：

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateChallenge {
    Dns01 { zone: String, dns: DnsConfig },
    Http01,
}

impl CertificateChallenge {
    pub fn method(&self) -> &'static str {
        match self {
            Self::Dns01 { .. } => "dns-01",
            Self::Http01 => "http-01",
        }
    }
}

pub struct CertificateConfig {
    pub challenge: CertificateChallenge,
    pub extra_domains: Vec<String>,
    pub deploy: DeployConfig,
}
```

`CertificateConfig` 不再直接持有 `zone` / `dns` 字段（类型上排除“`http-01` 却带 dns 凭据”等非法组合）；现有内部调用点与测试改为匹配 `challenge`。`DnsConfig` 的脱敏 `Debug` 实现不变。

## 4. SslTarget 与管理器

`SslTarget` 改为：

```rust
pub struct SslTarget {
    pub id: String,
    pub site_id: String,
    pub name: String,
    pub domains: Vec<String>,
    pub challenge: CertificateChallenge,
    pub deploy: DeployConfig,
}
```

`collect_targets` 直接克隆 `cert.challenge`；其余聚合、排序与全局校验不变。

`SslManager::ensure_target`：

- `CertificateChallenge::Dns01 { zone, dns }`：按现有流程创建 `DnsProvider` 并以 DNS-01 签发；`zone` 与 `dns.ttl` 照旧传入。
- `CertificateChallenge::Http01`：不调用 `dns_factory.create`，直接以 HTTP-01 签发。
- 签发成功/失败日志增加 `challenge = "dns-01" | "http-01"`；`dns_provider` 仅 DNS-01 输出实际 provider（HTTP-01 输出 `-` 或省略）。不记录 token、key authorization、凭据。
- `state_valid` 不变：切换 `dns-01`/`http-01` 不触发重签，已有有效证书继续使用；到期续期时按当前配置的验证方式签发。`ssl-state.json` 结构不变。

`CertificateIssuer` 接口改为：

```rust
pub(crate) enum IssueChallenge<'a> {
    Dns01 {
        dns: &'a dyn DnsProvider,
        zone: &'a str,
        ttl: u32,
    },
    Http01,
}

#[async_trait]
pub(crate) trait CertificateIssuer: Send + Sync {
    async fn issue(
        &self,
        challenge: IssueChallenge<'_>,
        domains: &[String],
        cancel: &CancellationToken,
    ) -> Result<IssuedCertificate, SslError>;
}
```

`dns_factory.create(target)` 保持签名，但 `DefaultDnsProviderFactory` 仅在 `target.challenge` 为 `Dns01` 时构造对应 provider，否则返回 `SslError::Dns`；Aliyun/DNSPod provider 的 `from_target` 从 `Dns01` 分支取 `dns` 配置。

## 5. HTTP-01 challenge 共享表与宿主路由

### 5.1 共享 challenge 表

`tessera-ssl` 新增公开类型：

```rust
#[derive(Clone, Debug, Default)]
pub struct Http01ChallengeStore {
    /* Arc<Mutex<HashMap<String, String>>> */
}

impl Http01ChallengeStore {
    pub fn new() -> Self;
    pub fn insert(&self, token: &str, key_authorization: &str);
    pub fn remove(&self, token: &str);
    pub fn lookup(&self, token: &str) -> Option<String>;
}
```

- `Clone` 共享同一份内存表；只存在内存中，不落盘。
- 键为 ACME challenge token，值为 key authorization（`<token>.<account-key-thumbprint>`）。
- 生命周期由签发流程保证：HTTP-01 订单收集到 token 后写入，订单结束（成功、失败、超时、取消）全部移除。
- `SslManagerConfig` 新增 `http01_challenges: Arc<Http01ChallengeStore>`；`SslManagerConfig::new` 默认创建空表，并提供 `with_http01_challenges(mut self, store: Arc<Http01ChallengeStore>) -> Self`。`AcmeIssuerConfig` 持有同一个 `Arc`。

### 5.2 宿主接口

`tessera-host` 新增公开 trait：

```rust
pub trait AcmeChallengeLookup: Send + Sync + std::fmt::Debug {
    fn lookup(&self, token: &str) -> Option<String>;
}
```

`HostConfig` 新增字段：

```rust
pub acme_challenges: Option<Arc<dyn AcmeChallengeLookup>>,
```

所有现有 `HostConfig` 测试构造处补 `acme_challenges: None`，保持原有行为。

### 5.3 路由行为

在 `handle_inner` 中、**HTTPS 重定向判断之前**以及站点/主机解析之前处理 ACME 验证路径：

- 仅当 `state.config.acme_challenges` 为 `Some` 时启用；为 `None` 时完全保持旧行为（不拦截该路径）。
- 匹配精确前缀 `/.well-known/acme-challenge/`，剩余部分为 token；token 必须是非空且仅含 `[A-Za-z0-9_-]` 的单段字符串，否则按未找到处理。
- 路径匹配后不再进入 HTTPS 重定向、Host 是否存在检查、站点 runtime、代理路由与请求体限制；验证响应与请求 Host 头无关。
- 方法：
  - `GET`：命中 token 时返回 `200 OK`，`Content-Type: text/plain; charset=utf-8`，`Cache-Control: no-store`，响应体为 key authorization 原文；未命中或非法 token 返回 `404` 纯文本 `Not Found`，同样 `Cache-Control: no-store`，不重定向。
  - `HEAD`：与 `GET` 同状态码与响应头，空响应体。
  - 其他方法：`405 Method Not Allowed`，`Allow: GET, HEAD`。
- 日志沿用现有请求日志（path 含 token 可见），不记录 key authorization；现有安全响应头中间件继续生效。

### 5.4 主程序接线

`main.rs`：

1. 创建 `let http01_challenges = Arc::new(Http01ChallengeStore::new());`。
2. `SslManagerConfig::new(...).with_http01_challenges(http01_challenges.clone())`。
3. 当 `ssl_targets` 中存在 `CertificateChallenge::Http01` 时，`HostConfig.acme_challenges = Some(Arc::new(StoreLookup(http01_challenges)))`，其中 `StoreLookup` 在 `main.rs` 实现 `AcmeChallengeLookup` 并委托 `lookup`；否则为 `None`（未使用 HTTP-01 的部署不占用该路径）。
4. 未配置任何证书目标或 HTTP-01 目标时，自动 SSL 与宿主行为与现状一致。

## 6. ACME HTTP-01 签发流程

`AcmeIssuer::issue` 根据 `IssueChallenge` 分支：

- **DNS-01**：完全保留现有逻辑（TXT 记录添加、权威 NS 等待、第二遍 `Dns01` challenge ready、清理 TXT）。
- **HTTP-01**：
  1. 创建账户、更新联系人（如配置）、以 `domains` 创建订单，均与现有一致。
  2. 第一遍遍历授权：跳过 `valid`；其余授权查找 `ChallengeType::Http01`，不存在则报错 `no http-01 challenge offered for identifier <identifier>`；读取 `challenge.token`（必须非空）与 `challenge.key_authorization().as_str()`；将全部 `(token, key_authorization)` 写入 `Http01ChallengeStore`。无需等待 DNS 传播。
  3. 第二遍通知 challenge ready：`verify_finalize` 按验证方式选择 `ChallengeType::Http01` 并 `set_ready()`，随后轮询订单 ready、finalize、下载证书，与现有相同；整体受 `order_timeout` 与取消令牌约束。
  4. 无论成功、失败、超时或取消，都从共享表移除本次写入的全部 token（独立于取消立即执行）；清理逻辑不依赖 DNS provider。
- HTTP-01 不调用任何 `DnsProvider` 方法，不需要 `zone` / `ttl`。
- 指令行/错误信息不包含 key authorization；错误摘要保持现有脱敏风格。

## 7. 部署前提与文档

- HTTP-01 要求公网 80 端口的 `http://<domain>/.well-known/acme-challenge/<token>` 能到达 tessera 宿主（例如 ALB 的 HTTP 80 监听将请求转发到 tessera，或本地 Nginx 把该路径反代到 tessera）。宿主自己的 HTTPS 重定向不会拦截该路径。
- 通配符域名（`*.example.com`）必须使用 `dns-01`；`http-01` 配置中出现通配符会在 `tessera check` / 启动加载阶段报错。
- README 更新：顶部功能列表、证书配置示例与字段说明、自动 SSL 章节、部署/限制说明（80 端口、`http-01` 不配 `dns`/`zone`、通配符限制）。

## 8. 测试要点

- **配置**：默认 `dns-01` 与显式 `dns-01` 等价；`http-01` 无 `zone`/`dns` 可解析且 SAN 为绑定域名 + 精确 `extra_domains`；`http-01` 带 `zone`、带 `dns`、绑定通配符、`extra_domains` 通配符、非法 `challenge` 值均报错并带正确字段路径；跨证书域名重复等既有规则仍生效。
- **目标聚合**：`collect_targets` 正确携带 HTTP-01 目标，无 DNS 凭据也能聚合；ALB 默认唯一规则不变。
- **宿主**：GET/HEAD 命中 token 返回正确 key authorization 与响应头；`X-Forwarded-Proto: http` 下不被 HTTPS 重定向；未知 Host/站点运行时不可用/无站点时仍可响应有效 token；未知 token 与非法 token 返回 404 且不重定向；非 GET/HEAD 返回 405；`acme_challenges: None` 时旧行为不变。
- **ACME**：mock ACME 服务提供 `http-01` 授权，签发期间 token 已在共享表中可查到且在 challenge ready 时存在，成功后全部清理；challenge 失败、订单超时、取消时也全部清理；仅提供 `dns-01` 的授权在 HTTP-01 模式下报错；DNS-01 既有测试保持通过。
- **管理器**：HTTP-01 目标不调用 DNS provider factory，向 issuer 传入 `Http01`；DNS-01 目标行为不变；HTTP-01 下已有有效证书状态不触发重签；成功/失败路径可完成部署与状态保存。
- **CLI**：`tessera check --site` 接受合法 HTTP-01 站点配置，拒绝通配符 HTTP-01 配置。
