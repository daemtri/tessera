# 多证书与通配符配置 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让官网程序通过二进制同目录的 `config.toml` 管理任意数量证书目标，支持共用证书、独立（SNI 扩展）证书和通配符证书，并在生产环境切换为 `guizhouxinfu.com` + `*.guizhouxinfu.com` 泛域名证书。

**Architecture:** 新增 `config.go` 解析/校验 TOML 并生成多证书配置；ACME 签发按目标传入 DNS Zone；`ssl.go` 改为按证书名保存 v2 状态并逐目标续期，ALB 侧区分默认证书更新与扩展（SNI）证书绑定/解绑；`aliyun.go` 扩展证书列表与关联/解绑接口；`main.go` 优先读取可执行文件同目录 `config.toml`（保留旧 `-ssl-domain` 回退）。

**Tech Stack:** Go 1.24+、`golang.org/x/crypto/acme v0.48.0`、`github.com/BurntSushi/toml`（兼容 Go 1.24 版本）、Let's Encrypt ACME DNS-01、阿里云 Alidns/CAS/ALB OpenAPI。

**Spec:** `docs/superpowers/specs/2026-12-27-multi-cert-config-design.md`

## Global Constraints

- 配置文件为应用级 TOML：默认可执行文件同目录 `config.toml`（部署路径 `/mnt/app/website/config.toml`），支持 `-config`/`XF_CONFIG` 指定其他路径；不得把配置文件放到 `/etc`。
- 凭据文件部署时迁移到 `/mnt/app/website/aliyun.env`（0600 root:root），仍只通过环境变量提供 AK/SK，不写进 `config.toml`、仓库或日志。
- 新依赖仅增加 TOML 解析库 `github.com/BurntSushi/toml`（选择支持 Go 1.24 的版本）；`golang.org/x/crypto` 保持 `v0.48.0`。
- 单二进制、单进程；不使用外部脚本或 cron。
- 证书目标：`name` 唯一（`^[A-Za-z0-9_-]{1,32}$`）；`domains` 1–100 个，普通域名/子域或最左标签 `*.` 通配符；同一目标内所有域名属于 `zone` 或其子域；同一域名不得出现在多个目标；配置 `alb.listener_id` 时 `default=true` 必须恰好一个。
- 状态文件 `data/ssl-state.json` 为 v2 格式（按证书名存储，含 `previous_cert_identifier`），权限 0600、原子写入；续期阈值 30 天、检查周期 12 小时。
- 单个目标失败不得影响其他目标或网站 HTTP 服务；配置解析/校验失败记录 ERROR 并跳过自动 SSL 管理，不退出进程。
- ALB 扩展证书必须“先关联新证书，再解绑旧证书”，不得解绑默认证书或其它目标正在使用的证书；不自动删除 CAS 历史证书。
- 生产泛域名配置固定为 `domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]`、`zone = "guizhouxinfu.com"`、`default = true`、`listener_id = "lsn-5rt44j9d9ib4xkqjse"`。
- 命令写操作（ssh、阿里云写接口）可能触发人工确认，执行时按实际返回值继续，不跳过确认。

## Review Focus

- 非法/重复/越界/重复 default 配置必须在校验阶段拒绝，不触碰 ALB 或状态文件；配置错误不能让网站进程退出。
- 主域 + `*.` 同证书时同一 `_acme-challenge` RR 上两条不同 TXT 值必须都添加、都被所有权威 NS 确认并全部清理。
- 扩展证书续期：先关联新证书再解绑旧证书；关联/解绑失败后 `previous_cert_identifier` 仍保留以便重试，且绝不误解绑默认证书或其他目标的证书。
- 多目标隔离：某个目标签发/上传失败不影响其他目标；状态先保存再同步 ALB；旧格式/损坏状态重新签发但旧 ALB 证书在新证书同步前继续生效。
- 配置路径优先级（`-config` > 可执行文件目录 `config.toml` > 旧 `-ssl-domain`）以及 ALB 返回空证书列表/缺少 `Certificates` 字段时行为正确、不 panic。

---

### Task 1: ACME 按目标 Zone 签发与通配符多 TXT 支持

**Files:**
- Modify: `acme.go`, `acme_test.go`, `ssl.go`, `ssl_test.go`

**Interfaces:**
- Produces:
  ```go
  // acme.go
  type certificateIssuer interface {
      Issue(ctx context.Context, zone string, domains []string) (IssuedCertificate, error)
  }
  type ACMEConfig struct {
      DirectoryURL string
      Email        string
      DataDir      string
      UserAgent    string
      WaitTimeout  time.Duration
      PollInterval time.Duration
  } // 删除 Zone 字段
  func (i *acmeIssuer) Issue(ctx context.Context, zone string, domains []string) (IssuedCertificate, error)
  ```
- `newACMEIssuer` 不再校验/保存 Zone；`Issue` 开头规范化 `zone`，为空返回 `ACME 需要 DNS Zone` 错误；`challengeRecord`、`addTXTRecords`、`DescribeDomainInfo` 全部使用传入的 `zone`。
- `sslManager.ensure` 暂时继续单目标逻辑，但调用改为 `m.issuer.Issue(ctx, m.cfg.Domain, sslDomains(m.cfg.Domain))`。

- [ ] **Step 1: 写/改失败测试**

`acme_test.go`：
- 更新 `TestNewACMEIssuerLazyAccountKey`、`TestIssueStuckOrderRespectsTimeout`：`ACMEConfig` 去掉 `Zone` 字段，`Issue` 调用改为 `issuer.Issue(ctx, "guizhouxinfu.com", []string{...})`。
- 新增 `TestAddTXTRecordsMultipleValuesSameRR`：
  ```go
  dns := &fakeDNS{}
  records := []txtRecord{
      {rr: "_acme-challenge", fqdn: "_acme-challenge.guizhouxinfu.com", value: "apex-value"},
      {rr: "_acme-challenge", fqdn: "_acme-challenge.guizhouxinfu.com", value: "wildcard-value"},
  }
  ids, err := addTXTRecords(context.Background(), dns, "guizhouxinfu.com", records)
  // 断言 err==nil，len(ids)==2，dns.addCalls 有两条不同 value 且 RR 均为 _acme-challenge
  // cleanupTXTRecords(dns, ids) 后 dns.deleted 包含 rec-1 与 rec-2
  ```
- 新增 `TestIssueEmptyZoneRejected`：构造 issuer（`newACMEIssuer` 成功），`Issue(ctx, "  ", domains)` 立即返回错误且不调用 DNS（fakeDNS addCount==0）。

`ssl_test.go`：`fakeIssuer.Issue` 签名改为 `(ctx context.Context, zone string, domains []string)`，记录 `zone` 并断言调用 `ensure` 时 `zone == "guizhouxinfu.com"`。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestNewACMEIssuerLazyAccountKey|TestIssueStuckOrderRespectsTimeout|TestAddTXTRecordsMultipleValuesSameRR|TestIssueEmptyZoneRejected|TestEnsure' -v`
Expected: FAIL（签名不匹配 / 新测试函数未定义）。

- [ ] **Step 3: 实现修改**

`acme.go`：
- 删除 `ACMEConfig.Zone` 与 `newACMEIssuer` 的 Zone 校验；`Issue` 签名加 `zone string`，开头 `zone = strings.TrimSuffix(strings.ToLower(strings.TrimSpace(zone)), "."); if zone == "" { return IssuedCertificate{}, errors.New("ACME 需要 DNS Zone") }`。
- `Issue` 内 `challengeRecord(zone, ...)`、`addTXTRecords(issueCtx, i.dns, zone, records)`、`DescribeDomainInfo(issueCtx, zone)` 使用参数 `zone`。
- 更新 `ssl.go` 调用与 `ssl_test.go` 伪实现。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w acme.go acme_test.go ssl.go ssl_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add acme.go acme_test.go ssl.go ssl_test.go
git commit -m "refactor: pass DNS zone per ACME issuance target"
```

---

### Task 2: 阿里云 ALB 多证书接口（扩展证书关联/解绑）

**Files:**
- Modify: `aliyun.go`, `aliyun_test.go`, `ssl.go`, `ssl_test.go`

**Interfaces:**
- Produces（`aliyun.go`）：
  ```go
  type ListenerCertificate struct {
      CertificateID string
      IsDefault     bool
  }
  func (c *AliyunClient) ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error)
  func (c *AliyunClient) AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error
  func (c *AliyunClient) DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error
  ```
- `ListListenerCertificates`：Action `ListListenerCertificates`、Version `2020-06-16`，解析 `Certificates` 数组全部条目（`CertificateId` → `CertificateID`，`IsDefault` → `IsDefault`）；响应缺少 `Certificates` 字段或类型不对返回错误；空数组返回空切片与 nil。
- `AssociateAdditionalCertificatesWithListener` / `DissociateAdditionalCertificatesFromListener`：`ListenerId` + 扁平数组 `Certificates.1.CertificateId`、`Certificates.2.CertificateId`…；`certIdentifiers` 为空时直接返回 nil 不发请求。
- `ssl.go` 的 `sslALB.ListListenerCertificates` 同步改为返回 `[]ListenerCertificate`；`syncALB` 暂时从列表找 `IsDefault` 默认证书进行比较（单目标行为不变）。

- [ ] **Step 1: 写失败测试**

`aliyun_test.go`：
- 更新 `TestListListenerCertificates`：响应示例 `{"Certificates":[{"CertificateId":"111-cn-hangzhou","IsDefault":false},{"CertificateId":"222-cn-hangzhou","IsDefault":true}]}`，断言返回长度 2、第二项 `CertificateID=="222-cn-hangzhou"` 且 `IsDefault==true`。
- 将 `TestListListenerCertificatesNoDefault` 改为 `TestListListenerCertificatesEmptyAndMalformed`：`{"Certificates":[]}` → 空切片 nil；`{"RequestId":"r"}`（缺少 Certificates）→ 返回错误。
- 新增 `TestAssociateAdditionalCertificates`：调用传入两个证书 ID，断言请求包含 `Action=AssociateAdditionalCertificatesWithListener`、`Version=2020-06-16`、`ListenerId`、`Certificates.1.CertificateId`、`Certificates.2.CertificateId`。
- 新增 `TestDissociateAdditionalCertificates`：同上校验 Action 与参数。
- 新增 `TestAdditionalCertificatesEmptyNoRequest`：空切片调用两种方法均返回 nil 且 capture server 未收到请求（使用 `atomic.Int32` 计数）。

`ssl_test.go`：`fakeALB` 的 `ListListenerCertificates` 签名改为返回 `[]ListenerCertificate`（由现有 `current` 字段构造一项 `{CertificateID: f.current, IsDefault: true}`，其余测试断言不变）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestListListenerCertificates|TestAssociateAdditionalCertificates|TestDissociateAdditionalCertificates|TestAdditionalCertificatesEmptyNoRequest|TestEnsure' -v`
Expected: FAIL（新方法/签名未定义或类型不匹配）。

- [ ] **Step 3: 实现修改**

按 Interfaces 实现 `aliyun.go`（复用 `callRPC`；错误信息包含 Action）；调整 `ssl.go`/`ssl_test.go` 接口。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w aliyun.go aliyun_test.go ssl.go ssl_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add aliyun.go aliyun_test.go ssl.go ssl_test.go
git commit -m "feat: add ALB additional certificate API support"
```

---

### Task 3: TOML 配置解析与校验

**Files:**
- Create: `config.go`, `config_test.go`
- Modify: `go.mod`, `go.sum`

**Interfaces:**
- Produces（`config.go`）：
  ```go
  type SSLCertTarget struct {
      Name    string
      Domains []string
      DNSZone string
      Default bool
  }
  type AppSSLConfig struct {
      Email         string
      Region        string
      ACMEDirectory string
      ALBListenerID string
      Certificates  []SSLCertTarget
  }
  func loadConfigFile(path string) (AppSSLConfig, error)
  func legacyConfig(domain, email, listenerID, region, acmeDirectory string) (AppSSLConfig, error)
  func normalizeCertDomain(raw string) (string, error)
  func validateCertTargets(targets []SSLCertTarget, listenerID string) error
  ```
- TOML 结构（unexported）：`[acme] email/directory/region`、`[alb] listener_id`、`[[certificates]] name/domains/zone/default`。
- 默认 `Region="cn-hangzhou"`（`[acme].region` 为空时）；所有字符串去首尾空白。
- `legacyConfig`：调用现有 `normalizeDomain(domain)`、目标 `{Name:"default", Domains: sslDomains(domain), DNSZone: domain, Default: true}`，再调用 `validateCertTargets`。
- `normalizeCertDomain(raw)`：去空白、转小写、去末尾点；`*.` 通配符只允许最左标签且点后至少两级；普通域名允许子域；拒绝协议/路径/空白/空标签/IP（`net.ParseIP`）/超 253 字符/非最左 `*`/单标签。

- [ ] **Step 1: 添加依赖并确认 Go 版本约束**

Run: `go get github.com/BurntSushi/toml@latest && Get-Content go.mod && go doc github.com/BurntSushi/toml.DecodeFile`
Expected: `go.mod` 保持 `go 1.24.0`；若最新版要求更高 Go 版本，改用兼容 Go 1.24 的最近版本（如 v1.5.0）并在 ledger 记录 ruling。

- [ ] **Step 2: 写失败测试（`config_test.go`）**

用 `t.TempDir()` 写 TOML 文件并调用 `loadConfigFile`：
- `TestLoadConfigFileWildcard`：完整泛域名配置（`email`、`region="cn-hangzhou"`、`directory=""`、`listener_id="lsn-test"`、一个 `certificates` `name="wildcard"`、`domains=["guizhouxinfu.com","*.guizhouxinfu.com"]`、`zone="guizhouxinfu.com"`、`default=true`）→ 字段与域名列表一致。
- `TestLoadConfigFileSharedAndSeparate`：
  - 共享模式：一个目标 `domains=["guizhouxinfu.com","www.guizhouxinfu.com","api.guizhouxinfu.com"]`，`zone="guizhouxinfu.com"`，`default=true` → 3 个域名。
  - 独立模式：两个目标（`website` 默认 + `api` 非默认），`api` 域名 `api.guizhouxinfu.com` `zone="guizhouxinfu.com"` → 2 个目标且默认标记正确。
  - 省略 `acme.region` 时默认 `cn-hangzhou`；省略 `listener_id` 时不强制 default 数量（`default=false` 也接受）。
- `TestLoadConfigFileInvalid` 表驱动（写临时 TOML，断言 `loadConfigFile` 返回错误）：无 `[[certificates]]`；缺少 `name`/`domains`/`zone`；重复 `name`；重复域名（跨目标）；`domains` 为空或 >100 个；非法 name（含空格/点/超 32）；通配符 `*.*.guizhouxinfu.com`、`api.*.guizhouxinfu.com`、`*`；域名不在 zone 内（`example.com`）；IP 域名；超 253 字符；配置 listener 时 0 个 default 或 2 个 default。
- `TestNormalizeCertDomain`：`" API.GuiZhouXinFu.com. "` → `"api.guizhouxinfu.com"`；`"*.guizhouxinfu.com"` 合法；`"www.guizhouxinfu.com"` 合法；拒绝 `"1.2.3.4"`、`"*.com"`、`"a.*.com"`、`"https://guizhouxinfu.com"`。
- `TestLegacyConfig`：`"guizhouxinfu.com"` → 单目标 `Name="default"`、`Domains=["guizhouxinfu.com","www.guizhouxinfu.com"]`、`DNSZone="guizhouxinfu.com"`、`Default=true`、默认 region；非法域名返回错误。

- [ ] **Step 3: 运行测试确认失败**

Run: `go test ./... -run 'TestLoadConfigFile|TestNormalizeCertDomain|TestLegacyConfig' -v`
Expected: FAIL（函数/类型未定义）。

- [ ] **Step 4: 实现 `config.go`**

使用 `toml.DecodeFile(path, &fileConfig)`；转换并按上述规则校验（validator 返回首个清晰中文错误）；错误信息包含配置路径或目标名/域名，便于排查。

- [ ] **Step 5: 运行测试确认通过**

Run: `gofmt -w config.go config_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 6: 提交**

```bash
git add config.go config_test.go go.mod go.sum
git commit -m "feat: add TOML multi-certificate config loading and validation"
```

---

### Task 4: 多证书状态机与 ALB 默认/扩展证书同步

**Files:**
- Modify: `ssl.go`, `ssl_test.go`, `config.go`, `main.go`（仅保持编译的最小改动）

**Interfaces:**
- `config.go` 增加：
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
  func (c AppSSLConfig) toSSLConfig(dataDir, version string) SSLConfig
  ```
  （原 `ssl.go` 中的单目标 `SSLConfig` 删除。）
- `ssl.go`：
  ```go
  type sslCertState struct {
      Domains                []string  `json:"domains"`
      CertIdentifier         string    `json:"cert_identifier"`
      PreviousCertIdentifier string    `json:"previous_cert_identifier,omitempty"`
      NotAfter               time.Time `json:"not_after"`
      IssuedAt               time.Time `json:"issued_at"`
  }
  type sslStateFile struct {
      Version      int                    `json:"version"`
      Certificates map[string]sslCertState `json:"certificates"`
  }
  type sslALB interface {
      ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error)
      UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error
      AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error
      DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error
  }
  func loadSSLState(path string) (*sslStateFile, error)
  func saveSSLState(path string, st sslStateFile) error
  func (m *sslManager) ensure(ctx context.Context) error
  ```
- 行为约定：
  - `loadSSLState`：文件不存在返回 `(nil,nil)`；JSON 非法返回错误；`Version != 2` 或 `Certificates == nil`（旧 v1 格式）返回 `(nil,nil)`（按无状态处理）；`saveSSLState` 写 `version=2` 并保证 `Certificates` map 非 nil、0600 原子写入。
  - `ensure`：按“默认目标优先、其余保持配置顺序”遍历；每个目标独立执行，错误用 `errors.Join` 返回但不中断其他目标；每个失败目标用 `m.log.Error("SSL 证书处理失败", "certificate", name, "err", err)` 记录。
  - `ensureTarget`：状态有效（`Domains` 与 `target.Domains` 完全一致、`CertIdentifier` 非空、`NotAfter > now+renewBefore`）时调用 `syncTarget(ctx, target, state, certID, previousCertIdentifier)`，成功后如 `PreviousCertIdentifier` 非空则清空并再次保存状态；否则调用 `issuer.Issue(ctx, target.DNSZone, target.Domains)` → CAS 上传（名称 `<target.Name>-<UTC 20060102T150405Z>`）→ 写入状态（非默认目标把旧 `CertIdentifier` 存入 `PreviousCertIdentifier`）并立即保存 → 日志 `SSL 证书已更新`（含 `certificate`、`cert_identifier`、`not_after`）→ `syncTarget`；同步成功后清理 `PreviousCertIdentifier` 并保存。
  - `syncTarget(ctx, target, state, certID, previousID)`：
    - 未配置 `ALBListenerID` 直接返回 nil；
    - 查询监听全部证书，得到 `bound` 集合与 `defaultID`（空列表合法，不 panic）；
    - `target.Default`：默认证书不等于 `certID` 时调用 `UpdateListenerAttribute` 并记录 `ALB 监听默认证书已同步`；
    - 非默认：`bound[certID]` 为 false 时先调用 `AssociateAdditionalCertificatesWithListener` 并记录 `ALB 监听扩展证书已绑定`；绑定成功后再判断 `previousID`：非空、不同于 `certID`、不等于 `defaultID`、在 `bound` 中且未被 `state.Certificates` 中其他目标作为 `CertIdentifier` 使用时，才调用 `DissociateAdditionalCertificatesFromListener` 并记录 `ALB 监听旧扩展证书已解绑`；
    - 任何关联/解绑/查询错误用中文包装返回（如 `查询 ALB 监听证书: %w`、`绑定 ALB 扩展证书 %s: %w`、`解绑 ALB 旧扩展证书 %s: %w`）。
  - `main.go` 最小适配：保持旧 `-ssl-domain` 行为，但构造 `SSLConfig{Certificates: []SSLCertTarget{{Name: "default", Domains: sslDomains(domain), DNSZone: domain, Default: true}}, ...}`（Task 5 再切换为配置文件加载）。

- [ ] **Step 1: 重写/新增 `ssl_test.go` 失败测试**

改造 `fakeIssuer`/`fakeCertStore`/`fakeALB`：`fakeALB` 维护 `certificates []ListenerCertificate`（含默认标记）、`calls []string` 记录调用顺序（如 `update:<id>`、`associate:<id>`、`dissociate:<id>`）、`associateErr`/`dissociateErr`/`listErr`/`updateErr`，并支持按顺序返回新证书 ID（`fakeCertStore.certIDs []string` 队列）。保留/改写原有单目标测试为 v2 状态格式，并新增：
- `TestEnsureNoopWhenValid`：单目标默认证书状态有效且 ALB 默认证书一致 → issuer/upload/update/associate/dissociate 均 0 次。
- `TestEnsureRenewsWhenNearingExpiry`：默认目标状态剩余 10 天 → 签发（传入 `DNSZone`）、上传、保存状态、`UpdateListenerAttribute(newID)`；状态 v2 的 `version=2`、`domains`、`cert_identifier`、`not_after` 正确。
- `TestEnsureFirstIssueWithoutListener`：`ALBListenerID=""` → 只签发上传并保存状态，ALB 无调用。
- `TestEnsureCorruptStateReissues` + `TestEnsureOldV1StateTreatedAsNoState`：损坏 JSON / 旧 v1 单证书状态（`{"domain":"guizhouxinfu.com","cert_identifier":"111-cn-hangzhou","not_after":"..."}`）→ 重新签发并写入 v2 状态。
- `TestEnsureDomainMismatchReissues`：状态 domains 与配置不一致 → 重新签发。
- `TestEnsureSyncsDefaultWhenCertMismatch`：合法状态但 ALB 默认证书为旧 ID → issuer 0 次，`update` 调用 1 次。
- `TestEnsureIssuerFailureKeepsState`：默认目标剩余 10 天但 issuer 报错 → 返回错误、旧状态文件字节不变、ALB 无 update。
- `TestEnsureUploadFailureKeepsState`：issuer 成功但 CAS 上传失败 → 旧状态不变、ALB 无 update。
- `TestEnsurePersistsStateWhenALBUpdateFails`：默认目标无状态、ALB `UpdateListenerAttribute` 失败 → 返回错误但状态已保存新证书 ID；下一轮 `ensure` 仅重试 update（issuer/upload 仍各 1 次）。
- `TestEnsureMultipleTargetsIndependent`：两个目标（默认 `website` + 非默认 `api`）；第一个 issuer 失败、第二个成功 → `ensure` 返回错误但第二个上传、保存状态并绑定扩展证书。
- `TestEnsureDefaultAndAdditionalSyncOrder`：两个目标都需新签发 → 调用顺序中默认证书 `update:<webID>` 必须早于 `associate:<apiID>`；最终 ALB 默认证书为 webID、绑定集合包含 apiID。
- `TestAdditionalCertRenewalAssociatesBeforeDissociates`：`api` 状态有效但临近过期，旧状态 `cert_identifier="api-old"`，ALB 已绑定默认 `web` + 扩展 `api-old`；新证书 `api-new` → 调用顺序含 `associate:api-new` 且早于 `dissociate:api-old`；状态保存 `cert_identifier=api-new` 且 `previous_cert_identifier` 清空。
- `TestAdditionalCertAssociateFailureRetriesCleanup`：`api` 续期时 ALB `AssociateAdditionalCertificatesWithListener` 返回错误 → `ensure` 返回错误、状态已保存 `cert_identifier=api-new` 且 `previous_cert_identifier=api-old`、未调用 dissociate；清除错误后再 `ensure`（issuer 不应再调用）→ 依次 associate api-new、dissociate api-old，状态 `previous_cert_identifier` 清空。
- `TestAdditionalCertNeverDissociatesProtected`：`api` 旧证书 ID 等于默认证书 ID（或另一目标当前证书 ID）→ 只 associate 新证书、不调用 dissociate 该受保护 ID。
- `TestAdditionalCertAssociateWhenNotBound`：扩展目标状态有效但监听未绑定该证书 → 仅 `associate:<certID>` 1 次，无 issuer/upload/update。
- `TestEnsureSyncsListenerWhenCertMismatch` 同理覆盖默认证书对齐。
- `TestEnsureHandlesEmptyListenerCertificates`：ALB 返回空证书列表（`[]ListenerCertificate{}`）时，默认目标调用 `UpdateListenerAttribute`、扩展目标调用 `AssociateAdditionalCertificatesWithListener`，不 panic。
- `TestRunStopsOnContextCancel` 保留（adapter v2 状态）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestEnsure|TestRunStops|TestSSLState' -v`
Expected: FAIL（类型/状态格式/方法未定义）。

- [ ] **Step 3: 实现 `ssl.go` / `config.go` / `main.go` 适配**

按 Interfaces 与行为约定实现；`sslDomains`/`normalizeDomain` 保留供旧参数模式使用；`statePath`/`saveSSLState` 原子写入逻辑复用。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w ssl.go ssl_test.go config.go main.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add ssl.go ssl_test.go config.go main.go
git commit -m "feat: support multiple certificate targets and ALB SNI certificates"
```

---

### Task 5: 配置加载接入、README 与构建

**Files:**
- Modify: `config.go`, `config_test.go`, `main.go`, `README.md`, `dist/`

**Interfaces:**
- Produces（`config.go`）：
  ```go
  type SSLStartupOptions struct {
      ExplicitConfigPath string
      ExecutablePath     string
      LegacyDomain       string
      Email              string
      ListenerID         string
      Region             string
      ACMEDirectory      string
      DataDir            string
      Version            string
  }
  func resolveSSLConfig(opts SSLStartupOptions) (cfg SSLConfig, source string, err error)
  ```
  解析优先级：
  1. `ExplicitConfigPath` 非空：必须存在并解析成功，否则返回错误；`source="config"`；
  2. 否则若 `ExecutablePath` 非空且 `<exeDir>/config.toml` 存在：解析，`source="config"`；
  3. 否则 `LegacyDomain` 非空：`legacyConfig(...).toSSLConfig(...)`，`source="legacy"`；
  4. 否则返回零值 `SSLConfig{}, "", nil`（禁用自动 SSL）。
  `DataDir`/`Version` 填入返回的 `SSLConfig`；TOML 配置的 `Email/Region/ACMEDirectory/ALBListenerID` 来自文件，`LegacyDomain` 模式下来自 opts 的对应字段（Region 为空默认 `cn-hangzhou`）。

- [ ] **Step 1: 写失败测试（`config_test.go`）**

- `TestResolveSSLConfigConfigWinsOverLegacy`：可执行文件目录放 `config.toml`（一个目标 `website`，`default=true`，`listener_id` 有值）且同时传 `LegacyDomain="guizhouxinfu.com"` → 返回配置来自 `config.toml`，`source=="config"`，目标为配置中的域名，`DataDir`/`Version` 已填入。
- `TestResolveSSLConfigExplicitPath`：`ExplicitConfigPath` 指向 temp 配置（泛域名）→ 使用该路径；`ExplicitConfigPath` 指向不存在文件 → 返回错误。
- `TestResolveSSLConfigLegacyFallback`：可执行文件目录无 `config.toml`，`LegacyDomain="guizhouxinfu.com"`、`Email`/`ListenerID`/`Region` 传入 → `source=="legacy"`，单目标 `default=true`、域名含 `www`。
- `TestResolveSSLConfigDisabled`：无显式路径、无 config.toml、无 LegacyDomain → 零值配置、`source==""`、`err==nil`。
- `TestResolveSSLConfigInvalidFileError`：temp `config.toml` 无 `[[certificates]]` → 返回错误（不 panic）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestResolveSSLConfig' -v`
Expected: FAIL（`resolveSSLConfig`、`SSLStartupOptions` 未定义）。

- [ ] **Step 3: 实现 `config.go` 与 `main.go`**

`main.go`：
- 新增 flag `configPath = flag.String("config", envOr("XF_CONFIG", ""), "应用配置文件路径（默认读取可执行文件同目录 config.toml）")`。
- 保留旧 SSL flags 作为回退；用 `os.Executable()` 取可执行路径；调用 `resolveSSLConfig`。
- 若 `err != nil`：`logger.Error("加载 SSL 配置失败，跳过自动 SSL", "err", err)`，不退出，`sslMgr` 保持 nil。
- 若 `source == "config"` 且 `*sslDomain != ""`：记录 Warn 提示忽略旧 `-ssl-domain` 参数。
- 若返回配置包含 `Certificates` 非空：读取 AK/SK；缺失时 `logger.Error("自动 SSL 需要 ALIBABA_CLOUD_ACCESS_KEY_ID 和 ALIBABA_CLOUD_ACCESS_KEY_SECRET")` 并跳过自动 SSL（不退出）；否则创建 `AliyunClient(ak, sk, cfg.Region)`、`newACMEIssuer(ACMEConfig{DirectoryURL: cfg.ACMEDirectory, Email: cfg.Email, DataDir: *dataDir, UserAgent: "xinfu-site/" + version}, client, logger)`、`newSSLManager(cfg, logger, issuer, client, client)` 并启动协程。
- 启动日志可增加自动 SSL 状态（如 `"auto_ssl_certs", len(cfg.Certificates)`）便于观察。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w config.go config_test.go main.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 更新 `README.md`**

- 配置项表格新增 `-config` / `XF_CONFIG`；说明旧 `-ssl-domain`/`-ssl-email`/`-alb-listener-id`/`-ssl-region`/`-ssl-acme-directory` 仅作为无 `config.toml` 时的兼容回退。
- 重写自动 SSL 章节：`config.toml` 位置（二进制同目录，不放 `/etc`）、完整字段表、三种模式示例（共享证书、独立证书 `default=true/false`、泛域名 `["主域","*.主域"]` 且说明 `*.` 不含主域）、任意域名数量、每证书单一 `zone`。
- 说明 ALB 默认证书与扩展（SNI）证书自动维护、先关联后解绑、`previous_cert_identifier` 重试机制、状态 v2 格式与旧格式重签。
- RAM 权限动作清单加入 `alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`；说明 ALB 动作资源为 `*` 的原因（资源级授权导致 403）。
- 凭证环境文件示例路径改为 `<二进制目录>/aliyun.env`（0600），systemd 示例使用该路径；正文提到 `/etc/xinfu-site/aliyun.env` 的地方同步更新。
- 目录结构加入 `config.go` / `config_test.go`；构建示例版本改为 `1.1.0`。
- 执行：
  Run: `go fmt ./... && go vet ./... && go test ./... -count=1 && .\build.ps1 -Version 1.1.0`
  Expected: 测试全部 PASS，三平台构建成功。

- [ ] **Step 6: 提交**

```bash
git add config.go config_test.go main.go README.md dist/
git commit -m "feat: load config.toml from binary directory (v1.1.0)"
```

---

### Task 6: 阿里云部署与泛域名证书验证

**Files:**
- 服务器：`/mnt/app/website/config.toml`、`/mnt/app/website/aliyun.env`、`/mnt/app/website/xinfu-site`、`/mnt/app/website/data/ssl-state.json`、`/etc/systemd/system/xinfu-site.service`
- 云端：RAM 策略 `xinfu-website-ssl`（新版本）、ALB 默认证书

**工具约定：** 阿里云接口使用 `xinfu-aliyun` MCP 的 `AlibabaCloud___CallCLI`/`RunScript`；SSH 使用连接 `c-99c959768e5c`。不把 AK Secret 打印到最终回复。

- [ ] **Step 1: 更新 RAM 策略**

- 当前策略 `xinfu-website-ssl` 的 Statement 3 动作列表增加 `alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`（Resource 保持 `*`）；调用 `CreatePolicyVersion --SetAsDefault true`。
- 等待约 10 秒让 RAM 生效；确认新版本为默认版本。

- [ ] **Step 2: 写入 `config.toml` 并迁移凭证环境文件**

- 在服务器创建 `/mnt/app/website/config.toml`（0644 root:root）：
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
- 迁移凭证：`cp /etc/xinfu-site/aliyun.env /mnt/app/website/aliyun.env && chmod 600 /mnt/app/website/aliyun.env && chown root:root /mnt/app/website/aliyun.env`（不 `cat` 内容到日志）。
- 更新 `/etc/systemd/system/xinfu-site.service`：
  - `EnvironmentFile=/mnt/app/website/aliyun.env`
  - `ExecStart=/mnt/app/website/xinfu-site -addr 0.0.0.0:8080 -data /mnt/app/website/data -trust-proxy -base-url https://guizhouxinfu.com`（移除 `-ssl-domain`、`-ssl-region`、`-alb-listener-id`）
- `systemctl daemon-reload`（暂不重启，先完成 Step 3）。

- [ ] **Step 3: Staging 验证泛域名签发（新二进制）**

- 上传 `dist/xinfu-site-linux-amd64` → `/mnt/app/website/xinfu-site.new`，`chmod +x`。
- 创建临时配置 `/tmp/xinfu-wildcard-staging/config.toml`：
  ```toml
  [acme]
  directory = "https://acme-staging-v02.api.letsencrypt.org/directory"
  region = "cn-hangzhou"

  [[certificates]]
  name = "wildcard-staging"
  domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
  zone = "guizhouxinfu.com"
  default = true
  ```
- 在 ECS 上 `set -a; . /mnt/app/website/aliyun.env; set +a` 后后台启动：
  `/mnt/app/website/xinfu-site.new -addr 127.0.0.1:18085 -data /tmp/xinfu-wildcard-staging -config /tmp/xinfu-wildcard-staging/config.toml > /tmp/xinfu-wildcard-staging.log 2>&1 &`
  等待 `/tmp/xinfu-wildcard-staging/ssl-state.json` 出现（最多 120 秒）；预期日志 `SSL 证书已更新`、`certificate=wildcard-staging`，状态 `version=2` 且 `certificates["wildcard-staging"].cert_identifier` 有值。
- 通过 MCP 查询 Alidns `DescribeDomainRecords` 确认无 `_acme-challenge` TXT 残留；从状态读取 staging 证书 ID 并调用 CAS `DeleteUserCertificate` 删除；清理临时进程与 `/tmp/xinfu-wildcard-staging*`。

- [ ] **Step 4: 生产部署泛域名证书**

- `mv /mnt/app/website/xinfu-site.new /mnt/app/website/xinfu-site`；`systemctl restart xinfu-site`。
- 等待日志出现 `SSL 证书已更新`（`certificate=wildcard`，域名含 `guizhouxinfu.com` 与 `*.guizhouxinfu.com`）；读取 `/mnt/app/website/data/ssl-state.json` 记录新 `cert_identifier`。
- 确认服务 `active`、`/api/healthz` 返回 `version:1.1.0`；确认 status/权限：`config.toml` 0644、`aliyun.env` 0600、`data` 700、`ssl-state.json`/`acme-account.key` 0600。
- 确认新服务使用新环境文件正常后，删除旧 `/etc/xinfu-site/aliyun.env` 与空目录 `/etc/xinfu-site`。

- [ ] **Step 5: 端到端验证**

- 通过 MCP 调用 ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse`，确认默认证书等于状态文件中的新 `cert_identifier`。
- 在 ECS 用 `openssl s_client` 分别以 `-servername guizhouxinfu.com` 和 `-servername api.guizhouxinfu.com` 连接 ALB 公网 IP `47.110.128.166:443`，确认两者均返回该泛域名证书，SAN 含 `DNS:guizhouxinfu.com, DNS:*.guizhouxinfu.com`，签发者 Let's Encrypt。
- 本地验证：
  - `curl -sS -o /dev/null -w '%{http_code} %{redirect_url}\n' http://guizhouxinfu.com/` → `301 https://guizhouxinfu.com/`
  - `https://guizhouxinfu.com/api/healthz` → 200 且 `"version":"1.1.0"`
  - `https://www.guizhouxinfu.com/` → 200 且页面含 `黔ICP备2026025921号-1`
- 通过 MCP 查询 `DescribeDomainRecords` 确认只有 `@`、`www` 两条 CNAME，无 `_acme-challenge` TXT 残留。
- 确认 `http://120.26.185.7:8080` 仍公网不可达。

- [ ] **Step 6: 更新 README 验证记录并提交**

- 在 `README.md` 第 10 节把部署验证版本更新为 `v1.1.0`，补充泛域名证书 SAN、`api.guizhouxinfu.com` TLS 握手验证、`config.toml` 多证书配置说明。
- 提交并推送：
  ```bash
  git add README.md dist/
  git commit -m "docs: record multi-cert wildcard deployment verification"
  git push origin HEAD
  ```

---

## Self-Review 记录

- **Spec coverage:** 配置路径/TOML（Task 3/5）、三种证书模式与校验（Task 3）、任意域名数量（Task 3）、ACME 通配符与多 TXT（Task 1）、ALB 默认/扩展证书与重试（Task 2/4）、状态 v2 与 `previous_cert_identifier`（Task 4）、凭证迁移与 RAM 权限（Task 6）、测试与文档（全部）均有任务覆盖。
- **Step scan:** 每步包含文件、签名或断言；实现步骤给出行为约定而非完整函数体。
- **Type consistency:** `SSLCertTarget`、`AppSSLConfig`、`SSLConfig`、`SSLStartupOptions`、`sslStateFile`、`sslCertState`、`ListenerCertificate`、`sslALB`、`certificateIssuer` 在各任务接口中一致。
- **Review Focus:** 五条均已映射到任务测试：非法配置（Task 3/5）、通配符同 RR 多 TXT（Task 1）、扩展证书重试与保护（Task 4）、多目标隔离与状态先保存（Task 4）、配置优先级与 ALB 空/缺失字段（Task 5、Task 2）。
- **Proportion:** 计划描述接口、校验值、测试断言与命令，不粘贴完整实现。
