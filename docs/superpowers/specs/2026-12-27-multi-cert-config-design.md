# 官网多证书与通配符配置设计

日期：2026-12-27
状态：已确认（待实现）

## 1. 背景与目标

官网程序已内置自动 SSL（Let's Encrypt ACME DNS-01 + 阿里云 DNS/CAS/ALB 自动更新），当前仅支持单个主域名及其 `www` 子域名、单张证书和 ALB 443 监听默认证书。

目标：

- 支持**共用证书**：一张证书包含任意多个域名（如主域 + `www` + `api`）。
- 支持**不共用证书**：同一 ALB 443 监听上挂载多张独立证书，其中一张为默认证书，其余作为扩展（SNI）证书自动维护。
- 支持**泛域名证书**：如 `guizhouxinfu.com` + `*.guizhouxinfu.com`（`*.` 不包含主域，需显式一起配置）。
- 域名数量可配，证书数量可配。
- 使用应用级 TOML 配置文件 `config.toml`，与二进制放在同一目录（`/mnt/app/website/config.toml`），不放 `/etc`。
- 本次上线后，生产环境使用泛域名证书配置：`guizhouxinfu.com` + `*.guizhouxinfu.com`，`default = true`。

## 2. 非目标

- 不自动创建 ALB、服务器组、安全组、DNS 解析或 API 服务的 Host 转发规则（API 服务实际部署时再配置）。
- 不自动删除 CAS 中的历史证书。
- 不管理阿里云 DNS Zone 之外的域名；同一张证书内的域名须属于该证书配置的同一个 DNS Zone 或其子域（跨 Zone 需求通过拆成多张证书实现）。
- 不引入除 `golang.org/x/crypto` 与 TOML 解析库之外的依赖。

## 3. 配置文件（config.toml）

- 位置：默认读取可执行文件所在目录的 `config.toml`（即 `/mnt/app/website/config.toml`）；支持 `-config` 参数（环境变量 `TESSERA_CONFIG`）指定其他路径。
- 读取优先级：
  1. `-config` / `TESSERA_CONFIG` 指定路径（不存在则报错）；
  2. 否则若可执行文件目录存在 `config.toml`，读取它；
  3. 否则回退到旧的 `-ssl-domain` 单证书参数（向后兼容）；两者都未启用则不开启自动 SSL。
- 若显式指定了 `-ssl-domain` 且同时存在 `config.toml`，以 `config.toml` 为准并在日志中提示忽略旧参数；实现中通过单一的 SSL 目标构建函数处理。
- TOML 解析库：`github.com/BurntSushi/toml`（选择支持 Go 1.24 的版本）。
- 解析或校验失败（含 TOML 未知字段）：记录 `ERROR` 日志并跳过自动 SSL 管理（网站 HTTP 继续运行，不影响已有 ALB 证书）；不因配置文件错误让整站退出。

示例（本次生产泛域名配置）：

```toml
[acme]
# email = "admin@example.com"
# directory = ""              # 留空 = Let's Encrypt 生产；测试可填 staging
region = "cn-hangzhou"

[alb]
listener_id = "lsn-5rt44j9d9ib4xkqjse"

[[certificates]]
name = "wildcard"
domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
```

字段说明：

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `acme.email` | 否 | ACME 账户联系邮箱 |
| `acme.directory` | 否 | ACME 目录地址，留空用 Let's Encrypt 生产环境 |
| `acme.region` | 否 | 阿里云地域，默认 `cn-hangzhou` |
| `alb.listener_id` | 否 | 要维护证书的 ALB HTTPS 监听 ID；留空时只签发/上传 CAS（首签引导） |
| `certificates[].name` | 是 | 证书目标唯一名称（字母、数字、下划线、短横线，长度 1–32），用于状态文件 key 与 CAS 证书名 |
| `certificates[].domains` | 是 | 域名列表，支持普通域名与 `*.` 通配符；至少 1 个，最多 100 个（Let's Encrypt 限制） |
| `certificates[].zone` | 是 | 该证书域名所属的阿里云 DNS Zone（如 `guizhouxinfu.com`） |
| `certificates[].default` | 否 | 是否为 ALB 443 监听默认证书；配置了 `alb.listener_id` 时必须有且仅有一个为 `true` |

校验规则：

- 至少一个 `[[certificates]]`；`name` 唯一。
- 域名去空格、转小写、去末尾点；普通域名允许任意子域名（如 `www.guizhouxinfu.com`、`api.guizhouxinfu.com`）；通配符仅允许最左标签为 `*` 且后面至少两级（如 `*.guizhouxinfu.com`）；拒绝协议、路径、空格、IP、空标签、超过 253 字符或其它位置的 `*`。
- 每个域名必须等于 `zone` 或以 `.`+`zone` 结尾。
- 同一域名不能出现在多个证书目标中（避免 ALB SNI 与续期冲突）。
- 配置了 `alb.listener_id` 时，`default = true` 的目标必须恰好一个；留空监听时不强制 `default`。

## 4. 多证书生命周期

### 4.1 配置模型

```go
type SSLConfig struct {
    Email         string
    Region        string
    ACMEDirectory string
    ALBListenerID string
    DataDir       string
    Version       string
    Certificates  []SSLCertTarget
}

type SSLCertTarget struct {
    Name    string
    Domains []string // 规范化后的域名（含可能的 *.）
    DNSZone string
    Default bool
}
```

- 旧 `-ssl-domain` 模式转换为单个目标：`Name="default"`，`Domains=[domain, "www."+domain]`，`DNSZone=domain`，`Default=true`。
- TOML 模式直接读取 `[[certificates]]`。
- 配置校验函数返回错误；调用方记录错误并跳过 SSL manager，不退出进程。

### 4.2 状态文件（v2）

`data/ssl-state.json` 改为按证书名存储（0600，原子写入）：

```json
{
  "version": 2,
  "certificates": {
    "wildcard": {
      "domains": ["guizhouxinfu.com", "*.guizhouxinfu.com"],
      "cert_identifier": "29366425-cn-hangzhou",
      "previous_cert_identifier": "",
      "not_after": "2027-03-27T08:54:03Z",
      "issued_at": "2026-12-27T09:52:36Z"
    }
  }
}
```

- `previous_cert_identifier`（可选）：扩展证书目标续期时记录待解绑的旧证书 ID；解绑成功后清空并再次保存，确保 ALB 同步失败重试时不会遗留旧扩展证书。
- 旧单证书格式（顶层 `cert_identifier`）不再沿用；加载时按无状态处理并重新签发（本次配置变更本来就会重新签发）。
- 每个目标独立判断：域名列表匹配、`cert_identifier` 非空、`not_after` 距今 > 30 天。
- 启动时与每 12 小时检查一次；单张证书签发/上传失败只记录该目标错误并继续检查其他目标；旧证书保持有效。

### 4.3 ACME 与 DNS-01

- `acmeIssuer.Issue` 已有能力按 `domains` 请求 SAN 列表；需允许通配符域名进入 `sslDomains` 流程。
- `challengeRecord(zone, identifier)` 已支持 `*.`（剥离后走 `_acme-challenge`）；主域与 `*.` 在同一证书时会产生同名 RR、不同值的多条 TXT，需保证：
  - `AddDomainRecord` 对同一 RR/Type 添加多条不同 Value 的 TXT 记录（Alidns 支持多 TXT 值）；
  - `waitForTXT` 分别等待每个预期值在所有权威 NS 的交集中出现；
  - 清理时按记录 ID 删除本次添加的所有 TXT。
- DNS Zone 校验在配置加载时用 `zone` 字段，不再从主域名推导。
- 签发前按 `name-<UTC时间戳>` 命名 CAS 证书（如 `wildcard-20261227T101500Z`），保证多证书上传名称唯一。

### 4.4 ALB 同步（默认 + 扩展证书）

`sslALB` 接口扩展为：

```go
type ListenerCertificate struct {
    CertificateID string
    IsDefault     bool
}

type sslALB interface {
    ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error)
    UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error
    AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error
    DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error
}
```

同步规则（监听为空时跳过）：

- **默认证书目标**（`Default=true`）：当前默认证书与目标不一致时调用 `UpdateListenerAttribute` 切换。
- **扩展证书目标**：
  1. 分页查询监听全部证书（`NextToken`/`MaxResults`）；若目标新证书未在监听绑定列表，调用 `AssociateAdditionalCertificatesWithListener` 绑定新证书，并轮询列表直到证书状态为 `Associated`（有界超时）后才继续；
  2. 新证书确认生效后，若该目标旧证书存在、不同于新证书、且不是当前默认证书、未被其他目标使用，调用 `DissociateAdditionalCertificatesFromListener` 解绑旧证书，并轮询直到旧证书从监听列表消失；
  3. 永远先关联新证书并确认生效，再解绑旧证书，避免出现证书空档；
  4. 旧证书 ID 保存在状态 `previous_cert_identifier` 中，仅当旧证书确认解绑完成后才清空；续期时若绑定/解绑/等待状态失败，下个周期用同一状态重试同步，不重复签发。
- 每次续期先保存新证书状态再同步 ALB；ALB 同步失败时状态已保存，下一周期重试同步而不重复签发。
- 同步顺序：默认证书目标优先，随后扩展证书目标。
- 每轮检查后记录各目标结果（成功/失败/跳过）。

### 4.5 阿里云接口与权限

新增/调整：

- ALB 新增 Action：`alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`；
- `ListListenerCertificates` 解析全部证书（`CertificateId`、`IsDefault`），不再只返回默认证书；
- 其余 Alidns / CAS 接口不变。
- RAM 策略 `xinfu-website-ssl` 增加上述两个 Action（动作保持最小集合；资源仍为 `*`，因为现有 `UpdateListenerAttribute` 在资源级授权下返回 403 `Forbidden.Listener`）。

## 5. 部署与迁移

- 新增 `/mnt/app/website/config.toml`：
  ```toml
  [acme]
  region = "cn-hangzhou"

  [alb]
  listener_id = "lsn-5rt44j9d9ib4xkqjse"

  [[certificates]]
  name = "wildcard"
  domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
  zone = "guizhouxinfu.com"
  default = true
  ```
- 凭证环境文件从 `/etc/tessera/aliyun.env` 迁移到 `/mnt/app/website/aliyun.env`（`root:root`，0600），避免配置文件/运行凭证继续放在 `/etc`；systemd `EnvironmentFile` 同步更新，旧 `/etc/tessera` 清理。
- systemd `ExecStart` 移除 `-ssl-domain`、`-ssl-region`、`-alb-listener-id` 等参数（程序自动读取二进制同目录 `config.toml`），保留 `-addr`、`-data`、`-trust-proxy`、`-base-url`。
- 构建新版本（建议 `1.1.0`）上传并重启；程序检测到旧状态格式/域名变化后自动签发泛域名证书、上传 CAS 并切换 ALB 默认证书。
- 验证：
  - 证书 SAN 含 `guizhouxinfu.com` 与 `*.guizhouxinfu.com`，签发者 Let's Encrypt；
  - 现有 `https://guizhouxinfu.com`、`www` 页面正常，`api.guizhouxinfu.com` 的 TLS 握手返回该泛域名证书（API Host 转发规则待 API 服务部署时再配）；
  - HTTP→HTTPS 重定向、`/api/healthz` 正常；
  - DNS 仅保留 `@`、`www` 两条 CNAME，无 `_acme-challenge` 残留。

## 6. 测试

- 单元测试：
  - TOML 解析：共享证书、多张独立证书（default 唯一）、通配符、无监听 ID、缺少字段、重复 name、重复域名、域名超出 zone、非法通配符、非法默认证书数量；
  - 配置优先级：显式 `-config`、二进制目录 `config.toml`、旧 `-ssl-domain` 回退；
  - 多证书状态读写（v2）与旧格式按无状态处理；
  - 多目标 `ensure`：每张独立续期/跳过、单张失败不影响其他、默认证书与扩展证书同步顺序；
  - ALB 扩展证书同步：先关联新证书再解绑旧证书、旧证书为默认或其他目标时不解绑、绑定失败不解绑；
  - Aliyun 客户端新增关联/解绑接口请求参数与列表解析；
  - ACME 通配符挑战记录：主域 + `*.` 产生相同 RR 的两条 TXT 且均能等待/清理。
- 集成验证（ECS）：
  - Let's Encrypt Staging 验证泛域名签发（临时数据目录、不配置监听 ID）；
  - 生产部署泛域名证书并验证上述第 5 节检查项；
  - 模拟续期一次验证泛域名续期与 ALB 切换（可选，依据签发额度）。
- 回归：`go vet ./...`、`go test ./...`、三平台构建、原有页面/表单/ICP/重定向测试通过。

## 7. 交付物

- 代码与测试（`config.go`/TOML 解析与校验、`ssl.go` 多证书状态与同步、`aliyun.go` 扩展证书接口、`acme.go` 通配符适配、`main.go` 配置加载）。
- 更新 `README.md`：配置说明、三种证书模式示例、新文件位置、迁移说明、权限列表。
- 构建产物、部署到 ECS 的 `config.toml` 与服务验证结果、git 提交。
