# 站点域名与证书配置迁移设计（v1.8.0）

日期：2026-12-28
状态：已确认（待实现）

## 1. 背景与目标

当前域名/证书配置分散在两处：

- 应用配置 `config.toml` 的 `[[certificates]]`（证书名、SAN 域名列表、DNS Zone、ALB 默认证书标记）；
- 站点配置 `site.toml` 的 `[site].hosts`（仅 Host 路由用的纯域名列表）。

目标：

- 域名配置不再放在应用 `config.toml`，全部归属站点；
- 每个站点支持一个或多个路由域名、零个或多个证书分组；
- 路由域名与 TLS 证书分组解耦：路由由 `[[site.domains]]` 负责，证书由 `[site.certificates.<name>]` 负责，通过 `certificate` 绑定；
- 支持共享 SAN 证书、多证书（SNI）、通配符等仅用于证书的额外域名、ALB 默认证书标记；
- 生成器把站点路由域名与证书目标写入 `site.json`，运行时 SSL 管理器从所有站点的 `site.json` 汇总证书目标；
- `config.toml` 只保留应用级基础设施配置：`[sites]`、`[acme]`、`[alb]`；
- 不保留旧配置兼容（`[site].hosts`、`config.toml` 的 `[[certificates]]`、`-ssl-domain` 均移除并在使用时明确报错/提示）。

非目标：

- 不实现站点配置热更新时动态重配 SSL 管理器（域名/证书配置变更仍需重启服务生效，与原 `config.toml` 证书配置一致）；
- 不自动清理 CAS 历史证书或已移除证书在 ALB 上的残留绑定；
- 不自动创建 ALB、DNS 解析或账号权限。

## 2. 配置模型

### 2.1 应用配置 `config.toml`

仅保留应用级配置：

```toml
[sites]
root = "sites"

[acme]
# email = "admin@example.com"
# directory = ""
region = "cn-hangzhou"

[alb]
listener_id = "lsn-5rt44j9d9ib4xkqjse"
```

- 允许的顶层字段只有 `sites`、`acme`、`alb`；未知字段报错。
- 出现 `[[certificates]]` 直接报错，提示域名/证书配置已迁移到站点 `site.toml` 的 `[[site.domains]]` 与 `[site.certificates.<name>]`。
- `Config.SSL.Certificates` 不再来自应用配置；证书目标由站点元数据汇总。
- 移除 `-ssl-domain` / `XF_SSL_DOMAIN` 与 `legacyConfig` 单域名回退；其余应用级旧参数（`-ssl-email`、`-alb-listener-id`、`-ssl-region`、`-ssl-acme-directory`）只在没有 `config.toml` 时作为应用级默认值使用。

### 2.2 站点配置 `site.toml`

示例（馨抚站点）：

```toml
[site]
id = "guizhouxinfu"
base_url = "https://guizhouxinfu.com"
default = true

[[site.domains]]
host = "guizhouxinfu.com"
certificate = "website"

[[site.domains]]
host = "www.guizhouxinfu.com"
certificate = "website"

[site.certificates.website]
zone = "guizhouxinfu.com"
extra_domains = ["*.guizhouxinfu.com"]
alb_default = true
```

字段说明：

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `site.id` | 是 | 站点 ID，规则不变 |
| `site.base_url` | 是 | 对外基础 URL，规则不变；其主机名必须是本站点 `domains` 之一 |
| `site.default` | 否 | 未知 Host 的兜底站点，语义不变 |
| `site.domains` | 是 | 路由域名数组（表数组），至少 1 项 |
| `site.domains[].host` | 是 | 可路由的精确域名（不允许通配符、协议、端口、路径、IP） |
| `site.domains[].certificate` | 否 | 关联的证书分组名；省略表示不参与自动证书申请（仍可被同站点通配符证书覆盖） |
| `site.certificates` | 否 | 证书分组表，key 为分组名 |
| `site.certificates.<name>.zone` | 是 | 该组所有域名所属的阿里云 DNS Zone（精确域名，不允许通配符） |
| `site.certificates.<name>.extra_domains` | 否 | 仅加入证书 SAN、不参与路由的额外域名（如 `*.guizhouxinfu.com`）；非空字符串数组 |
| `site.certificates.<name>.alb_default` | 否 | 是否为 ALB 443 监听默认证书，默认 `false` |

说明：

- 证书分组名匹配 `^[a-z][a-z0-9_-]{0,31}$`；同一站点内唯一（TOML 表 key 天然唯一）。
- 存在 `[site].hosts` 时报错并提示改用 `[[site.domains]]`。
- 保留原有约束：`[[pages]]` 与顶层内容数据仍在 `site.toml` 中拒绝并提示放到 JS 模块。
- 不再支持旧的 `[site].hosts` 字符串数组。

### 2.3 校验规则

站点生成器校验（失败非零退出、不产出半成品）：

1. `site.domains` 必须是非空表数组；每项只允许 `host`、`certificate`；`host` 必填。
2. `host` 去空格、转小写、去末尾 `.`，必须是合法精确域名（无通配符、协议、端口、路径、IP、重复）；同一站点内不得重复。
3. `base_url` 合法性沿用现有规则，且其 hostname 必须等于某个 `site.domains[].host`（按规范化后比较）。
4. `certificate` 若填写，必须引用已定义的 `site.certificates.<name>`。
5. 每个证书分组必须至少被一个 `site.domains[].certificate` 引用（避免存在不服务任何站点域名的孤立证书）。
6. 证书分组的最终 SAN 列表 = 所有绑定到该组的 `site.domains[].host`（按 `site.domains` 声明顺序）+ `extra_domains`（按声明顺序）。
7. `extra_domains` 每项按证书域名规则规范化（支持最左标签 `*.` 通配符）；不能与已绑定 host 或同组内其他域名重复；证书最终 SAN 总数 1–100。
8. 每个 SAN 域名必须等于 `zone` 或以 `.`+`zone` 结尾。
9. 同一站点内，一个域名不能同时出现在多个证书分组的 SAN 中。
10. 每个站点最多一个证书分组设置 `alb_default = true`。

应用/运行时汇总校验（启动时）：

1. 读取所有站点目录的 `site.json`，汇总 `certificates`；任一站点证书元数据非法、域名跨站点重复或证书标识冲突时返回错误。
2. 全局最多一个 `alb_default = true`；若配置了 `alb.listener_id` 且存在至少一个证书目标，则必须有且仅有一个 `alb_default = true`。
3. 没有任何证书目标时自动 SSL 关闭。

### 2.4 生成产物 `site.json`

生成器从 `site.toml` 派生并写入：

```json
{
  "id": "guizhouxinfu",
  "hosts": ["guizhouxinfu.com", "www.guizhouxinfu.com"],
  "base_url": "https://guizhouxinfu.com",
  "default": true,
  "asset_version": "…",
  "databases": { "main": { "…": "…" } },
  "certificates": [
    {
      "name": "website",
      "zone": "guizhouxinfu.com",
      "domains": ["guizhouxinfu.com", "www.guizhouxinfu.com", "*.guizhouxinfu.com"],
      "alb_default": true
    }
  ]
}
```

- `hosts` 来自 `site.domains[].host`，供运行时 Host 路由与 registry 校验（仍拒绝通配符）。
- `certificates` 是生成器已展开、规范化并校验后的最终证书目标；未配置证书时省略该字段。
- 不写 `extra_domains`、不写绑定关系（运行时只需要最终 SAN 列表）。
- `site.json` 仍不对外提供静态访问，也不包含任何凭据。

## 3. 运行时与 SSL 聚合

### 3.1 启动流程

1. 解析站点根目录（`-sites-dir` / `[sites].root` / 默认）。
2. 读取应用配置（`[acme]`、`[alb]`、`[sites]`）或旧应用级命令行默认值。
3. 扫描 `<sites-root>/*/site.json`，解析并校验各站点的 `certificates`，展开为 `[]SSLCertTarget`。
4. 组装 `SSLConfig`（应用级 ACME/ALB/DataDir/Version + 站点证书目标）。
5. 加载失败时记录 `ERROR` 并跳过自动 SSL，HTTP 站点服务继续运行（与现行为一致）。
6. 存在证书目标且提供阿里云 AK/SK 时启动 `sslManager`。

`siteRegistry` 仍独立读取 `site.json` 负责 Host 路由与 JS runtime；SSL 聚合不依赖 `siteRegistry` 内部状态。域名/证书配置修改后需重启进程生效。

### 3.2 证书目标与状态

`SSLCertTarget` 增加站点归属：

```go
type SSLCertTarget struct {
    SiteID  string
    Name    string
    Domains []string
    DNSZone string
    Default bool
}
```

- 证书状态 key 与日志标识：`<siteID>/<certName>`（如 `guizhouxinfu/website`）。
- CAS 上传证书名前缀：`<siteID>-<certName>-<UTC时间>`（避免 `/` 与跨站点重名）。
- `ssl-state.json` 仍为 v2 结构，`certificates` map 的 key 使用新的复合标识；旧 key（如 `website`）不再匹配，会触发重新签发（不保留兼容）。
- 其余证书生命周期、ALB 默认/扩展证书同步、续期与失败重试逻辑保持不变。

### 3.3 运行时元数据

`SiteRuntimeMeta` 增加：

```go
type SiteCertificateMeta struct {
    Name       string   `json:"name"`
    Zone       string   `json:"zone"`
    Domains    []string `json:"domains"`
    ALBDefault bool     `json:"alb_default,omitempty"`
}

type SiteRuntimeMeta struct {
    // ... 现有字段
    Certificates []SiteCertificateMeta `json:"certificates,omitempty"`
}
```

`siteRegistry` 的 runtime 复用判断不需要比较证书配置（证书不参与 JS runtime），仅由启动时的 SSL 聚合读取。

## 4. 代码改动范围

- `sitegen.go`：移除 `SiteMeta.Hosts` 的源解析，新增 `[[site.domains]]` 与 `[site.certificates.<name>]` 解析/校验；生成 `site.json` 的 `hosts` 与 `certificates`。
- `config.go`：移除 `[[certificates]]` 解析与 `certFileConfig`，改为拒绝并提示；移除 `-ssl-domain`/`legacyConfig`；提供从站点元数据汇总证书目标的解析与校验；`SSLConfig` 证书目标由站点聚合填充。
- `main.go`：调整启动顺序，先解析站点根目录、应用级 SSL 配置，再加载站点证书目标；移除 `-ssl-domain` 参数。
- `ssl.go`：`SSLCertTarget` 增加 `SiteID`，状态 key/CAS 名/日志使用复合标识；其余逻辑保持。
- `sites/guizhouxinfu/site.toml`：迁移为 `[[site.domains]]` + `[site.certificates.website]`。
- 测试文件：`sitegen_test.go`、`config_test.go`、`ssl_test.go`、`xinfu_test.go`、`server_test.go` 及新增站点证书聚合测试。
- `README.md`、`build.ps1`：配置说明、目录/数据流、自动 SSL 章节、部署验证记录与版本 `1.8.0`。

## 5. 测试要求

- 站点生成器：
  - 单/多域名、无证书站点、多证书分组、通配符 `extra_domains`、`alb_default`、`certificate` 绑定顺序生成正确 `site.json`；
  - 拒绝旧 `[site].hosts` 并提示迁移；拒绝空 `domains`、非法/重复/通配符 host、`base_url` 主机不在域名列表；
  - 拒绝未定义证书引用、孤立证书分组的场景（无绑定）、重复域名（绑定域名与 extra/跨组）、非法证书名/zone/extra_domains、域名超出 zone、SAN 超过 100、单站点多个 `alb_default`、未知字段；
  - Xinfu 生成产物 `hosts`、`certificates` 正确且仍无 `data`、无 DSN。
- 配置/启动：
  - `config.toml` 仅 `[sites]/[acme]/[alb]` 解析成功；出现 `[[certificates]]` 报错并含迁移提示；`[acme]/[alb]` 未知字段仍报错；
  - 站点证书聚合：多站点汇总、复合标识与 CAS 前缀、跨站点重复域名/重复证书名冲突、全局无默认/多默认、配置 listener 时恰好一个默认、无证书时 SSL 禁用、无效站点证书元数据报错；
  - `-ssl-domain` 已移除（flag 不存在/不再生效），其余应用级参数 fallback 行为测试。
- SSL：
  - 现有续期/ALB 默认与扩展证书/状态读写测试全部通过；目标使用新复合 key 后状态匹配/续期/同步逻辑正确。
- 回归：
  - `go test ./... -count=1`、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.8.0`；
  - 本地冒烟：页面/404、`/api/healthz` 1.8.0、联系表单 SQLite 写入、`/site.json` 与 `/lib/site-data.js` 404。

## 6. 文档、构建与部署验证

- 更新 `README.md`：应用配置与站点配置示例、站点域名/证书字段与校验规则、自动 SSL 聚合与复合状态 key、`site.json` 字段、目录结构、旧配置迁移说明、测试/验证记录。
- 版本升级为 `1.8.0`（`build.ps1` 默认版本与 README 示例同步）。
- 部署 ECS（SSH `c-99c959768e5c`，`/mnt/app/website`，systemd `xinfu-site`）：
  - 备份并更新 `/mnt/app/website/config.toml`（移除 `[[certificates]]`，保留 `[sites]/[acme]/[alb]`）；
  - 构建并上传新二进制与站点包，更新 `sites/guizhouxinfu/`（含新 `site.toml` 生成的 `site.json`）；
  - 迁移或重新签发证书并验证 ALB 默认证书仍为 `29367949-cn-hangzhou` / 关联有效；保留 `aliyun.env`、`data/`（含 `contact.db` 与 SSL 状态）；
  - 验证 `/api/healthz` 返回 `1.8.0`、6 个页面 200 且包含站点数据、`/nope`/`/site.json`/`/lib/site-data.js` 404、联系表单线上 SQLite 写入、`contact.db` 既有记录保留；
  - 记录最终二进制/站点包 SHA256、服务日志无告警、ALB 证书状态。

## 7. 交付

- 代码与测试通过，构建三平台二进制与 `dist/sites/guizhouxinfu`（`site.json` 含 `hosts` 与 `certificates`，无内容 `data`、无 DSN）。
- README 更新并记录线上验证结果。
- 独立分支审查并修复 Critical/Important 问题。
- 合并 `main`、推送 `origin/main`，清理特性分支。
