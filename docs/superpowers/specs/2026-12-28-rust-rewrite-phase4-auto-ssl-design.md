# Tessera Rust 重写（阶段 4：自动 SSL）设计

**状态：** 已确认
**日期：** 2026-12-28
**前置设计：** `2026-12-28-rust-rewrite-phase1-core-host-design.md`

## 1. 背景与目标

阶段 1 的 Rust 宿主已经完成并切换生产，但 `[certificates.*]` 与 `[acme]` 目前只解析校验，不执行 ACME 签发/续期与 ALB 部署，生产因此失去了旧 Go 版的证书自动续期能力。本阶段在 Rust 单二进制内恢复并替代该能力：

- 自动通过 ACME DNS-01 申请/续期证书（默认 Let's Encrypt 生产目录）。
- 支持每个证书独立配置 DNS provider（Aliyun / DNSPod）与部署驱动（Aliyun ALB / local）。
- 复用生产已有 `data/acme-account.key` 与 `data/ssl-state.json`（v2），避免重新注册账户、重复签发或干扰现有 ALB 证书。
- 后台定时巡检、单目标失败隔离，不影响 HTTP 站点与现有请求处理。

## 2. 范围与非目标

### 2.1 范围

- 新增独立 crate `tessera-ssl`：配置目标聚合、状态文件、证书生命周期、ACME DNS-01、Aliyun/DNSPod DNS、Aliyun ALB/local 部署。
- `tessera serve` 后台启动 SSL 任务；`tessera check` 增加离线全局证书聚合校验。
- 与旧 Go 实现的行为对齐：30 天续期阈值、12 小时巡检、TXT 记录清理、ALB 默认/扩展证书同步与失败重试、local 原子文件部署、状态文件 v2。
- 更新文档与生产部署验证。

### 2.2 非目标

- 不自动创建或修改域名 A/CNAME 记录、ALB、服务器组、安全组、RAM 用户或策略。
- 不实现本地部署后的 Nginx/Caddy reload hook。
- 不实现自定义/第三方 DNS provider 或部署驱动插件，仅内置 `aliyun`、`dnspod`、`aliyun-alb`、`local`。
- 不在运行时热重配 SSL 目标；站点配置变更后重启生效（与旧行为一致）。
- 不新增环境变量或 CLI 密钥参数；凭据只来自站点 `site.toml`。
- 不删除 CAS 历史证书；不实现付费证书或控制台下单。

## 3. 现有配置与兼容前提

使用阶段 1 已实现并校验通过的配置类型（`tessera-config`）：

- 应用配置 `AppConfig`：
  - `server.data_dir`（已相对 `config.toml` 所在目录解析为绝对路径）
  - `acme.email: Option<String>`、`acme.directory: Option<String>`
  - `sites.root`（已解析为绝对路径）
- 站点配置 `SiteConfig`：
  - `domains: Vec<DomainConfig>`（`host` + 可选 `certificate`）
  - `certificates: BTreeMap<String, CertificateConfig>`：
    - `zone`、`extra_domains`
    - `dns: DnsConfig { provider, access_key_id, access_key_secret, secret_id, secret_key, endpoint, ttl }`
    - `deploy: DeployConfig::AliyunAlb { listener_id, region, default, access_key_id, access_key_secret } | DeployConfig::Local`

生产现有状态文件与账户密钥必须兼容：

- `data/acme-account.key`：PKCS#8 PEM（`BEGIN PRIVATE KEY`），ECDSA P-256，权限 0600。
- `data/ssl-state.json`：版本 2，key 为 `<site_id>/<cert_name>`，示例：
  ```json
  {
    "version": 2,
    "certificates": {
      "guizhouxinfu/website": {
        "domains": ["guizhouxinfu.com", "www.guizhouxinfu.com", "*.guizhouxinfu.com"],
        "cert_identifier": "29367949-cn-hangzhou",
        "not_after": "2027-03-27T13:19:11Z",
        "issued_at": "2026-12-27T14:17:45.698434925Z"
      }
    }
  }
  ```
  旧状态缺少 `deploy_driver` / `deploy_region` 时视为兼容；`previous_cert_identifier` 缺省为空。

## 4. 架构与模块边界

新增 crate `tessera-ssl`（workspace member，依赖 `tessera-config`），内部模块：

```text
crates/tessera-ssl/src/
├── lib.rs          # 公共入口：SslManagerConfig、SslTarget、collect_targets、SslManager
├── targets.rs      # 扫描站点配置、聚合目标、全局 ALB default 校验
├── state.rs        # ssl-state.json v2 读写、原子保存、时间/域名校验
├── manager.rs      # 巡检循环、目标状态机、provider/deployer/issuer 解析与错误隔离
├── acme.rs         # instant-acme 账户/订单/DNS-01、账户密钥加载/生成、PEM/证书解析
├── dns/
│   ├── mod.rs      # DnsProvider trait、Aliyun/DNSPod provider 构造
│   ├── aliyun.rs   # Aliyun RPC v1 签名、Alidns 接口、CAS/ALB 共用客户端
│   ├── dnspod.rs   # 腾讯云 TC3-HMAC-SHA256、DNSPod 接口
│   └── txt.rs      # 权威 NS TXT 查询（hickory-proto + UDP，逐个 NS 取交集）
└── deploy/
    ├── mod.rs      # CertificateDeployer trait、IssuedCertificate、驱动解析
    ├── aliyun_alb.rs # CAS 上传 + ALB 默认/SNI 证书同步与轮询
    └── local.rs    # <data_dir>/certs/<site>/<cert>/ 原子文件部署与指纹校验
```

主要对外类型（实现时可按 Rust 习惯微调，但语义不变）：

```rust
pub struct SslTarget {
    pub id: String,              // "<site_id>/<cert_name>"
    pub site_id: String,
    pub name: String,
    pub domains: Vec<String>,    // 绑定域名（声明顺序）+ extra_domains 去重
    pub zone: String,
    pub dns: DnsConfig,
    pub deploy: DeployConfig,
}

pub struct SslManagerConfig {
    pub data_dir: PathBuf,
    pub acme_email: Option<String>,
    pub acme_directory: Option<String>, // None/空 = Let's Encrypt 生产
    pub renew_before: Duration,         // 默认 30 天
    pub check_interval: Duration,       // 默认 12 小时
}

pub struct SslManager { /* ... */ }

pub fn collect_targets(app: &AppConfig) -> Result<Vec<SslTarget>, SslTargetsError>;

impl SslManager {
    pub fn new(config: SslManagerConfig, targets: Vec<SslTarget>) -> Self;
    pub async fn ensure(&self, cancel: &CancellationToken) -> Vec<TargetError>;
    pub async fn run(self, cancel: CancellationToken);
}
```

- 演进点通过内部 trait 注入：`CertificateIssuer`、`DnsProviderFactory`/`DnsProvider`、`DeployerFactory`/`CertificateDeployer`、`TxtQuery`、时钟（`now`）与轮询/超时参数，测试使用 mock/fake。
- 依赖选择：
  - `instant-acme`（`default-features = false`，启用 `hyper-rustls` + `ring` + `rcgen`；避免 aws-lc C/CMake 交叉编译问题）
  - `x509-parser` 解析签发证书 `not_after`
  - `reqwest`（rustls，`ring` 后端）调用 Aliyun/DNSPod API；或复用 `hyper-rustls` 等价实现，保持 TLS 校验
  - `hickory-proto` 编码/解析 DNS TXT 查询
  - `tokio`、`tokio-util`（`sync` 特性提供 `CancellationToken`；或在 CLI 接线层用 `tokio::sync::watch` 实现等价取消）、`serde`/`serde_json`、`time`、`tracing`、`sha1`/`sha2`/`hmac`/`base64`/`hex`、`url`、`percent-encoding`、`rand`（或由 rcgen/instant-acme 提供随机/密钥生成）

## 5. 目标聚合与校验

`collect_targets`：

1. `app.sites.root` 不存在或不可读：返回错误（与 host 启动失败一致）。
2. 按目录名排序扫描 `<sites.root>/*` 目录：
   - 调用 `load_site_config(dir)`；失败时记录 WARN/ERROR（使用 `ConfigError::sanitized()`，不泄露密钥/TOML 片段）并跳过该目录。（HTTP 宿主本身也会跳过无效站点。）
   - 对每个站点配置，将 `certificates` 按名称构造目标：
     - `id = "<site_id>/<cert_name>"`；`site_id` 使用 `site.config.id`；
     - `domains`：先按 `domains` 声明顺序收集 `certificate == Some(cert_name)` 的 host，再追加该证书 `extra_domains`，保持顺序并去重（与配置校验规则一致）；
     - `zone = cert.zone`；
     - `dns = cert.dns.clone()`；`deploy = cert.deploy.clone()`。
3. 全局聚合校验：对所有 `DeployConfig::AliyunAlb` 目标，按 `listener_id` 分组，每个存在 `aliyun-alb` 目标的 listener 必须**恰好一个** `default = true`；否则返回配置错误（错误信息包含 listener ID 与数量）。`local` 目标不参与。
4. 目标顺序：先输出 `aliyun-alb` 且 `default = true` 的目标，再输出其余目标；同类内保持站点目录名与证书名排序的确定性顺序。

`tessera check`：扫描全部站点时调用 `collect_targets` 做上述全局校验；失败返回非零（不访问网络、不执行签发）。`tessera check --site <dir>` 仅校验单站点自身配置（跨站点 listener 规则不在单站点模式下判断）。

`tessera serve` 启动时：
- 若 `collect_targets` 返回全局规则错误：`tracing::error!` 记录安全摘要（不打印凭据），跳过自动 SSL，HTTP 站点继续启动与提供服务。
- 若目标为空：不启动 SSL 任务。
- 否则启动后台任务；立即执行一次 `ensure`，之后每 `check_interval`（默认 12 小时）执行一次。

## 6. 状态与账户密钥

### 6.1 `ssl-state.json`

- 路径 `<data_dir>/ssl-state.json`，JSON 结构与旧版 v2 完全一致：
  ```json
  {
    "version": 2,
    "certificates": {
      "<site>/<cert>": {
        "domains": ["..."],
        "cert_identifier": "...",
        "previous_cert_identifier": "...", // 可选，空省略
        "not_after": "RFC3339",
        "issued_at": "RFC3339",
        "deploy_driver": "...",           // 可选，空省略
        "deploy_region": "..."            // 可选，空省略
      }
    }
  }
  ```
- 字段名与旧文件一致；未知字段可忽略；`version != 2` 或缺少 `certificates` 时视为空状态（WARN），损坏 JSON 也视为空状态（WARN）。
- 保存使用原子写：在 `data_dir` 内创建临时文件（0600）→ 写 pretty JSON（2 空格缩进 + 换行）→ `sync_all` → rename 覆盖；目录不存在时以 0700 创建；Unix 上显式设置 0600 权限。
- 使用 `BTreeMap` 保证证书 key 排序稳定；时间用 UTC RFC3339 序列化/解析。

### 6.2 `acme-account.key`

- 路径 `<data_dir>/acme-account.key`，优先读取现有文件：
  - 必须为 PEM `PRIVATE KEY`（PKCS#8）且是 P-256 ECDSA 密钥；解析失败直接报错，**不覆盖**已有密钥（避免丢失已有 ACME 账户）。
- 文件不存在时生成新的 P-256 PKCS#8 密钥并写为 PEM（`BEGIN PRIVATE KEY`），权限 0600；创建使用排他/原子方式（若并发出现文件已存在则重新读取）。
- 与旧 Go 密钥格式双向兼容，`instant-acme` 使用 PKCS#8 DER 加载。

## 7. 证书生命周期与状态机

`SslManager::ensure(cancel)`：

1. 加载状态文件；读取/解析失败时记录 WARN 并按空状态继续。
2. 按目标顺序逐个处理；每个目标独立 `try`，失败记录 ERROR（字段：`certificate`、`dns_provider`、`deploy_driver`、脱敏错误摘要），继续下一个目标；最后返回各目标错误摘要（用于上层汇总日志，不中断任务）。
3. 单个目标 `ensure_target`：
   1. 解析部署驱动；失败则返回错误（该目标）。
   2. 读取该目标 `prev` 状态并判断 `state_valid`：
      - `cert_identifier` 非空；`domains` 长度与逐项顺序完全等于 `target.domains`；
      - 若 `prev.deploy_driver` 非空且不等于 `target.deploy.driver` → 无效；
      - 若目标为 `aliyun-alb`：`prev.cert_identifier` 以 `local:` 开头 → 无效；若 `prev.deploy_region` 非空且不等于目标 region → 无效；
      - `not_after > now + renew_before`（默认 30 天）。
   3. 若状态有效：调用 `deployer.Validate(ctx, target, prev.cert_identifier)`；失败则按失效处理。
   4. **有效路径**：调用 `deployer.Sync(ctx, target, prev.cert_identifier, prev.previous_cert_identifier, other_target_uses)`；忽略空 previous。若 Sync 成功且 previous 非空：清空 previous、保存状态。Sync 失败：保留状态并返回错误（下周期重试）。
   5. **重签路径**：
      - 解析该目标的 DNS provider（仅在此时需要 DNS 凭据；已有效证书不因缺少 DNS 凭据失败）。
      - 调用 `issuer.Issue(ctx, dns, target.zone, target.domains)` 获得 `IssuedCertificate { cert_pem, key_pem, not_after, issued_at }`。
      - 调用 `deployer.Provision(ctx, target, issued)` 得到 `cert_identifier`；Provision 失败则不保存新状态并返回错误（旧证书/状态不变）。
      - 生成新状态：`domains`、`cert_identifier`、`not_after`、`issued_at`、`deploy_driver`、`deploy_region`（仅 `aliyun-alb` 时记录 region）；若驱动为 `aliyun-alb` 且 `default == false`、previous 非空且 previous != 新 cert_identifier，则记录 `previous_cert_identifier = previous`。
      - **先保存新状态**，再调用 `deployer.Sync(...)`；Sync 失败保留已保存的新状态并返回错误（下周期只重试 Sync，不重复签发；默认目标不记录 previous）。
      - 记录 INFO 日志（`certificate`、`dns_provider`、`deploy_driver`、`domains`、`cert_identifier`、`not_after`）。
      - Sync 成功且新状态有 previous：清空 previous 并再次保存。
4. `other_target_uses(cert_id)`：除当前目标外，是否有其他目标的 `cert_identifier` 等于该 ID；用于防止解绑其他目标正在使用的旧证书。
5. 时间与续期：`renew_before = 30 * 24h`，`check_interval = 12h`；`run` 先立即 `ensure`，随后按间隔循环，并响应取消令牌立即退出。单次 `ensure` 内目标串行处理（避免同进程并发写状态文件/ALB 监听竞争）；同一时间只运行一个 `ensure`。

## 8. ACME DNS-01

- 目录：`acme.directory` 为空/None 时使用 `https://acme-v02.api.letsencrypt.org/directory`；可配置测试/Staging 目录。
- 账户：加载/生成账户密钥后，使用 `instant-acme` 以该密钥创建或复用同一 ACME 账户（不存在时创建、存在时复用）并接受 TOS。配置了 `acme.email` 时，在账户创建/复用后尝试同步 `mailto:<email>` 联系人（`update_contacts`）；联系人同步失败仅记录 WARN，不阻断证书签发（保持旧版对账户联系人错误的容错语义）。
- 订单：
  1. 以 `target.domains` 全部域名创建 ACME 订单（包含通配符如 `*.guizhouxinfu.com`）。
  2. 两遍处理授权（避免持有多个借用句柄）：
     - 第一遍：遍历 order 授权；已 `valid` 的跳过；否则查找 `dns-01` challenge（不存在报错）；用 `key_authorization().dns_value()` 计算 TXT 值；用 `challenge_record(zone, identifier)` 计算 RR 与完整 FQDN；收集待添加 TXT 列表。
     - 添加所有 TXT 记录（Aliyun/DNSPod provider，TTL 取证书 DNS 配置，默认 600）。
     - 第二遍：通知对应 `dns-01` challenge ready。
- `challenge_record(zone, identifier)`（与旧实现一致）：
  - zone/identifier 去空白、转小写、去末尾点；
  - identifier 去掉可能的 `*.` 前缀；
  - 必须等于 zone 或为 `.<zone>` 子域，否则报错；
  - `fqdn = "_acme-challenge." + id`；若 `id == zone` 则 RR 为 `_acme-challenge`，否则 RR 为 fqdn 去掉 `.zone` 后缀（如 `_acme-challenge.www`）；
  - 同一 FQDN 可对应多条 TXT（根域名与通配符授权同时存在时）。
- TXT 生效等待：向 DNS provider 查询 zone 权威 NS；对每个待验证 FQDN，逐个 NS 查询 TXT（UDP 53，单次超时 5s），取所有 NS 答案的交集，直到每个期望值都出现在交集中；每 2s 轮询，总超时 2 分钟。
- 验证与下发：通知 challenge ready 后轮询订单/授权直到 ready，再 finalize 订单并轮询证书（`instant-acme` `RetryPolicy`，总超时 3 分钟）；证书链 PEM 返回后解析叶子证书得到 `not_after`，`issued_at = now UTC`。
- 清理：无论成功、失败或取消，都删除本次添加的所有 TXT 记录；清理使用独立 15s 超时（不随取消立即中断）；单个删除失败记录 WARN 并继续删除其余；添加途中失败也清理已添加记录。
- 整体 HTTP 请求超时 30s；ACME 订单/等待阶段受总超时与取消令牌约束。

## 9. DNS Provider 与权威 TXT 查询

通用 trait（async）：

```rust
trait DnsProvider {
    async fn add_txt(&self, zone: &str, rr: &str, value: &str, ttl: u32) -> Result<String, SslError>;
    async fn delete_record(&self, zone: &str, record_id: &str) -> Result<(), SslError>;
    async fn authoritative_servers(&self, zone: &str) -> Result<Vec<String>, SslError>;
}
```

### 9.1 Aliyun DNS

- 由目标 `dns` 配置构造；`access_key_id`/`access_key_secret` 为空时构造失败，仅在需要签发该目标时报错。
- endpoint：配置 `dns.endpoint` 非空则使用，否则 `https://alidns.aliyuncs.com`；TTL 使用配置（默认 600）。
- RPC 签名 v1：参数集合加 `Action`、`Version=2015-01-09`、`Format=JSON`、`AccessKeyId`、`SignatureMethod=HMAC-SHA1`、`SignatureVersion=1.0`、`SignatureNonce`（随机 16 字节 hex）、`Timestamp`（UTC `YYYY-MM-DDTHH:MM:SSZ`）；按参数名排序后 RFC3986 百分号编码（`+`→`%20`、`*`→`%2A`、`%7E`→`~`）；`StringToSign = POST&%2F&<percentEncode(canonicalQuery)>`；HMAC-SHA1 密钥为 `secret + "&"`，Base64 结果作为 `Signature`。以 `application/x-www-form-urlencoded` POST 到 endpoint 末尾加 `/`。
- 接口：
  - `AddDomainRecord`：`DomainName=zone`、`RR=rr`、`Type=TXT`、`Value=value`、`TTL=ttl`；返回 `RecordId`。
  - `DeleteDomainRecord`：`RecordId=record_id`。
  - `DescribeDomainInfo`：`DomainName=zone`；解析 `DnsServers.DnsServer` 为权威 NS 列表，缺失报错。
- 响应限制 1 MiB；HTTP ≥400 或 JSON 含非空 `Code` 时返回错误摘要（含 Action/HTTP 状态/Code/RequestId/Message，不含 AK/SK、签名、请求体）；空响应/格式错误报错。HTTP 超时 30s。

### 9.2 DNSPod

- 由目标 `dns` 配置构造；`secret_id`/`secret_key` 为空时构造失败，仅在需要签发该目标时报错。
- endpoint 默认 `https://dnspod.tencentcloudapi.com`，可由 `dns.endpoint` 覆盖；TTL 使用配置（默认 600）。
- TC3-HMAC-SHA256：
  - 请求头：`Content-Type: application/json; charset=utf-8`、`X-TC-Action`、`X-TC-Version: 2021-03-23`、`X-TC-Timestamp`（Unix 秒）、`Authorization`；`Host` 使用 endpoint 的 host（含非默认端口时 `host:port`），请求路径为 endpoint path 去尾斜杠加 `/`（空路径为 `/`）。
  - 规范化请求/签名范围 `date/dnspod/tc3_request`；`SignedHeaders=content-type;host;x-tc-action`；按旧实现生成 `TC3-HMAC-SHA256 Credential=...`。
- 接口（JSON body）：
  - `CreateRecord`：`Domain=zone`、`SubDomain=rr`、`RecordType=TXT`、`RecordLine="默认"`、`Value=value`、`TTL=ttl`；返回 `RecordId`（转字符串）。
  - `DeleteRecord`：`Domain=zone`、`RecordId`（正整数；无效 ID 报错）。
  - `DescribeDomainList`：`Type="ALL"`、`Keyword=zone`、`Limit=100`、`Offset=0`；在 `DomainList` 中按 `Name` 精确匹配 zone，返回 `EffectiveDNS`（去空白/末尾点、非空），缺失报错。
- 响应解析：读取 `Response`；若存在 `Response.Error` 则报错（Code/RequestId/Message）；HTTP ≥400/空响应/缺 Response 报错；响应限制 1 MiB；HTTP 超时 30s。

### 9.3 权威 TXT 查询

- 使用 `hickory-proto` 构造 `TXT <fqdn>` 查询并通过 `tokio::net::UdpSocket` 发送到 `<server>:53`；单次查询超时 5s；解析 TXT 记录拼接字符串值，返回 `Vec<String>`。
- 逐 NS 查询后取交集返回；任一 NS 查询失败则返回错误；无权威 NS 报错。实现需便于测试注入假查询函数，并覆盖多 NS 不一致/一致/错误场景。

## 10. 部署驱动

通用 trait（async）：

```rust
trait CertificateDeployer {
    async fn provision(&self, target: &SslTarget, issued: &IssuedCertificate) -> Result<String, SslError>;
    async fn validate(&self, target: &SslTarget, cert_id: &str) -> Result<(), SslError>;
    async fn sync(
        &self,
        target: &SslTarget,
        cert_id: &str,
        previous_id: Option<&str>,
        other_target_uses: &dyn Fn(&str) -> bool,
    ) -> Result<(), SslError>;
}
```

### 10.1 Aliyun ALB 驱动

- 由目标 deploy 配置构造；`access_key_id`/`access_key_secret` 为空时构造失败（该目标错误）。region 取配置（默认 `cn-hangzhou`）。
- 复用 Aliyun RPC 客户端（同一签名实现）：
  - CAS endpoint `https://cas.aliyuncs.com`，Version `2020-04-07`，`UploadUserCertificate`（`Name`、`Cert`、`Key`）返回 `CertId`，返回标识为 `<CertId>-cn-hangzhou`（保持旧实现的证书标识格式，匹配现有生产状态 `29367949-cn-hangzhou`）。
  - ALB endpoint `https://alb.<region>.aliyuncs.com`，Version `2020-06-16`：
    - `ListListenerCertificates`（`ListenerId`、`MaxResults=100`、`NextToken` 分页，最多 100 页；解析 `Certificates` 数组的 `CertificateId`、`IsDefault`、`Status`，缺少字段/格式错误报错）。
    - `UpdateListenerAttribute`（`ListenerId`、`Certificates.1.CertificateId=cert_id`）。
    - `AssociateAdditionalCertificatesWithListener` / `DissociateAdditionalCertificatesFromListener`（`ListenerId`、`Certificates.N.CertificateId`）。
- 行为：
  - `provision`：上传 CAS，名称 `<site_id>-<cert_name>-<UTC yyyymmddThhmmssZ>`；返回 `<CertId>-cn-hangzhou`。
  - `validate`：目标驱动必须为 `aliyun-alb`，且 `cert_id` 不能以 `local:` 开头；否则报错，否则 Ok（不访问网络）。
  - `sync`：
    1. 查询 listener 证书列表，建立 ID 映射与当前默认证书 ID。
    2. `target.default == true`：若当前默认 == `cert_id` 则无操作；否则调用 `UpdateListenerAttribute` 设置默认证书并记录 INFO，返回 Ok。
    3. `target.default == false`：若 `cert_id` 已存在且状态活跃（状态为空或大小写不敏感等于 `Associated`）则继续；存在但非活跃则轮询等待活跃；不存在则调用 `AssociateAdditionalCertificatesWithListener`（单个证书），记录 INFO，然后轮询等待其出现在列表中且活跃。
    4. 处理 `previous_id`：仅当非空、不等于 `cert_id`、不是当前默认 ID、且 `other_target_uses(previous_id) == false` 时处理；若 previous 不存在于列表则无操作；若存在于列表且状态活跃（状态为空或大小写不敏感等于 `Associated`），调用 `DissociateAdditionalCertificatesFromListener` 并记录 INFO；随后无论此前状态如何，都轮询等待其从列表移除（超时返回错误）；若此前非活跃且始终未移除，同样按超时错误处理。
  - 轮询间隔 2s、单次等待超时 60s；超时返回包含 cert ID/当前状态的错误。CAS 历史证书永不删除。
- 测试可注入 CAS/ALB endpoint 与 HTTP 客户端（不暴露到配置文件；仅 crate 内部测试构造器）。

### 10.2 Local 驱动

- 输出目录 `<data_dir>/certs/<site_id>/<cert_name>/`；目录 0700，`fullchain.pem` 0644，`privkey.pem` 0600（Unix 权限；Windows 尽力而为）。
- `provision`：
  1. 创建/校正目录权限。
  2. 分别写临时 `fullchain`（0644）与 `privkey`（0600），写入后 `sync_all` 并关闭。
  3. 如旧文件存在先重命名为备份；将临时文件 rename 为正式文件；任一 rename/备份失败则恢复旧文件并清理临时文件。
  4. 全部成功后删除备份文件；返回 `local:<sha256(fullchain_pem 字节)>`（小写 hex）。
  5. 失败时旧文件对与新状态不被破坏（manager 不会在 Provision 失败时保存新状态）。
- `validate`：读取 `fullchain.pem` 计算指纹与 `cert_id` 比较；`privkey.pem` 必须存在、为非空普通文件；任一失败报错（manager 视为状态失效并重签）。
- `sync`：等价于 `validate`（不操作 ALB/CAS）。

## 11. CLI 接线、关闭与日志安全

- `tessera serve`：
  - 在解析 `AppConfig` 后构造 `SslManager`（通过 `collect_targets`）；启动后台 tokio 任务运行 `run(cancel_token)`，不阻塞 HTTP 监听。
  - 与现有 `Host::serve` 的有界优雅关闭共用关闭信号：收到 Ctrl-C/SIGTERM 时触发取消令牌；`Host::serve` 仍按既有逻辑完成有界 drain。HTTP 关闭结束后，CLI 最多等待 SSL 任务 15s 以完成已添加 TXT 的清理，然后退出；无 SSL 任务或在途操作时不额外延迟。
  - 全局 SSL 配置聚合错误：记录 ERROR，跳过自动 SSL，不影响 HTTP 服务；这与旧版容错语义一致。
- `tessera check`：
  - 多站点扫描模式额外执行全局证书聚合校验（每个 ALB listener 恰好一个 default）；失败退出非零，不发起任何网络/签发操作。
  - `--site` 单站点模式保持现有离线校验，不判断跨站点 listener 默认规则。
- 日志安全：
  - 所有凭据从 `site.toml` 内联配置读取，不读取环境变量、不打印。
  - `SslTarget` 及其包含的 `DnsConfig`/`DeployConfig` 不实现可能泄露凭据的 `Debug`/日志输出（或显式脱敏）；日志字段仅允许：站点/证书 ID、DNS provider 类型、部署驱动、域名列表、证书标识、到期/签发时间、错误摘要；错误摘要截断并脱敏（不包含 AK/SK、密钥、DSN、私钥、证书内容、HTTP 请求体/签名、完整响应体）。
  - 云 API 错误仅记录 Action、HTTP 状态、Code、RequestId、Message（截断），不记录请求参数中可能含凭据/证书记录的字段。
- 文档：更新根 README 与 `tessera-config` 相关说明，移除“证书仅解析/不执行签发”的过时描述，补充阶段 4 配置/续期/ALB/local/状态与部署说明。

## 12. 错误处理与超时汇总

| 项目 | 默认值 |
| --- | --- |
| 续期阈值 `renew_before` | 30 天 |
| 巡检间隔 `check_interval` | 12 小时 |
| ACME DNS TXT 生效等待 | 总超时 2 分钟，轮询 2 秒，单次权威查询 5 秒 |
| ACME 订单/授权/证书等待 | 总超时 3 分钟 |
| ACME/云 API HTTP 超时 | 30 秒；响应体读取上限 1 MiB |
| TXT 清理 | 独立 15 秒超时 |
| ALB 轮询 | 间隔 2 秒，等待超时 60 秒，分页上限 100 页 |
| SSL 任务关闭等待（CLI） | 最多 15 秒（仅等待清理） |

错误处理原则：

- 单证书失败不影响其他证书；每个目标独立记录 ERROR 并在下个巡检周期重试。
- 缺失某 provider/deployer 凭据仅在使用该类目标的证书时报错，不影响其他目标。
- ACME 账户密钥损坏直接报错且不覆盖；状态文件损坏/版本不符按空状态重试。
- 取消令牌触发时停止后续目标；当前 ACME/云请求可被中断，已添加 TXT 在独立超时内清理。
- 启动/巡检失败只记录日志，不退出 HTTP 服务；`tessera check` 的离线校验失败才返回非零。

## 13. 测试与验收标准

- 目标聚合：多站点/多证书域名列表顺序与去重；同一 listener 0/1/2 个 default 的校验；不同 listener 各自独立；local 不参与；无效站点被跳过且日志脱敏；`check` 全局校验。
- 状态/密钥：读取现有生产状态（含缺失 deploy_driver/region）；损坏/版本不符→空状态；原子保存 0600；域名顺序/驱动/region/local 标识变化触发失效；到期 30 天边界；ACME 密钥复用（字节不变）与缺失生成 0600 PKCS#8 PEM；损坏密钥不覆盖。
- Manager 状态机（mock issuer/provider/deployer + 可控时钟）：有效状态仅 Sync；`Validate` 失败重签；Provision 失败不改状态；保存顺序先状态后 Sync；Sync 失败下周期不重签；previous 清理与 `other_target_uses` 保护；默认目标不记录 previous；单目标失败隔离；排序与单次巡检串行。
- Aliyun：RPC 签名固定向量/参数排序/特殊字符编码；fake HTTP server 覆盖 Add/Delete/DescribeDomainInfo/UploadUserCertificate/ListListenerCertificates 分页/Update/Associate/Dissociate/错误码解析/响应限制；CAS 标识格式；endpoint 覆盖与 region；凭据不出现在错误文本。
- DNSPod：TC3 签名与 fake HTTP server 请求头/签名/body/Host/路径校验；Create/Delete/DescribeDomainList/EffectiveDNS/错误响应；自定义 endpoint 与 TTL。
- DNS TXT：权威 NS 交集、超时、单 NS 失败；`challenge_record` 根域名/www/通配符/多级子域/越界错误。
- ACME：账户密钥加载/复用、order/challenge/TXT/cleanup 流程（使用 fake HTTP client 或注入 backend，不访问公网）、异常/取消时 TXT 清理、证书解析 NotAfter、超时策略；不将私钥/证书内容写入日志或状态。
- Local：文件路径/内容/指纹、Unix 权限（cfg(unix) 校验）、原子替换、备份回滚、Validate 触发重签、不调用 CAS/ALB。
- CLI/宿主：`serve` 后台任务启动/取消；无效全局证书配置只禁用 SSL 不阻断 HTTP；`check` 全局规则；现有 128+ 测试回归通过；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、`cargo build --release --locked` 全绿；交叉编译 `x86_64-unknown-linux-musl` 可用（cargo-zigbuild）。
- 生产部署验收：发布到馨抚服务器并保留现有 `acme-account.key`/`ssl-state.json`；启动日志无 ERROR/WARN（除预期跳过项）；`guizhouxinfu/website` 状态有效时不重签、不创建 TXT；ALB listener 默认证书保持 `29367949-cn-hangzhou`；`/api/healthz`、页面、联系表单正常；记录部署前后状态与回滚备份。

## 14. 交付

- 新 crate `tessera-ssl`、CLI 接线、配置/文档更新与完整测试。
- 构建 Linux musl 二进制并部署到馨抚服务器（备份旧二进制/配置/状态），确认自动续期能力恢复。
- 提交并推送 `main`。
