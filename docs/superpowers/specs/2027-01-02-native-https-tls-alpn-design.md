# 本地 HTTPS 托管与 TLS-ALPN-01 验证设计

**状态：** 已批准
**日期：** 2027-01-02
**前置设计：** `2027-01-02-http01-certificate-challenge-design.md`

## 1. 背景与目标

当前 `deploy.driver = "local"` 只把 ACME 证书原子写入 `<data_dir>/certs/<site>/<cert>/{fullchain.pem,privkey.pem}`，宿主进程本身不终止 TLS。用户要求本地证书模式即由 tessera 自己对外提供 HTTPS，因此本设计同时补齐：

- 宿主原生 HTTPS 监听：按 SNI 加载本地部署证书直接对外提供 HTTPS。
- TLS-ALPN-01 验证：复用同一个 HTTPS TLS 监听响应 ACME `acme-tls/1` 挑战。
- 验证方式与 HTTPS 托管解耦：`dns-01`、`http-01`、`tls-alpn-01` 三种验证方式都可以配合 `local` 部署 + 原生 HTTPS 监听使用；通配符证书仍只能使用 `dns-01`。

## 2. 范围与非目标

### 2.1 范围

- `tessera-config`：`[server] https_listen` 配置；`challenge = "tls-alpn-01"` 解析与校验；`collect_targets` 校验 `tls-alpn-01` 必须配置 `https_listen`。
- `tessera-ssl`：`TlsAlpn01ChallengeStore`、ACME `tls-alpn-01` 签发流程、管理器分支。
- `tessera-host`：本地证书 SNI 解析与文件缓存、HTTPS TLS 监听（HTTP/1.1 + HTTP/2）、`acme-tls/1` 临时证书握手响应、优雅关闭。
- `tessera`：`--https-listen` CLI 覆盖、主程序接线。
- 测试与 README。

### 2.2 非目标

- 不改变 HTTP 监听的既有语义与默认值（仍为 `0.0.0.0:8080`）；不新增直连 HTTP→HTTPS 自动重定向（现有 `X-Forwarded-Proto: http` 规则不变）。
- 不支持 TLS-ALPN-01 验证通配符证书。
- 不实现 QUIC/HTTP3、客户端证书认证、OCSP stapling、热重载触发证书重新签发。
- 不为外部 Nginx/Caddy 生成或管理 challenge 文件。
- 不改变 `local` 部署文件布局与 `ssl-state.json` 格式；不修改 ALB 部署行为。
- 不修改站点管理台可视化表单与 `tessera check --site` 单站点模式（跨配置的 `https_listen` 规则按现有全局规则模式在扫描/`serve` 时校验）。

## 3. 配置模型

### 3.1 `config.toml`：`[server] https_listen`

```toml
[server]
listen = "0.0.0.0:8080"          # HTTP 监听（HTTP-01 / 重定向 / 站点 HTTP）
https_listen = "0.0.0.0:443"     # 可选；设置后宿主直接用本地部署证书提供 HTTPS
```

- `ServerConfig.https_listen: Option<SocketAddr>`；`RawServerConfig` 新增 `https_listen: Option<String>`。
- 解析：缺省或空字符串/纯空白 → `None`；非空需为合法 `SocketAddr`，否则报 `server.https_listen: 不是合法监听地址: ...`。
- 与 `server.listen` 相同地址时报 `server.https_listen: 不能与 server.listen 相同`。
- `serve` 新增 `--https-listen <addr>` 覆盖（与 `--listen` 同样通过临时 TOML 解析校验并覆盖）；`check` 不支持该 CLI 参数。

### 3.2 站点 `challenge`

`[certificates.<name>].challenge` 支持 `"dns-01"`（默认）、`"http-01"`、`"tls-alpn-01"`。新增枚举变体：

```rust
pub enum CertificateChallenge {
    Dns01 { zone: String, dns: DnsConfig },
    Http01,
    TlsAlpn01,
}
```

`method()` 分别返回 `"dns-01"` / `"http-01"` / `"tls-alpn-01"`。

- `tls-alpn-01` 校验规则与 `http-01` 相同：禁止 `zone`、禁止 `[certificates.<name>.dns]`、禁止绑定域名与 `extra_domains` 出现通配符；错误消息按方式使用大写前缀（`TLS-ALPN-01 不需要 zone`、`TLS-ALPN-01 不需要 dns 配置`、`TLS-ALPN-01 不支持通配符域名 <host>`）。非法 `challenge` 错误提示支持三种取值。
- `collect_targets`：若任一目标的 `challenge` 为 `TlsAlpn01` 且 `app.server.https_listen.is_none()`，返回 `SslTargetsError::TlsAlpnListenerMissing { certificate: <target id> }`（消息包含 `server.https_listen` 与证书 ID）。`tessera check`（多站点扫描）与 `serve` 自动 SSL 启动路径均生效。

### 3.3 验证方式与本地 HTTPS 解耦

- `deploy = { driver = "local" }` 时证书文件照旧写入 `<data_dir>/certs/<site>/<cert>/`；只要 `server.https_listen` 配置，HTTPS 监听就会按 SNI 读取这些文件，与 `challenge` 取值无关。
- `dns-01`（含通配符）、`http-01`、`tls-alpn-01` 三种方式签发的本地部署证书都由原生 HTTPS 服务；`aliyun-alb` 模式仍由 ALB 提供 HTTPS，原生 HTTPS 监听只读取 `local` 部署的证书。
- `http-01` 仍需 HTTP 80 端口可达（自托管模式可将 `server.listen` 设为 `0.0.0.0:80` 或由防火墙/端口映射转发）；`tls-alpn-01` 要求公网 TCP 443 直达 `https_listen`。

## 4. 本地证书 SNI 解析（tessera-host）

### 4.1 域名到证书目录

在 `SiteRegistry` 新增内部方法：

```rust
pub(crate) fn local_certificate_dir_for(&self, host: &str) -> Option<PathBuf>;
```

- 用 `normalize_host(host)` 规范化 SNI。
- 遍历当前已加载站点（`state.slots` 按站点 ID 排序，确定性）中所有 `DeployConfig::Local` 的证书分组：
  - 匹配候选集合 = 绑定到该证书的 `domains`（`certificate == Some(name)`）+ `extra_domains`；
  - 精确域名优先于单层通配符（`*.base` 只匹配一层 label，规则与站点路由/证书校验一致）；同类多候选取排序最先者；
  - 命中返回 `<data_dir>/certs/<site_id>/<cert_name>`。
- 站点热重载后新配置立即生效；无匹配返回 `None`。

### 4.2 证书文件加载与缓存

在 `crates/tessera-host/src/tls.rs` 实现 `LocalCertCache`：

- 读取目录下 `fullchain.pem` 与 `privkey.pem`，用 `rustls_pemfile` 解析证书链和私钥，再用 `rustls::crypto::ring::sign::any_supported_type` 构造 `rustls::sign::CertifiedKey`。
- 按目录缓存 `Arc<CertifiedKey>`，签名包含两个文件的修改时间与长度；任一元数据变化（例如 `local` 部署原子替换续期文件）时重新加载，无需重启进程。
- 读取/解析/密钥不匹配等失败返回 `None`（不 panic、不泄漏 PEM/私钥内容），等待下次握手重试。
- 通配符证书由域名匹配逻辑选中后照常返回该证书。

## 5. 原生 HTTPS 监听与 TLS-ALPN-01（tessera-host）

### 5.1 接口

```rust
pub trait TlsAlpnChallengeLookup: Send + Sync + std::fmt::Debug {
    fn lookup(&self, domain: &str) -> Option<[u8; 32]>;
}
```

`HostConfig` 新增：

```rust
pub https_listen: Option<SocketAddr>,
pub tls_alpn_challenges: Option<Arc<dyn TlsAlpnChallengeLookup>>,
```

所有现有测试 `HostConfig` 字面量补 `https_listen: None, tls_alpn_challenges: None`。

### 5.2 TLS 服务器配置与证书解析

`tls.rs` 构造 rustls `ServerConfig`：

- provider 使用 `rustls::crypto::ring::default_provider()`，启用安全默认协议版本（TLS 1.2/1.3），无客户端认证。
- `alpn_protocols = [b"acme-tls/1", b"h2", b"http/1.1"]`（`acme-tls/1` 优先；正常浏览器不提供该协议，仍协商 h2/http1.1）。
- 自定义 `ResolvesServerCert` 实现：
  1. 取 `client_hello.server_name()` 并规范化；无 SNI 返回 `None`。
  2. 若客户端提供的 ALPN 包含 `acme-tls/1`：
     - 若 `tls_alpn_challenges.lookup(domain)` 返回 32 字节摘要，则用 `rcgen` 生成临时自签证书：`CertificateParams::new(vec![domain])`、SAN 为域名、`custom_extensions` 加入 `CustomExtension::new_acme_identifier(&digest)`（critical OID 1.3.6.1.5.5.7.1.31）、ECDSA P-256 密钥，转为 rustls `CertifiedKey` 返回；
     - 无活跃 challenge 或 lookup 缺失返回 `None`（中止握手）。
  3. 否则按 `SiteRegistry::local_certificate_dir_for(domain)` + `LocalCertCache` 返回本地部署证书；无匹配或加载失败返回 `None`。

### 5.3 连接处理

- 配置 `https_listen` 时，`Host::serve` 在绑定 HTTP 监听之外绑定 HTTPS TCP 监听；任一绑定失败返回 `HostError::Bind`。
- 每个 TLS 连接独立任务：握手超时 10s；失败仅 debug 日志（不含密钥/证书内容）。
- 握手成功后：
  - 协商 ALPN 为 `acme-tls/1`：完成握手后直接关闭连接（TLS-ALPN-01 只需握手证书验证）。
  - 其他：用 `tokio_rustls` 流 + `hyper_util::server::conn::auto::Builder` 提供 HTTP/1.1 与 HTTP/2，复用现有 Axum `router()`；请求注入 `ConnectInfo<SocketAddr>` 并带升级支持（`serve_connection_with_upgrades`）。
- 关闭：HTTP 与 HTTPS 共享关闭信号；停止接受新连接并关闭/等待 HTTPS 连接任务，整体仍受 `SHUTDOWN_DRAIN_TIMEOUT` 约束。

## 6. TLS-ALPN-01 ACME 流程（tessera-ssl）

### 6.1 共享表

`challenge.rs` 新增：

```rust
#[derive(Clone, Debug, Default)]
pub struct TlsAlpn01ChallengeStore { /* Arc<Mutex<HashMap<String, [u8; 32]>>> */ }
impl TlsAlpn01ChallengeStore {
    pub fn new() -> Self;
    pub fn insert(&self, domain: &str, digest: [u8; 32]);
    pub fn remove(&self, domain: &str);
    pub fn lookup(&self, domain: &str) -> Option<[u8; 32]>;
}
```

- 域名键统一规范化（trim、去尾点、小写）；值 = key authorization 的 SHA-256 摘要（32 字节）。
- `SslManagerConfig` 与 `AcmeIssuerConfig` 增加 `pub tls_alpn01_challenges: Arc<TlsAlpn01ChallengeStore>`，`new` 创建空表，并提供 `with_tls_alpn01_challenges(store) -> Self`；`SslManager::new` 传入同一 `Arc`。

### 6.2 ACME 签发

- `IssueChallenge` 新增 `TlsAlpn01`；管理器对 `CertificateChallenge::TlsAlpn01` 不调用 DNS provider，直接 `issuer.issue(IssueChallenge::TlsAlpn01, ...)`；日志 `challenge = "tls-alpn-01"`、`dns_provider = "-"`。
- `AcmeIssuer::issue`：
  - 通配符域名提前拒绝（`tls-alpn-01 does not support wildcard domains`）。
  - 公共账户/联系人/订单逻辑后按方式分支；`TlsAlpn01` 第一遍遍历待验证授权，查找 `ChallengeType::TlsAlpn01`（缺失报 `no tls-alpn-01 challenge offered for identifier <id>`），取 `challenge.key_authorization().digest()` 的 32 字节摘要与域名写入 `tls_alpn01_challenges`。
  - 第二遍 `verify_finalize(&mut order, ChallengeType::TlsAlpn01, cancel)` 标记 challenge ready 并轮询/finalize；错误标签支持 `tls-alpn-01`。
  - 无论成功、失败、超时或取消，返回前移除本次写入的全部域名；不调用任何 DNS 方法。
- `ssl-state.json` 不变，切换验证方式不强制重签。

## 7. 主程序接线

- `main.rs`：创建 `Arc<TlsAlpn01ChallengeStore>`；`SslManagerConfig` 注入；`Hash`/`has_tls_alpn` 判定后将 `https_listen: app.server.https_listen` 与 `tls_alpn_challenges: has_tls_alpn.then(|| Arc::new(TlsAlpnStoreLookup(store)) as Arc<dyn TlsAlpnChallengeLookup>)` 写入 `HostConfig`；新增 `TlsAlpnStoreLookup` 实现 `TlsAlpnChallengeLookup`。
- 若 `collect_targets` 报错（含 `TlsAlpnListenerMissing`），沿用现有行为记录 ERROR 并跳过自动 SSL；HTTP 仍启动。
- CLI `--https-listen` 应用覆盖；`check` 通过 `collect_targets` 校验 `tls-alpn-01` 与 `https_listen` 的组合。

## 8. 部署前提与文档

- `local` + `https_listen` 自托管模式：`tls-alpn-01` 需公网 TCP 443 直达 tessera；`http-01` 需公网 HTTP 80 可达（可设 `listen = "0.0.0.0:80"` 或端口转发）；`dns-01` 仅需 DNS provider 配置。三种模式签发并 `local` 部署后的证书均由 HTTPS 监听直接使用，更新自动生效。
- README 更新：顶部功能、`config.toml` 示例（`https_listen`）、证书配置（三种 `challenge`、`tls-alpn-01` 规则与 `https_listen` 要求）、自动 SSL（TLS-ALPN-01 流程、本地 HTTPS 托管）、安全与限制（不再写“本进程不终止 TLS”，说明原生 HTTPS 与外部 ALB/Nginx 两种模式及端口要求）。

## 9. 测试要点

- **配置**：`https_listen` 默认 `None` / 合法地址 / 空串 / 非法地址 / 与 `listen` 冲突；`challenge = "tls-alpn-01"` 合法解析、trim/大小写；带 `zone`/`dns`/通配符报错且消息含正确方式前缀与字段路径；`dns-01`/`http-01` 既有规则不变。
- **目标聚合**：`collect_targets` 收集 `TlsAlpn01` 目标；缺 `https_listen` 返回 `TlsAlpnListenerMissing`；配置后通过。
- **管理器**：`TlsAlpn01` 目标不调用 DNS factory 并向 issuer 传 `TlsAlpn01`；有效状态不重签。
- **ACME**：mock ACME 提供 `tls-alpn-01` 授权，签发期间按域名注册 32 字节摘要并在 set_ready 时可查；成功后清理；challenge 失败、订单超时、取消也清理；仅提供 dns-01 时报 `no tls-alpn-01 challenge offered`；通配符拒绝；store 单元测试（插入/查询/删除/覆盖/克隆共享/域名规范化）。
- **宿主本地证书**：`local_certificate_dir_for` 精确优先、通配符单层匹配、非 local 部署忽略、多站点确定性；`LocalCertCache` 读取/刷新/坏文件返回 None。
- **宿主 HTTPS 集成**：使用 rcgen 写入 `<data>/certs/<site>/<cert>/` 自签证书；不同 `challenge`（如 `dns-01`、`http-01`）站点通过 TLS 请求 `/api/healthz` 或站点路由成功；通配符证书 SNI 匹配；文件替换后新连接使用新证书；未知 SNI/无证书握手失败。测试客户端使用 rustls + 自定义校验器捕获服务端证书 DER。
- **TLS-ALPN 集成**：活跃 challenge + ALPN `acme-tls/1` 握手成功，协商 ALPN 为 `acme-tls/1`，服务端证书 SAN 为域名、critical `acmeIdentifier` OID `1.3.6.1.5.5.7.1.31` 内容为摘要；无活跃 challenge 时 `acme-tls/1` 握手失败；challenge 移除后同一域名走本地 HTTPS 正常。
- **CLI**：`check` 接受带 `https_listen` 的 `tls-alpn-01` 站点配置，拒绝缺失 `https_listen` 的全局配置；`--https-listen` 覆盖可解析（如 help/check 相关测试可用）。
