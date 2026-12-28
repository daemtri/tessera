# SSL DNS Provider 与部署驱动设计（v1.9.0）

日期：2026-12-28
状态：已确认（待实现）

## 1. 背景与目标

v1.8.0 已把域名与证书目标迁移到站点 `site.toml`，但自动 SSL 仍硬编码两件事：

- DNS-01 验证只支持阿里云 Alidns；
- 证书部署固定为上传阿里云 CAS 并同步 ALB 监听，不能部署到本地文件。

目标：

- 应用 `config.toml` 只保留应用级 ACME 配置（`[sites]` 与 `[acme]`），不再配置域名、证书、`[alb]`、DNS provider 或部署驱动；ACME 邮箱/目录只从 `config.toml` 读取，不再走命令行/环境变量。
- 每个证书在 `site.toml` 中独立选择 DNS provider：`aliyun` 或 `dnspod`。
- 证书部署抽象为驱动接口：`aliyun-alb`（CAS 上传 + ALB 默认/扩展证书同步）与 `local`（本地文件部署）。
- 缺少某个 provider/driver 所需凭证只影响使用它的证书，不影响其他证书、站点 HTTP 或静态页面。
- 保持既有行为：ACME DNS-01 签发/续期、证书状态 v2、CAS 历史证书不删除、ALB 默认/扩展（SNI）证书同步与失败重试、站点运行时不热重配 SSL（配置变更需重启）。

非目标：

- 不自动创建/修改 A/CNAME 解析记录、ALB、服务器组或安全组；
- 不支持本地部署后的 Nginx/Caddy reload hook；
- 不实现自定义/第三方 provider 或驱动插件加载（仅内置 `aliyun`/`dnspod` 与 `aliyun-alb`/`local`）；
- 不支持同一种 provider/driver 的多个独立凭证账号（凭证按类型从固定环境变量读取）。

## 2. 配置模型

### 2.1 应用配置 `config.toml`

位置与发现规则不变：默认读可执行文件同目录 `config.toml`（支持 `-config` / `TESSERA_CONFIG` 指定路径）。允许的顶层表只有 `sites` 与 `acme`：

```toml
[sites]
root = "sites"                     # 相对 config.toml 所在目录；默认 sites

[acme]
email = "admin@example.com"        # 可选
directory = ""                     # 留空 = Let's Encrypt 生产
```

约束：

- `[sites]` 只允许 `root`；`[acme]` 只允许 `email`、`directory`；未知字段报错。
- `[alb]`、`[[certificates]]` 以及 `[acme].region` 已移除，出现时报错并提示迁移到站点 `site.toml` 证书配置（`deploy` 或 `dns_provider`）。
- 移除 `-ssl-email` / `XF_SSL_EMAIL`、`-ssl-acme-directory` / `XF_SSL_ACME_DIRECTORY`、`-alb-listener-id` / `XF_ALB_LISTENER_ID`、`-ssl-region` / `XF_SSL_REGION`；ACME 邮箱/目录只来自 `config.toml`。
- `config.toml` 解析失败记录 ERROR 并跳过自动 SSL，HTTP 站点仍继续运行（保留现有容错语义）。

### 2.2 站点证书配置 `site.toml`

路由域名与证书绑定关系保持 v1.8.0 形态（`[[site.domains]]` + `certificate = "..."`）。每个证书分组新增 `dns_provider` 与 `deploy`：

```toml
[site.certificates.website]
zone = "guizhouxinfu.com"
extra_domains = ["*.guizhouxinfu.com"]
dns_provider = "aliyun"            # 必填：aliyun | dnspod

[site.certificates.website.deploy]
driver = "aliyun-alb"              # 必填：aliyun-alb | local
listener_id = "lsn-5rt44j9d9ib4xkqjse"  # aliyun-alb 必填
region = "cn-hangzhou"             # 可选；默认 cn-hangzhou
default = true                     # 可选；同一 listener 恰好一个 true
```

本地部署：

```toml
[site.certificates.website.deploy]
driver = "local"
```

字段与校验：

- `[site.certificates.<name>]` 允许字段：`zone`、`extra_domains`、`dns_provider`、`deploy`；旧 `alb_default` 移入 `deploy.default`，仍写旧字段报错并提示迁移。
- `dns_provider` 必填，取值只允许 `aliyun` 或 `dnspod`。
- `deploy` 必填表；`driver` 必填，取值只允许 `aliyun-alb` 或 `local`。
- `aliyun-alb`：`listener_id` 必填非空字符串；`region` 可选（去空白，默认 `cn-hangzhou`）；`default` 可选布尔；未知字段报错。
- `local`：只允许 `driver` 字段；出现 `listener_id`/`region`/`default` 或其他字段报错。
- 默认证书校验分两层：站点生成器校验同站点内每个 `listener_id` 最多一个 `default = true`（同一 listener 可跨站点共享，单站点无法知道其他站点是否提供默认）；运行时聚合校验全局每个存在 `aliyun-alb` 目标的 `listener_id` 必须有且仅有一个 `default = true`，不同 listener 各自独立。`local` 目标不参与 ALB listener/default 校验。
- `sitegen.go` 校验证书字段、provider/driver、同站点重复默认与 SAN 规则；运行时聚合重新校验全部 provider/driver/deploy 字段与全局每 listener 恰好一个默认。生成器失败非零退出，运行时不合法元数据（包括全局无默认/多个默认）导致启动记录 ERROR 并跳过自动 SSL。
- `site.json` 中每个证书输出规范化后的最终配置：

```json
{
  "name": "website",
  "zone": "guizhouxinfu.com",
  "domains": ["guizhouxinfu.com", "www.guizhouxinfu.com", "*.guizhouxinfu.com"],
  "dns_provider": "aliyun",
  "deploy": {
    "driver": "aliyun-alb",
    "listener_id": "lsn-5rt44j9d9ib4xkqjse",
    "region": "cn-hangzhou",
    "default": true
  }
}
```

`local` 的 `deploy` 在 `site.json` 中仅含 `{"driver":"local"}`。

## 3. 运行时模型

### 3.1 SSL 目标

`SSLCertTarget` 扩展为：

```go
type SSLCertDeploy struct {
    Driver     string
    ListenerID string
    Region     string
    Default    bool
}

type SSLCertTarget struct {
    SiteID      string
    Name        string
    Domains     []string
    DNSZone     string
    DNSProvider string
    Deploy      SSLCertDeploy
}
```

- `ID()` 仍为 `<siteID>/<certName>`；`CASPrefix()` 仍为 `<siteID>-<certName>`。
- 证书状态文件 `ssl-state.json` 仍为 v2，key 与域名匹配逻辑不变；新增可选字段 `deploy_driver`/`deploy_region` 记录签发时的部署驱动与 ALB region，用于驱动切换/region 变更时使旧状态失效并重新签发（旧状态缺字段时保持兼容）。
- 目标排序：`aliyun-alb` 中 `default = true` 的目标优先（可按 listener 维护，不改变单 listener 行为）；随后其他目标。

### 3.2 DNS Provider 抽象

```go
type dnsProvider interface {
    AddTXTRecord(ctx context.Context, zone, rr, value string, ttl int64) (string, error)
    DeleteRecord(ctx context.Context, zone, recordID string) error
    AuthoritativeServers(ctx context.Context, zone string) ([]string, error)
}
```

- `acmeIssuer.Issue(ctx, dns dnsProvider, zone string, domains []string)` 按证书目标传入其 provider；ACME 账户密钥/邮箱/目录仍由全局 `acmeIssuer` 管理。
- `aliyun` provider：使用 Alidns `AddDomainRecord` / `DeleteDomainRecord` / `DescribeDomainInfo`；凭证 `ALIBABA_CLOUD_ACCESS_KEY_ID` / `ALIBABA_CLOUD_ACCESS_KEY_SECRET`。
- `dnspod` provider：使用腾讯云 DNSPod API 3.0（`2021-03-23`，`dnspod.tencentcloudapi.com`，TC3-HMAC-SHA256 签名）；凭证 `TENCENTCLOUD_SECRET_ID` / `TENCENTCLOUD_SECRET_KEY`。
  - 添加 TXT：`CreateRecord`（`Domain=zone`、`SubDomain=rr`、`RecordType=TXT`、`RecordLine=默认`、`Value`、`TTL`），返回 `RecordId` 字符串。
  - 删除 TXT：`DeleteRecord`（`Domain=zone`、`RecordId`），provider 接口的 `DeleteRecord(ctx, zone, recordID)` 同时传入 zone 与记录 ID。
  - 权威 NS：调用 `DescribeDomainList`（`Type=ALL`、`Keyword=zone`、`Limit=100`），在响应 `DomainList` 中按 `Name` 精确匹配 `zone` 并返回其 `EffectiveDNS`；缺省/异常时报错。
- 缺少某 provider 凭证/构造失败只在目标 need issue 时返回错误并记录该证书 ERROR，不影响其他 provider 的证书。

### 3.3 部署驱动抽象

```go
type certificateDeployer interface {
    // Provision 存储/上传新签发证书，返回稳定证书标识。
    Provision(ctx context.Context, target SSLCertTarget, issued IssuedCertificate) (certID string, err error)
    // Validate 检查已部署证书是否仍存在/匹配（用于本地文件丢失时触发重签）。
    Validate(ctx context.Context, target SSLCertTarget, certID string) error
    // Sync 让目标处于激活状态，并清理 previousID；Secret 状态由 manager 持久化。
    Sync(ctx context.Context, target SSLCertTarget, certID, previousID string, otherTargetUses func(string) bool) error
}
```

- **`aliyun-alb`**：
  - `Provision` 上传 CAS（名称 `<CASPrefix>-<UTC时间>`），返回阿里云证书标识。
  - `Validate` 恒返回 nil（是否需同步 ALB 由 `Sync` 列表检查处理）。
  - `Sync` 使用 `target.Deploy.ListenerID` 维护该监听的默认证书（`UpdateListenerAttribute`）或扩展 SNI 证书（`Associate...`/`Dissociate...` + 轮询），复用现有 CAS/ALB 错误处理、分页、旧证书清理与重试逻辑；`otherTargetUses` 防止解绑被其他目标使用的证书。
  - 阿里云客户端 region 使用 `target.Deploy.Region`（默认 `cn-hangzhou`）；凭证仍为 `ALIBABA_CLOUD_ACCESS_KEY_ID` / `ALIBABA_CLOUD_ACCESS_KEY_SECRET`。
- **`local`**：
  - 固定输出目录 `<data-dir>/certs/<siteID>/<certName>/`；文件 `fullchain.pem`（`issued.CertPEM`，0644）与 `privkey.pem`（`issued.KeyPEM`，0600）；目录 0700。
  - `Provision` 原子写入两文件（先完整准备两个临时文件并 Sync/Chmod/Close，再备份旧文件并一起替换；任一步失败恢复旧 pair 与权限，清理临时/备份文件），返回 `local:<sha256(fullchain PEM)>` 作为 `cert_identifier`。
  - `Validate` 检查 `fullchain.pem` 哈希与 `cert_identifier` 匹配且 `privkey.pem` 存在非空；缺失/不匹配返回错误，manager 视为状态失效并重新签发（若写文件失败则记录错误并保留旧文件/旧状态）。
  - `Sync` 核对两文件存在且匹配后返回 nil；`previousID` 无清理动作。
- 失败处理：`Provision` 失败不保存新状态；CAS 上传成功但 `Sync` 失败时先保存新状态（与现行为一致），下周期按状态重试 `Sync` 不重复签发；本地写文件失败保留旧证书与旧状态。

### 3.4 SSL Manager 流程

1. 对每个目标根据 `DNSProvider`/`Deploy.Driver` 获取对应 provider/deployer（可缓存；缺凭证返回错误记录到该目标）。
2. 判断已有状态是否有效（域名列表匹配、`cert_identifier` 非空、`not_after` 距当前 > 30 天）且 `deployer.Validate` 通过。
3. 有效：执行 `deployer.Sync(..., prev.CertIdentifier, prev.PreviousCertIdentifier, ...)`；若存在 `previous_cert_identifier` 并同步成功后清空保存。
4. 无效/需要重签：获取 DNS provider → `issuer.Issue(ctx, dns, target.DNSZone, target.Domains)` → `deployer.Provision` → 保存新状态（`domains`/`cert_identifier`/`not_after`/`issued_at`；非默认 ALB 目标记录 `previous_cert_identifier`）→ `deployer.Sync` → 清理 previous。
5. 单目标失败只记录该目标 ERROR，继续其他目标。

### 3.5 凭证与日志

- 凭证仅从环境变量读取，不写入 `site.toml`/`site.json`/`ssl-state.json`/日志。
- 环境变量：
  - `ALIBABA_CLOUD_ACCESS_KEY_ID`、`ALIBABA_CLOUD_ACCESS_KEY_SECRET`（`aliyun` DNS 与 `aliyun-alb` 部署）
  - `TENCENTCLOUD_SECRET_ID`、`TENCENTCLOUD_SECRET_KEY`（`dnspod` DNS）
- 日志记录目标 `<siteID>/<certName>`、provider、driver、错误摘要；不记录证书私钥、AK/SK、表单内容或 SQL 参数。

## 4. 代码结构

- `config.go`：应用 `config.toml` 解析（仅 `[sites]`/`[acme]`），站点证书聚合与按 listener 校验；移除 `[alb]`/旧 SSL 参数 fallback。
- `sitegen.go`：解析 `dns_provider` 与 `deploy` 表/字段，输出规范化 `site.json`；拒绝旧 `alb_default` 并提供迁移错误。
- `acme.go`：`acmeIssuer` 不再持有单一 DNS provider；签发时接收 `dnsProvider`。保留 TXT 等待/清理与 ACME 订单逻辑。
- `aliyun.go`：保留 Alidns/CAS/ALB RPC 能力并适配 provider/deployer 接口（可拆分 adapter 方法）。
- 新增 `dnspod.go`（或 `dnspod_provider.go`）：腾讯云 TC3-HMAC-SHA256 客户端与 DNSPod provider；使用可注入 `now`/`httpClient`/endpoint 便于测试。
- 新增/调整部署驱动文件（如 `deploy.go` / `deploy_aliyun_alb.go` / `deploy_local.go`）：提取现有 CAS+ALB 逻辑为 `aliyun-alb` 驱动，新增 `local` 驱动；`ssl.go` 只协调状态机与驱动接口。
- `main.go`：移除 ACME/ALB 旧 CLI/env flag；从 `config.toml` 读取 ACME 配置并创建 issuer；SSL 启动不再要求全局 AK/SK；目标 provider/driver 按证书解析凭证。
- 测试：`config_test.go`、`sitegen_test.go`、`ssl_test.go`、`aliyun_test.go`、新增 `dnspod_test.go`、`deploy_test.go`、更新 `xinfu_test.go`（如需要）。

## 5. 测试要求

- 配置/生成器：
  - `config.toml` 仅接受 `[sites]`/`[acme]`（`email`/`directory`），未知字段/`[alb]`/`[[certificates]]`/`[acme].region` 报错并给出迁移提示；ACME 配置只来自 config.toml，旧 CLI/env flags 已移除。
  - 站点证书解析：`dns_provider` 必填且仅 `aliyun|dnspod`；`deploy` 必填、driver 必填且仅 `aliyun-alb|local`；`aliyun-alb` 必填 listener_id、region 默认 `cn-hangzhou`、default 布尔；`local` 拒绝额外字段；旧 `alb_default` 报错；未知字段报错；`site.json` 输出嵌套 `deploy` 与 `dns_provider`，无 DSN/私钥。
  - 多站点/多 listener 汇总校验：同一 listener 恰好一个 default；不同 listener 可各自一个；local 不参与 default 校验；重复域名/证书标识/非法 provider/driver 报错。
- DNS provider：
  - Aliyun provider 适配后既有 Alidns 契约测试通过（TXT 增删、NS 查询、错误）。
  - DNSPod TC3 client 测试（fake HTTP server）：`CreateRecord`/`DeleteRecord`/`DescribeDomainList` 请求头（`X-TC-Action`/`X-TC-Version`/`Content-Type`/`Host`）、TC3 Authorization 签名可验证、JSON 请求体字段正确、响应解析 `RecordId`/`EffectiveDNS`、错误响应处理；`AuthoritativeServers` 精确匹配 zone 并拒绝缺失；日志不含 SecretKey。
- 部署驱动：
  - `aliyun-alb` 现有 CAS/ALB 续期、默认/扩展证书、分页、失败重试、旧证书清理测试回归（迁移到 driver 测试或经 sslManager 测试）。
  - `local`：固定路径 `certs/<siteID>/<certName>/{fullchain.pem,privkey.pem}`、权限（Unix 下私钥 0600/证书 0644）、原子替换、`cert_identifier` 指纹、Validate 文件缺失/内容不匹配触发状态失效重签、写文件失败保留旧文件/状态、不产生 CAS/ALB 调用。
  - 混合目标：同一进程同时有 `aliyun`+`aliyun-alb` 与 `dnspod`+`local` 证书时各自选择正确 provider/deployer；缺少阿里云凭证只影响阿里云目标，缺少腾讯云凭证只影响 DNSPod 目标；未配置 env 时静态站点继续 200。
- SSL manager：
  - 目标携带 `DNSProvider`/`Deploy` 后，签发调用传入对应 provider；状态 key/续期/previous 清理保持；多 listener default 排序与同步互不干扰；`local` 证书不调用 ALB/CAS。
- 文档/构建/部署：
  - 更新 README（配置、provider/driver、凭证、ACME config.toml、本地部署路径、迁移说明、测试与部署验证记录）；版本 `1.9.0`，`build.ps1` 默认版本同步。
  - 馨抚站点 `site.toml` 增加 `dns_provider = "aliyun"` 与 `deploy = { driver = "aliyun-alb", listener_id = "lsn-5rt44j9d9ib4xkqjse", region = "cn-hangzhou", default = true }`；`config.toml` 移除 `[alb]` 与 `[acme].region`，保留 `[sites]`/`[acme]`（email/directory）。
  - 生产部署 v1.9.0：保留 `ssl-state.json`（key `guizhouxinfu/website`、域名/证书标识匹配时 `Validate`/`Sync` 不重签，ALB 默认证书保持 `29367949-cn-hangzhou`），验证 `/api/healthz` 1.9.0、6 页面 200、404/静态安全、联系表单 SQLite 与既有记录、日志无警告/错误；记录 SHA256。
  - 本地端到端冒烟：生成站点 `site.json` 含 provider/deploy；启动服务验证站点页面/healthz/404/联系表单；使用测试 provider/driver 覆盖 local 部署文件写入与读取。

## 6. 迁移与兼容性说明

- 不保留 `config.toml` 的 `[alb]`/`[acme].region`/`[[certificates]]`、旧 `alb_default` 字段、旧 SSL CLI/env 参数与无 `dns_provider`/`deploy` 的证书配置；生成器/配置加载明确报错并提示新字段。
- 现有 `site.json` 中证书缺少 `dns_provider`/`deploy` 时启动记录 ERROR 并跳过自动 SSL，需重新执行 `-generate` 并部署站点目录。
- `ssl-state.json` 格式不变（v2）；目标 key `<siteID>/<certName>` 不变，因此配置迁移后可复用未过期证书。`local` 驱动启用时会创建本地文件并写入指纹标识。

## 7. 交付

- 代码与新增测试通过：`go test ./... -count=1`、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.9.0`。
- 更新 README 与 `build.ps1` 默认版本；更新馨抚 `site.toml`、`config.toml` 部署配置并完成 ECS 验证、README 部署记录、最终独立审查与合并推送 `main`。
