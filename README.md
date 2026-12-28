# Tessera

**Tessera** 是一个用 Go 编写的**多站点 Web 托管服务**：单二进制、TOML 驱动，类似 Caddy / Nginx 的站点托管模型，但每个站点额外内嵌一个常驻的服务端 JavaScript 运行时（goja）。

Tessera 本身不是某个官网。它把 `sites/<id>/` 目录作为站点单元：一个进程按请求 `Host` 托管任意多个站点，负责多站点路由、静态文件、反向代理、自动证书、数据库连接与热重载；站点可以用纯静态资源，也可以用 `index.js` 注册动态路由、模板页面、定时任务和业务逻辑。

> 仓库中的 `sites/guizhouxinfu/` 只是一个随仓库提供的完整示例站点（企业官网 + 模板 + SQLite 联系表单 + 自动 SSL 配置占位），用于演示能力，可整体删除或替换成自己的站点。示例说明见 [`sites/guizhouxinfu/README.md`](sites/guizhouxinfu/README.md)。

## 目录

- [1. 特性](#1-特性)
- [2. 快速开始](#2-快速开始)
- [3. 目录结构与运行模型](#3-目录结构与运行模型)
- [4. `site.toml` 站点配置](#4-sitetoml-站点配置)
- [5. 站点运行时](#5-站点运行时indexjs模板数据库与反向代理)
- [6. 自动 SSL 证书](#6-自动-ssl-证书acme--可插拔-dns-provider--部署驱动)
- [7. CLI 与应用配置](#7-cli-与应用配置)
- [8. 构建、部署与运维](#8-构建部署与运维)
- [9. 示例站点](#9-示例站点sitesguizhouxinfu)
- [10. 测试、验证与版本记录](#10-测试验证与版本记录)

## 1. 特性

- **单二进制多站点宿主**：一个进程托管多个独立站点，按请求 `Host` 路由；未知 Host 触发站点目录重扫，新站点默认无需重启即可发现（1 秒节流）。
- **目录即站点**：每个站点一个目录 `sites/<id>/`，`site.toml` 是唯一配置源（不存在 `site.json` 中间产物），运行时直接读取并严格校验。
- **类 Caddy / Nginx 的站点能力**：多站点虚拟主机、静态文件、反向代理、gzip、安全响应头、HTTP→HTTPS 重定向、自动证书签发/部署与 systemd 守护运行。
- **常驻服务端 JS 运行时**：根目录 `index.js` 在站点加载时执行一次，之后请求与定时任务复用同一个 goja runtime 和内存状态；支持 `async`/`await`/Promise、模板渲染 `ctx.render`、`app.every`/`app.cron`。
- **Go 直转反向代理 `app.proxy`**：JS 只做加载期配置，命中后由 Go 直接转发，不进入 goja；支持负载均衡、健康检查、重试、路径/查询/头/Host 改写、TLS/mTLS、WebSocket/SSE、gzip 协调与请求体限制。
- **内置 CommonJS 工具库**：`http`、`hash`、`crypto`、`jwt`、`url`；无需 Node.js/npm，不暴露 `fs`、`process.env`、原始 socket 或 Node 内置模块。
- **多数据库连接与读写分离**：`[databases.<name>]` 直接配置驱动与 DSN（`dsn`/`read_dsns`），GORM 惰性建池；读轮询只读副本并在全部失败时回退主库，写/事务走主库；支持 MySQL、PostgreSQL、SQLite（纯 Go，`CGO_ENABLED=0`）。
- **自动 SSL**：Let's Encrypt ACME DNS-01 签发；证书内联配置 DNS provider（`aliyun`/`dnspod`）与部署驱动（`aliyun-alb`/`local`）；每 12 小时检查一次，到期前 30 天自动续期。
- **密钥全部放 TOML**：DNS/部署凭据与数据库 DSN 直接写入站点 `site.toml`，不使用环境变量；生产真实密钥只保存在服务器站点 `site.toml`（0600），不提交仓库。
- **热重载**：`index.js`、依赖模块、`templates/**`、`site.toml`、`public/**` 变化自动重建 runtime；失败保留旧 runtime、旧代理表和旧连接池。
- **运行时隔离与安全**：每站点独立 goja runtime 与事件循环；静态目录使用 `os.OpenRoot` 防路径穿越/符号链接；`site.toml`、根 `index.js`、`lib/`、`templates/` 等永不静态暴露；可配总超时（`[site] runtime_timeout`，默认 2 秒）；日志不记录请求/响应体、密钥/DSN/SQL 参数。
- **单二进制部署**：`CGO_ENABLED=0` 构建 Windows / Linux amd64 / Linux arm64；无需 Node.js 或外部 Web 服务器（可选前置 Nginx/ALB 终止 TLS）。

## 2. 快速开始

要求 **Go 1.24 及以上**（开发与测试环境 Go 1.27.1，Windows 11）。运行和部署不需要 Node.js。

### 2.1 构建

```powershell
# Windows PowerShell（在仓库根目录执行）
.\build.ps1 -Version 1.10.2
```

脚本使用 `CGO_ENABLED=0`、`-trimpath`、`-s -w` 构建三平台二进制并生成所有含 `site.toml` 的站点目录到 `dist/sites/<id>/`。当前构建产物沿用历史文件名 `dist/xinfu-site-*`（程序名 Tessera，可执行文件可安装/重命名为 `tessera`）。

### 2.2 运行示例站点

```powershell
# 生成示例站点
go run . -generate sites\guizhouxinfu -out .\.tmp\sites\guizhouxinfu

# 启动服务（未配置数据库凭据时静态页面正常，联系表单提交会返回 500）
go run . -addr 127.0.0.1:18086 -sites-dir .\.tmp\sites -data .\.tmp\data -base-url http://127.0.0.1:18086
```

打开 <http://127.0.0.1:18086>（示例站为默认站点），或使用 Host 访问：

```bash
curl -H "Host: guizhouxinfu.com" http://127.0.0.1:18086/api/healthz
```

示例站需要联系表单持久化时，在生成后的 `site.toml` 的 `[databases.main]` 直接配置 `dsn`（见第 4 节）。

### 2.3 最小站点示例

新建 `sites/demo/`：

```toml
# sites/demo/site.toml
[site]
id = "demo"
base_url = "http://demo.example.com"
default = true
runtime_timeout = "2s"

[site.settings]
greeting = "hello from tessera"
```

```js
// sites/demo/index.js
app.static("/", "public");
app.get("/api/ping", async function (ctx) {
  return { ok: true, host: ctx.host, asset: app.assetVersion, greeting: app.settings.greeting };
});
app.notFound(function (ctx) {
  return ctx.json(404, { ok: false, error: "not found" });
});
```

`public/index.html` 放一个静态首页即可。生成并运行：

```powershell
go run . -generate sites\demo -out .\.tmp\sites\demo
go run . -addr 127.0.0.1:18086 -sites-dir .\.tmp\sites -data .\.tmp\data
curl -H "Host: demo.example.com" http://127.0.0.1:18086/api/ping
```

`site.toml` 是唯一配置源，生成器只校验并复制它；运行时直接解析 `site.toml` 并据此计算资源摘要与热重载状态。

## 3. 目录结构与运行模型

### 3.1 仓库目录

```text
.
├── main.go                      # 入口：参数（-addr/-data/-sites-dir/-base-url/-config/-generate/-out/-version）、HTTP 服务、SSL 协程、优雅关闭
├── server.go                    # 多站点 Host 路由、站点 registry 重扫/并发加载、/api/healthz
├── runtime.go                   # 站点 runtime：goja 事件循环、app 注册、路由/静态/ctx、模板、定时任务、热重载
├── sitegen.go / config.go       # site.toml 与 config.toml 解析、生成器、证书聚合与校验
├── async.go / jsscheduler.go    # Promise/async 生命周期、总超时/取消、5 段 cron
├── jsrequire.go                 # 站点内相对 require 与内置模块加载
├── js_builtins.go / js_http.go / js_hash.go / js_crypto.go / js_jwt.go / js_url.go
├── db.go / db_api.go            # 多命名 GORM 连接、读写分离、JS app.db API
├── templates.go                 # 运行时 html/template 加载与 ctx.render
├── proxy.go / proxy_config.go   # app.proxy 反向代理：配置校验、匹配、Go 直转、负载均衡、健康检查、TLS、WebSocket/SSE
├── middleware.go                # 安全响应头、gzip、HTTP→HTTPS 重定向、base-url 规范化、JSON 输出
├── ssl.go / acme.go / ssl_drivers.go / aliyun.go / dnspod.go / deploy*.go
│                                # 自动 SSL：ACME DNS-01、DNS provider、证书部署驱动
├── *_test.go                    # 生成器、runtime/async、数据库、模板、内置库、代理、SSL、服务端与示例站测试
├── build.ps1                    # 三平台构建并生成所有站点到 dist/sites/<id>
├── go.mod / go.sum
├── sites/
│   └── guizhouxinfu/            # 示例站点（不是程序核心，可删除/替换）
├── scripts/fetch-fonts.mjs      # 示例站点字体子集生成脚本（需 Node 18+，仅维护示例站字体时使用）
├── docs/superpowers/            # 历史设计文档与实现计划
├── docs/verification.md         # 历史测试、构建与上线验证记录
└── dist/                        # 构建输出（三平台二进制 + dist/sites/<id> 站点产物）
```

### 3.2 站点目录约定

```text
<sites-root>/<id>/
├── site.toml          # 唯一的站点配置源（域名、证书、设置、超时、数据库）
├── index.js           # 必需：服务端 JS 入口（站点加载时执行一次）
├── lib/**/*.js        # 可选：服务端模块，由 index.js 或模块 require
├── templates/*.html   # 可选：ctx.render 使用的 Go html/template 模板
├── static/**          # 可选：生成到 public/static/**（前端静态资源源）
└── public/**          # 可选：原样作为静态资源根（app.static 注册后对外）
```

- 宿主**不隐式挂载**任何静态目录；即使纯静态站点也必须在 `index.js` 中调用 `app.static(prefix, dir)`。
- 除 `public/**` 下由站点显式注册的目录外，`site.toml`、根 `index.js`、`lib/**`、`templates/**` 等服务端文件永不静态暴露。
- 站点自己的 `README.md` 等非 JS/模板/静态文件不会被生成器复制，也不参与站点运行。

### 3.3 运行时部署目录

```text
/opt/tessera/                 # 部署根目录示例
├── tessera                   # 单二进制
├── config.toml               # 应用配置（默认与二进制同目录）
├── sites/
│   └── <id>/                 # 站点目录（结构见 3.2）
└── data/ 或独立 -data 目录   # SSL 状态/账户密钥、站点 SQLite 等运行数据
```

### 3.4 请求处理与站点发现流程

```text
启动 / 未知 Host 触发重扫
  └─ 扫描 <sites-root>/*/site.toml → 校验配置 → 创建站点 runtime（解析 templates，执行 index.js）
       ├─ 每站点 watcher：index.js、依赖模块、templates/**、site.toml、public/** 变化 → 重建 runtime（失败保留旧 runtime）
       └─ 汇总所有站点 [site.certificates] → SSL 管理器按需签发/续期/部署

请求 → 规范化 Host → 匹配站点（未匹配用 default=true 站点）
  ├─ 宿主保留：/api/healthz
  ├─ app.proxy 匹配（exact > 最长 prefix > regex 注册顺序）→ Go 直接转发到上游
  ├─ 精确方法路由 > any 路由 → JS 处理器（goja 单事件循环，可 async/await）
  ├─ app.static 匹配 → 静态文件（os.OpenRoot 安全解析）
  ├─ app.notFound → 自定义 404
  └─ 根静态 404.html / 纯文本 404；/api/* 未命中返回 JSON 404
```

- 站点之间完全隔离：各自独立的 runtime、事件循环、模块缓存、内存状态、数据库连接池与定时任务。
- 未知 Host 默认最多每秒重扫一次站点目录；新站点加载失败也会建立 Host 映射，后续文件修复后可通过热重载恢复。
- 站点目录被删除时，对应 runtime、watcher、定时任务、代理健康检查与数据库连接池停止并从映射移除。

## 4. `site.toml` 站点配置

### 4.1 配置示例与字段

`site.toml` **只给 Go 使用**，仅包含 `[site]`（路由域名、证书分组、运行超时与只读设置）与可选的 `[databases.<name>]` 数据库配置，不再有 `[[pages]]`，也**不承载页面内容数据**：

```toml
[site]
id = "demo"                 # ^[a-z0-9][a-z0-9_-]{0,31}$
base_url = "https://demo.example.com"   # 以 http(s):// 开头，不能以 / 结尾；主机须属于 domains
default = true                      # 未知 Host 的兜底站点；多个站点时最多一个 true
runtime_timeout = "10s"             # 可选；Go duration，默认 2s，范围 10ms–10m

[site.settings]                     # 可选；任意嵌套 TOML 表，运行时深度冻结为 app.settings
apiBase = "https://api.example.com"
apiKey = "runtime-configurable-key"
nested = { timeoutMs = 3000 }
list = ["a", "b"]

[[site.domains]]                    # 路由域名，至少 1 项；不允许通配符/端口/协议/路径/IP
host = "demo.example.com"
certificate = "website"             # 可选；绑定到证书分组；省略则不申请证书（仍可由通配符证书覆盖）

[[site.domains]]
host = "www.demo.example.com"
certificate = "website"

[site.certificates.website]         # 可选；可配置多个证书分组
zone = "example.com"           # 该组域名所属 DNS Zone（非通配符）
extra_domains = ["*.example.com"]  # 可选；仅加入证书 SAN、不参与路由（如通配符）

[site.certificates.website.dns]     # 必填；内联 DNS provider 配置（凭据直接写在 TOML）
type = "aliyun"                     # 必填：aliyun | dnspod
access_key_id = "LTAI..."           # aliyun 直接凭据；生产仅写入服务器 site.toml（0600，不提交仓库）
access_key_secret = "..."           # 密钥值直接配置在 TOML，不再通过环境变量读取
# endpoint = "https://alidns.aliyuncs.com"                   # 可选，默认官方地址
# ttl = 600                                                # 可选，默认 600，范围 60–86400
# DNSPod 示例；
# type = "dnspod"
# secret_id = "AKID..."
# secret_key = "..."
# endpoint = "https://dnspod.tencentcloudapi.com"
# ttl = 600

[site.certificates.website.deploy]  # 必填；部署驱动
driver = "aliyun-alb"               # aliyun-alb | local
listener_id = "lsn-5rt44j9d9ib4xkqjse"  # aliyun-alb 必填
region = "cn-hangzhou"              # 可选；默认 cn-hangzhou
default = true                      # 可选；同一 listener 恰好一个 true
access_key_id = "LTAI..."           # aliyun-alb 直接凭据（与 dns 同一阿里云账号时填相同 AK）
access_key_secret = "..."
# 本地部署示例：
# [site.certificates.website.deploy]
# driver = "local"                  # 仅允许 driver；写入 <data>/certs/<siteID>/<certName>/

[databases.main]                    # 可选；可配置多个命名连接
driver = "sqlite"                   # mysql | postgres | sqlite
dsn = "file:/var/lib/tessera/data/app.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"  # 直接配置 DSN
# read_dsns = ["..."]               # 可选，只读副本 DSN 数组
default = true                      # 可选；多连接时指定 app.db 默认连接（最多一个 true）
# max_open_conns = 10               # 可选默认 10（主库及每个只读池分别应用）
# max_idle_conns = 5                # 可选默认 5，且不能大于 max_open_conns
# conn_max_lifetime = "30m"         # 可选默认 30m
# conn_max_idle_time = "5m"         # 可选默认 5m

# [databases.analytics]             # 其他命名连接
# driver = "postgres"
# dsn = "host=... user=... password=... dbname=... sslmode=require"
```

页面内容数据（公司信息、服务、页面文案、SEO 数据等）放在站点自己的 JS 模块，例如 `sites/demo/lib/site-data.js`，由路由处理器 `require` 后通过 `ctx.render` 传入模板。

```js
// sites/demo/lib/site-data.js
module.exports = {
  Site: { Name: "Demo", Tagline: "Example site" },
  Services: [{ Title: "Consulting" }, { Title: "Development" }]
};
```

`lib/pages.js` 可以通过 `require("./site-data")` 读取内容数据，并在调用 `ctx.render(template, withSiteData(data), status)` 时合并传入；模板通过 `{{.Site.Name}}`、`{{range .Services}}` 等访问 JS 传入的数据。Go 生成器只复制 JS 模块，不解析/不注入内容数据，也不提供 `app.data`。

约束说明：

- `[site]` 只允许 `id`、`base_url`、`default`、`domains`、`certificates`、`runtime_timeout`、`settings`；未知字段报错；出现 `[[pages]]` 报错；出现任何顶层内容数据键报错（提示放入站点 JS 模块）；出现旧 `hosts` 报错并提示改用 `[[site.domains]]`。`runtime_timeout` 为 Go duration 字符串，范围 10ms–10m，省略默认 2 秒；`settings` 为任意嵌套 TOML 表，运行时转成 JSON 兼容值并深度冻结为 `app.settings`，不做任何环境变量展开。
- `[[site.domains]]` 仅允许 `host`（必填）与 `certificate`（可选）字段；`host` 自动转小写、去末尾 `.`，拒绝通配符、协议、端口、路径、IP 与重复；`base_url` 的 hostname 必须是本站点 `domains` 之一。
- `[site.certificates.<name>]` 分组名匹配 `^[a-z][a-z0-9_-]{0,31}$`；允许字段 `zone`（必填）、`extra_domains`（可选非空字符串数组）、`dns`（必填表）、`deploy`（必填表）；证书最终 SAN = 绑定的路由域名（按 `domains` 声明顺序）+ `extra_domains`，去重后 1–100 个且全部位于 `zone` 或其子域；每个分组必须至少绑定一个域名；同一域名不能出现在多个证书；旧 `alb_default` 已移除并报错提示改用 `deploy.default`；旧顶层 `dns_provider` 已移除并报错提示迁移到 `[site.certificates.<name>.dns]`。
- `[site.certificates.<name>.dns]`：`type` 必填（`aliyun`|`dnspod`）；凭据直接配置在 TOML：`aliyun` 字段 `access_key_id`/`access_key_secret`，`dnspod` 字段 `secret_id`/`secret_key`（不再通过环境变量读取）；`endpoint` 必须是合法 `http(s)://` URL（去末尾 `/`），默认 Alidns/DNSPod 官方地址；`ttl` 为 60–86400 整数，默认 600；凭据为空时仅该证书签发失败，不影响站点 HTTP。
- `[site.certificates.<name>.deploy]`：`driver` 必填（`aliyun-alb`|`local`）；`aliyun-alb` 必填 `listener_id`，可选 `region`（默认 `cn-hangzhou`）、`default`（布尔）与直接凭据 `access_key_id`/`access_key_secret`；`local` 仅允许 `driver` 字段（写入固定路径，不需要额外配置）。全局按 `listener_id` 分组校验：每个存在 `aliyun-alb` 目标的 listener 必须有且仅有一个 `default = true`；不同 listener 各自独立。生成器只能检查单站点范围（同站点同 listener 最多一个 true；允许默认证书由共享 listener 的另一站点提供），全局恰好一个在启动聚合时校验；不满足时启动记录 ERROR 并跳过自动 SSL。
- `[databases.<name>]` 允许字段：`driver`（必填）、`dsn`（直接 DSN）、`read_dsns`（只读副本直接 DSN 数组）、`default`、`max_open_conns`、`max_idle_conns`、`conn_max_lifetime`、`conn_max_idle_time`；未知字段/非法值/非表报错。`driver` 大小写不敏感并规范为小写 `mysql|postgres|sqlite`；`dsn` 直接写入 TOML，`read_dsns` 非空且不重复；连接名需匹配 `^[a-z][a-z0-9_]{0,31}$` 且不能是保留名（`table/raw/exec/transaction/read/write/connection/name/length/prototype/constructor/call/apply/bind/arguments/caller/toString/valueOf/hasOwnProperty/__proto__`）。
- 默认连接：`[database]` 旧格式等价于名为 `default` 的默认连接（允许 `read_dsns`，不允许 `default` 字段），不能与 `[databases]` 同时出现；`[databases]` 仅一个连接且未写 `default` 时自动成为默认（显式 `default = false` 则不自动）；多个 `default=true` 报错；多个连接均未设置 default 时允许存在但无默认连接。
- 运行时直接解析 `site.toml` 的域名/证书/`settings`/`databases` 并派生内存元数据；旧 `[database]` 兼容为 `default` 连接。
- 页面路由、页面标题/描述/JSON-LD、模板选择与内容数据全部在站点 JS（`lib/pages.js`、`lib/site-data.js`）中定义；模板通过 `{{.Company.Name}}`、`{{range .Services}}` 等访问 JS 合并传入的数据。

---

### 4.2 生成器与校验

- 输出结构：
  - `site.toml`：原样复制站点源配置到产物目录（服务端运行时直接读取并校验，不再生成 `site.json` 中间产物）；生产凭据只写入服务器上的站点 `site.toml`（0600），不提交仓库，部署时需保留/合并；
  - 站点根 `index.js` 与所有服务端 JS 模块（站点源中除 `templates/`、`static/`、`public/` 外的 `.js`，如 `lib/pages.js`、`lib/site-data.js`、`lib/api.js`，保持相对路径，拒绝符号链接/特殊文件）；
  - `templates/**`：原样复制（可不存在/为空；只允许普通 `.html` 文件，发现非 `.html`/符号链接/特殊文件报错）；
  - `public/**`：源 `static/**` 复制到 `public/static/**`（若存在），可选源 `public/**` 原样复制到 `public/**`（若存在）；两源输出路径冲突报错；
  - 不生成页面 HTML、`sitemap.xml`、`robots.txt`（由站点 JS 路由或源 `public/` 提供）。
- `asset_version`：运行时加载/重载站点时对 `public/**` 全部文件按相对路径排序计算 SHA-256 前 10 位十六进制（写入内存元数据，不写入配置文件）；模板通过 `{{.AssetVersion}}` 使用，`public/**` 变化触发 watcher 重载。
- 必需站点根目录 `index.js`（普通文件，缺失报错）；`site.toml` 出现 `[[pages]]`、顶层内容数据（如 `Company`/`Services`/`Interests`）或旧 `[site].hosts` 报错并提示迁移。
- 校验：非法/重复/通配符路由域名、`base_url` 主机不在 `domains`、未定义/未绑定证书分组、非法证书名/zone/`extra_domains`、重复 SAN、SAN 不在 zone、SAN 超过 100、缺失/非法 `[site.certificates.<name>.dns]`（`type` 必填且仅 `aliyun`/`dnspod`，provider 字段不匹配/未知字段/endpoint 非 http(s)/ttl 非 60–86400 整数、旧顶层 `dns_provider` 报错提示迁移）或 `deploy.driver`、`aliyun-alb` 缺 `listener_id`、`local` 带 `listener_id`/`region`/`default`、旧 `alb_default`、同站点同 listener 多个 `deploy.default`（全局每 listener 恰好一个由启动聚合校验）、`runtime_timeout` 非 10ms–10m 的 Go duration、`settings` 非表或无法 JSON 序列化、顶层内容数据、TOML 未知 `[site]`/`[[site.domains]]`/`[site.certificates.<name>]`/`[site.certificates.<name>.dns]`/`deploy`/`[databases.<name>]` 字段、数据库 driver 不在 `mysql|postgres|sqlite`、`dsn`/`read_dsns` 为空、重复或含非法控制字符、已移除的 `dsn_env`/`read_dsn_envs` 字段、连接池/时长非法、连接名非法/保留名、多个 `default=true`、`[database]` 与 `[databases]` 同时出现、`[databases]` 为空或不是表、模板目录非 `.html`、静态输出路径冲突等返回错误并非零退出。
- 输出使用临时目录替换旧输出，失败保留旧输出；输出根目录权限 `0755`（Unix）。
- 生成模式不读取 `config.toml`、不读取环境变量/凭证、不连接数据库、不启动 HTTP、不访问网络。

## 5. 站点运行时（`index.js`、模板、数据库与反向代理）

### 5.1 入口与模块

- 入口固定为站点根目录 `index.js`，宿主在站点加载/重载时执行一次；之后的 HTTP 请求与定时任务复用同一个 runtime 与内存状态。
- 站点根目录及子目录的 `.js` 文件均可被相对 `require` 加载：

```js
// sites/demo/index.js
var api = require("./lib/api");
var pages = require("./lib/pages");

app.static("/static", "public/static");
app.get("/", pages.home);
app.get("/api/items", api.list);
app.get("/api/health", api.health);
app.proxy("/upstream", {
  match: "prefix",
  upstreams: ["http://127.0.0.1:9001"]
});
app.cron("0 3 * * *", api.cleanup);
app.notFound(pages.notFound);
```

- `require` 规则：
  - bare 内置名仅允许 `http`、`hash`、`crypto`、`jwt`、`url`（优先于相对路径校验，每个 runtime 缓存，`require("http") === require("http")`）；其他裸名/绝对路径/URL 报错；
  - 相对路径 `./` 或 `../` 解析顺序：精确 `.js` 文件 → `<路径>.js` → `<路径>/index.js`；
  - 仅加载 `.js` 普通文件，解析后（含符号链接真实路径）必须位于站点根目录内；
  - CommonJS：支持 `module.exports = ...` 与 `exports.foo = ...`；每个 runtime 模块缓存，顶层只执行一次；循环引用返回已缓存的部分 `exports`；
  - **站点内相对 `require` 仅在加载阶段可用**（`index.js` 与模块顶层执行期间），请求处理器/定时任务中调用抛出错误；内置同步工具 `hash`/`crypto`/`jwt`/`url` 在加载阶段与处理器/定时任务均可用，`http` 的请求方法仅处理器/`app.notFound`/定时任务可用并绑定当前操作上下文（加载阶段调用抛错）。
- 不暴露 `process`、`Buffer`、`process.env`、`fs`、`child_process`、原始 TCP/UDP socket、持久化 API、`setTimeout`/`setInterval`、Node 内置模块、`__filename`/`__dirname`。

### 5.2 全局 `app` API

所有注册方法（`app.static`/`app.get` 等路由、`app.notFound`、`app.every`/`app.cron`、`app.proxy`）仅在加载阶段可用；加载完成后在处理器或定时任务中再次调用会抛错。

#### `app.baseURL`、`app.assetVersion`、`app.settings`

- `app.baseURL`：`site.toml` 的 `[site] base_url` 字符串。
- `app.assetVersion`：运行时按 `public/**` 内容计算的 10 位十六进制 SHA-256 摘要。
- `app.settings`：来自 `site.toml` 的 `[site.settings]` 的 JS 值（运行时直接解析并深度冻结，属性本身不可写/不可配置），加载阶段、处理器、notFound、定时任务均可读；嵌套对象/数组只读，非严格模式赋值被忽略、严格模式抛错；未配置时为冻结空对象 `{}`；不自动展开环境变量，也不暴露 `process.env`。
- 不再提供 `app.data`：页面内容数据归站点 JS 模块所有（如 `require("./lib/site-data")`），不再由 `site.toml` 注入。

#### 静态目录：`app.static(prefix, dir)`

- `prefix` 必须以 `/` 开头；支持 `/` 或 `/static` 等，不允许 `?`、`#`、`\`、NUL、`..`、`//` 或 `/api` 前缀；末尾 `/` 自动规范移除。
- `dir` 为相对站点根目录的目录路径；拒绝空串、绝对路径、反斜杠、`..` 越界；目录必须存在且为文件夹，解析符号链接后仍在站点根目录内。
- 允许注册多个前缀；重复前缀为加载错误；请求按**最长前缀优先**匹配，按路径边界匹配（`/static` 不匹配 `/static2`）；命中后只在该目录内解析，不回退到更短前缀。
- 宿主**不隐式挂载 `public/`**；纯静态站点也必须注册静态目录（如 `app.static("/", "public")`），动态站点可只注册资源目录（如 `app.static("/static", "public/static")`）。
- 静态解析支持 clean URL（`/services` 与 `/services/` → `services/index.html`）、`index.html`、现有缓存/内容类型策略；只允许 `GET`/`HEAD`（其他方法 405 `Allow: GET, HEAD`）；禁止目录列表。
- 安全：使用 Go 1.24 `os.OpenRoot`（阻止符号链接/`..` 逃逸）；拒绝反斜杠、NUL、任意 `..` 段；`site.toml`、根 `index.js`、`public/` 之外的所有 `.js` 服务端模块永不静态暴露（即使 JS 注册 `app.static("/", ".")`）。

#### HTTP 路由

- 注册：`app.get`、`app.post`、`app.put`、`app.patch`、`app.delete`、`app.head`、`app.options`、`app.any`，签名 `(path, handler)`。
- `path` 以 `/` 开头，不允许 `?`、`#`、`\`、NUL、`..` 段；只支持**精确路径匹配**（不支持 `:param`、通配符或正则）。
- `/api/healthz` 为宿主保留路径，JS 注册该路径报错。
- 同一方法 + 路径重复注册报错；`any` 作为所有方法兜底，具体方法优先于 `any`。
- 优先级：宿主 `/api/healthz` > 反向代理 `app.proxy` 匹配 > 精确方法处理器 > `any` 处理器 > 静态目录 > `app.notFound` > 根静态 404.html / 纯文本 404。
- 方法不匹配（路径已注册但无该方法和 `any`）：405 JSON `{"ok":false,"error":"不支持的请求方法"}`，`Allow` 列出已注册方法（存在 `GET` 时包含 `HEAD`）。
- `HEAD`：优先 `head` 处理器；没有则回退 `get` 处理器并抑制响应 body；再回退 `any`。
- `/api`、`/api/*` 保留给路由，不进入静态回退；未命中返回 404 JSON `{"ok":false,"error":"接口不存在"}`。
- 非 `/api` 的 `GET`/`HEAD` 未命中路由与静态目录时，若有 `app.notFound` 处理器则调用它；否则回退根静态挂载 `404.html`（HTTP 404、`text/html; charset=utf-8`、`Cache-Control: no-cache`，HEAD 无 body），没有则纯文本 404。非 GET/HEAD 的非 API 未匹配请求保持 405 `Allow: GET, HEAD`。

#### 404 处理器：`app.notFound(handler)`

- 加载阶段注册且仅允许注册一个函数；重复注册/非函数/运行期注册报错。
- 在非 `/api` 的 GET/HEAD 请求未命中任何路由与静态文件时调用，遵循与其他处理器相同的 `ctx`、响应助手、状态码、运行时总超时（`[site] runtime_timeout`，默认 2 秒）、async/Promise 与错误语义。
- 典型用法：`app.notFound(function (ctx) { return ctx.render("404.html", { Title: "页面未找到" }, 404); });`
- 热重载时随新 runtime 重新注册（失败保留旧 runtime 与旧 notFound）。
- `/api/*` 未命中不调用 notFound（固定 JSON 404）。

#### 请求处理器 `handler(ctx)`

`ctx` 字段：

| 字段 | 说明 |
| --- | --- |
| `method` | 大写请求方法，如 `GET`、`POST` |
| `path` | 请求路径，如 `/contact`、`/api/contact` |
| `host` | 规范化 Host（小写、去端口） |
| `headers` | 小写键 → 字符串；同名多值以 `, ` 连接 |
| `query` | 查询参数键 → 首个值字符串 |
| `body` | `Content-Type` 为 `application/json` 且解析成功时为解析后的 JS 值；空体、非 JSON 或解析失败时为 `null` |
| `bodyText` | 原始请求体文本（受宿主 64KB 上限约束） |
| `bodyError` | JSON 解析失败时的错误字符串，否则为空字符串 |
| `ctx.render(templateName, data[, status])` | 用 Go 模板引擎渲染 `templates/` 下的模板并返回 HTML 响应（详见 5.3） |
| `ctx.json(status, value[, headers])` | 返回 JSON 响应；默认 `Content-Type: application/json; charset=utf-8`、`Cache-Control: no-store`；`headers` 为可选 JS 对象，可补充/覆盖响应头 |
| `ctx.text(status, text[, headers])` | 返回文本响应；默认 `Content-Type: text/plain; charset=utf-8`、`Cache-Control: no-store`；`headers` 可覆盖（如 sitemap 设置 `application/xml`） |

返回值：

- 返回 `ctx.render` / `ctx.json` / `ctx.text` 响应对象 → 按该响应发送；
- 返回普通 JS 对象/数组/字符串/数字/布尔 → 作为 200 JSON 发送；
- 返回 `undefined` / `null` → 204 No Content；
- 状态码只允许 `200..599`；越界视为处理器错误，返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。

#### async/await 与 Promise

- 处理器可以是 `async function (ctx) { ... }` 或返回原生 Promise 的普通函数；宿主等待 Promise settled 后按上面的返回值规则转换响应。
- Promise resolve 的 `ctx.json(...)` 等响应对象正常发送；reject/未捕获异常记录 ERROR 并返回 500 JSON `接口处理失败`；整个处理器（含所有 `await`/数据库查询/HTTP 请求）总超时默认 2 秒，可由 `site.toml` 的 `[site] runtime_timeout` 配置（10ms–10m），超时返回 504 JSON `接口处理超时`。
- 同一站点 JS 始终在单事件循环串行执行；`await` 数据库查询期间不会阻塞其他请求，多个请求可有在途查询/事务。Promise continuation 通过 goja 异步上下文跟踪绑定到所属请求/定时任务操作，共享 Promise 不会串用请求上下文。
- 加载阶段 `index.js` 保持同步，不支持顶层 `await`；`app.db` 终端操作只能在请求处理器、`app.notFound` 或定时任务中调用。

### 5.3 模板渲染 `ctx.render(templateName, data[, status])`

- `templateName` 必须是 `templates/` 下 `.html` 模板的基本文件名（如 `"home.html"`）；不允许路径分隔符、`\`、NUL、`..`；模板不存在返回 500 JSON `接口处理失败` 并记录 ERROR（站点/路由/模板名）。
- `data` 可选 JS 对象（省略/`undefined`/`null` 视为空对象；非对象返回 500 错误并记录 ERROR）。
- `status` 可选，默认 200；提供时必须是 `200..599` 整数（如 404 页面传 404）。
- 模板数据合并顺序（后者覆盖前者）：
  1. 自动基础变量：`BaseURL`=`site.toml [site].base_url`；`AssetVersion`=运行时计算的 `public/**` 资源摘要；`Year`=服务器当前年份；`Path`=请求 `ctx.path`；`Canonical`=`BaseURL + Path`（`BaseURL` 为空时为 `Path`）；`OGImage`=`BaseURL + "/static/img/og-cover.png"`（`BaseURL` 为空时为 `/static/img/og-cover.png`）；
  2. 处理器传入的 `data`（站点内容数据由 JS 模块如 `lib/site-data.js` 合并后通过 `data` 传入）。
- `JSONLD` 字段：若存在且非 null，字符串原样转为 `template.JS`，对象/数组经 JSON 序列化后转为 `template.JS` 注入 `<script type="application/ld+json">`；其他字段保持 `html/template` 自动转义。
- 默认响应：`Content-Type: text/html; charset=utf-8`、`Cache-Control: no-cache`；模板执行错误记录 ERROR 并返回 500 JSON `接口处理失败`。
- 模板文件不在静态目录中，不会被静态访问；模板变更由站点 watcher 监视并触发热重载（成功替换，解析失败保留旧 runtime/旧页面）。

页面处理器示例（`sites/demo/lib/pages.js`）：

```js
exports.home = function (ctx) {
  return ctx.render("home.html", { Title: "Demo", Path: ctx.path });
};
exports.notFound = function (ctx) {
  return ctx.render("404.html", { Title: "Not Found" }, 404);
};
exports.sitemap = function (ctx) {
  var base = String(app.baseURL || "").replace(/\/+$/, "");
  var xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset ...>...</urlset>";
  return ctx.text(200, xml, { "Content-Type": "application/xml; charset=utf-8" });
};
```

### 5.4 定时任务

- `app.every(ms, handler)`：`ms` 必须为大于等于 1 的有限整数（毫秒），`handler` 必须为函数；注册后经过 `ms` 首次执行，之后每隔 `ms` 执行一次。
- `app.cron("分 时 日 月 周", handler)`：
  - 5 段本地时间 cron：`分 0-59`、`时 0-23`、`日 1-31`、`月 1-12`、`周 0-7`（`0`/`7` 均为周日）；
  - 支持 `*`、逗号列表、范围 `a-b`、步长 `*/n` / `a-b/n`；字段以 `*` 开头（含 `*/n`）按 Vixie cron 视为不限制；
  - `日` 与 `周` 均被限制时满足任一即触发（Vixie cron 语义）；非法表达式注册报错；无法匹配的表达式不触发。
- 回调无参数（需要时间可用 `new Date()`），返回值忽略；回调可以是 `async` 函数或返回 Promise；与请求在同一站点事件循环串行执行，不重叠；等待 Promise settled 后才安排下一次调度；单次执行（含所有 `await`/数据库查询/HTTP 请求）总超时默认 2 秒（可由 `[site] runtime_timeout` 配置），超时或异常记录 ERROR 后继续后续调度。
- 热重载/停止时旧 runtime 的全部定时任务被取消（不再安排下一次调度），先停止旧 runtime 再启动新 runtime 定时任务。

### 5.5 执行隔离、超时与错误

- 每个请求的 JS 处理器与定时任务都在该站点事件循环中执行，同一 runtime 不会并发执行。
- 请求体上限 64KB：超出返回 413 JSON `{"ok":false,"error":"请求内容过大"}`，处理器不会执行。
- 处理器/notFound/定时任务单次执行总超时默认 2 秒（来自 `site.toml` 的 `[site] runtime_timeout`，范围 10ms–10m；同步或 async，包含所有 `await`、数据库查询与内置 HTTP 请求）：`vm.Interrupt` 中断当前 JS 执行段，数据库查询/HTTP 请求通过操作 context 取消，HTTP 返回 504 JSON `{"ok":false,"error":"接口处理超时"}`；超时/Stop 后宿主数据库/HTTP 结果不再 resolve/reject、不执行宿主回调、不写旧响应，不污染下一次请求或定时任务；站点代码自行创建的 JS Promise 若在超时后被 JS resolve，goja 仍可能运行其 JS continuation，但宿主操作已结束，其中的数据库/HTTP 调用会立即抛错 `操作已结束`。
- 未捕获异常/Promise reject/返回值 getter 或 Proxy 抛错/序列化失败/非法状态码：记录 ERROR（站点、路由、错误信息，不记录请求体/响应体），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`；同步与异步路径一致。
- 热重载/Stop 取消全部在途异步操作、数据库查询、HTTP 请求、反向代理请求与旧健康检查，等待 HTTP 请求引用释放后关闭连接池。
- 提供 `console.log/info/warn/error`，映射到宿主 `slog`（带 `site`、`phase`、`route`/`task` 与消息；不自动记录请求/响应体）；HTTP/反向代理日志只记录站点、路由/pattern、上游 URL、方法与路径与安全错误摘要，不记录请求/响应体、Authorization/Cookie、查询串敏感值或 TLS 私钥。
- 站点加载/重载脚本同样受该总超时限制（默认 2 秒）；加载失败（缺少 index.js、JS 编译/执行错误、模板解析错误、注册/代理配置校验失败）记录 ERROR，站点保留 Host 映射但不可用：`/api/*` 返回 500 JSON `{"ok":false,"error":"站点服务不可用"}`，其他路径返回 500 纯文本 `站点服务暂不可用`；不影响其他站点。

### 5.6 自动热重载与站点发现

- 每站点后台每 1 秒轮询 `index.js`、已加载/尝试加载过的模块文件、`templates/**` 目录列表、`site.toml` 是否存在及其 `ModTime`/`Size`、`public/**` 文件大小/修改时间；
  - 变化后在全新 runtime 解析模板、直接解析 `site.toml`（域名/证书/设置/超时/数据库配置）并重新计算资源摘要、执行新 `index.js`；**成功才替换**并停止旧事件循环/旧定时任务/旧反向代理健康检查（取消在途操作与代理请求、关闭旧数据库连接池）；新请求使用新 runtime/新模板/新代理表；
  - 失败（语法/顶层抛错/模块缺失/模板解析失败/注册或代理配置校验失败/超时）记录 ERROR，**保留旧 runtime、旧路由、旧静态目录、旧代理表、旧模板、旧定时器、旧数据库连接池和旧内存状态**，同一文件状态不会每秒重复报错，直到文件再次变化；
  - 模板/模块新增、删除、缺失文件出现后按文件变化重试。
- 未知 Host 触发站点目录重扫，最多每 1 秒一次（并发未知 Host 共享一次扫描）：
  - 扫描/加载/停止新站点 runtime 在 registry 写锁外执行，不阻塞已有 Host 的请求；
  - 发现新站点目录时加载其 runtime（成功或失败均建立 Host 映射；失败站点可按文件变化热重载恢复）；
  - 已存在且 `site.toml`（含 `base_url`/`settings`/`runtime_timeout`/`databases` 等）与 `public/**` 资源摘要未变的站点保留当前 runtime 与内存状态，不会因重扫重置；配置/资源变化会重建 runtime 并使用新连接池、超时与资源摘要；
  - 被删除的站点（目录或 `site.toml` 删除）停止 runtime、定时任务与 watcher 并从映射移除；
  - `site.toml` 严格校验：`id` 必须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`，`[[site.domains]]` 非空且为合法非通配符域名；重复 `id`/重复 Host/多个 `default=true` 先到生效并记录 ERROR；无效站点记录 ERROR 并跳过，不创建泄漏 runtime；
  - 未匹配 Host 且有默认站点时使用默认站点，否则静态请求 404、`/api/*` 404 JSON。

### 5.7 多数据库连接、读写分离 `app.db` 与 async/await

配置了 `[databases.<name>]`（或兼容 `[database]`）的站点才存在 `app.db`（未配置时为 `undefined`）。每个命名连接独立管理主库/写库 GORM 池与可选只读池；首次操作才在 worker goroutine 中惰性打开连接池，**站点加载阶段不连接数据库**；各连接/各池的 DSN 缺失、DSN 非法、连接/查询失败只影响该连接/该次操作，以 rejected Promise（JS `Error`，可 `try/catch`）返回并记录错误，不影响静态页面、其他连接或 db 连接对象存在性。GORM 日志静默，不记录 SQL 参数值/请求内容/DSN。主库/只读 DSN 直接配置在 `site.toml`（生产真实 DSN 仅写入服务器 `site.toml`，0600，不提交仓库），修改后通过 watcher 或未知 Host 重扫自动重建 runtime 并关闭旧连接池。

`app.db` 是**可调用函数对象**（未配置时 `undefined`）：

```js
// 默认连接的代理方法/属性
const rows = await app.db.table("items")
  .where("status = ?", "active")         // 字符串 + ? 参数
  .where({ deleted: 0 })                 // 对象等值条件（空对象忽略）
  .select("id", "name", "status")
  .order("id desc")
  .limit(20)
  .offset(0)
  .find();                               // Array<Object>
const one = await app.db("main").table("items").where({ id: id }).first(); // Object|null
const n = await app.db.main.table("items").count();                        // number
const names = await app.db("analytics").table("events").pluck("name");     // any[]

await app.db.table("items").create({ id: 1, name: "alpha" });      // 写主库
await app.db.table("items").where({ id: 1 }).update({ name: "beta" });
await app.db.table("items").where({ id: 1 }).delete();

const rows2 = await app.db.raw("SELECT * FROM items WHERE name = ?", name); // 自动读（只读池）
const res = await app.db.exec("CREATE TABLE IF NOT EXISTS t (id INTEGER PRIMARY KEY)"); // 写主库

// 显式只读/主库句柄
const replicaRows = await app.db.read.table("items").find();  // 只读轮询/回退主库
const primaryRows = await app.db.write.table("items").find(); // 强制主库
await app.db.write.exec("UPDATE items SET name = ? WHERE id = ?", "gamma", id);

const out = await app.db.transaction(async function (tx) {
  await tx.table("items").create({ id: 2, name: "delta" });
  return { done: true };
});
```

- 连接与调用：`app.db` 为默认连接代理，也支持 `app.db()`（返回默认连接对象）、`app.db("name")`、`app.db.name`；`app.db` 的 `table/raw/exec/transaction/read/write` 等价于默认连接的同名访问。默认连接不存在时调用默认入口/代理方法或访问 `read`/`write` 抛错 `未配置默认数据库连接，请使用 app.db("名称") 或 app.db.<名称> 访问`；访问不存在的名称抛错 `数据库连接不存在: <name>`。旧 `[database]` 的连接名为 `default`；单个命名连接未显式 `default = false` 时自动作为默认连接。
- 每个连接对象（`app.db("name")`/`app.db.name`）提供 `table`、`raw`、`exec`、`transaction`、`read`、`write`；`read` 句柄只提供 `table`/`raw`（写终端 `create/update/delete` 返回 rejected Promise `只读连接不支持写操作`，无 `exec`/`transaction`）；`write` 句柄提供 `table/raw/exec/transaction` 且全部强制主库。
- 自动读写路由（默认连接对象）：读操作 `find/first/count/pluck/raw` 走只读轮询/回退逻辑（`raw` 约定用于 SELECT/只读查询；写 SQL/DDL 请用 `exec` 或 `write.raw`）；写操作 `create/update/delete/exec` 与 `transaction` 始终走主库。未配置 `read_dsns` 时读操作直接走主库。
- 只读路由：每次读操作按轮询选择起始只读池并依次尝试全部只读连接（打开/查询失败均尝试下一个）；任一成功即返回；全部失败时记录 WARN（`只读数据库连接失败，回退主库`，字段含 `site`、`connection`、错误摘要；不含 SQL 参数/请求体），回退主库执行同一只读查询；主库失败则 reject 主库错误。操作总超时（`runtime_timeout`，默认 2 秒）context 取消后不再继续尝试/回退。
- 链式查询构造器：`where(query, ...args)`/`where(object)`、`select(...columns)`、`order(expr)`、`limit(n)`、`offset(n)`；终端 `find()`、`first()`、`count()`、`pluck(column)`、`create(obj|array)`、`update(obj)`、`delete()`；根/句柄 `raw(sql, ...args)`、`exec(sql, ...args)`、`transaction(async fn)`。
- 所有终端操作返回 Promise；`update`/`delete` 必须带至少一个 `where`（否则 reject），`create` 空对象/空数组 reject；`transaction` 回调 resolve 后提交并 resolve 回调结果，throw/reject/数据库错误时回滚并 reject 原始错误（Promise 拒绝原因抛错时安全回滚并返回通用拒绝错误）；事务回调内全部 `table/raw/exec`（含读操作）都使用同一主库事务连接；操作超时由运行时总超时机制（`runtime_timeout`，默认 2 秒）取消并返回 HTTP 504；`tx` 只提供 `table/raw/exec`，不支持嵌套事务（`tx.transaction` 为 `undefined`，事务中调用任意连接的 `transaction` reject）。
- 表名/`pluck` 列名做简单标识符校验（拒绝 `;`、空格等）；`where` 参数、对象条件、`create`/`update` 值由 GORM 参数化绑定；`where`/`order`/`select`/`raw`/`exec` 中的 SQL 片段由站点代码编写，用户输入必须通过参数或对象条件传入。
- 返回行是普通 JS 对象：`NULL`→`null`，数值/布尔/字符串直接返回，`time.Time`→ISO8601 字符串，`[]byte`→字符串；GORM 查询结果列名即 JS 字段名。
- `where` 字符串参数语法为 GORM 占位符 `?`；`raw` 用于返回结果集的只读 SQL，`exec` 用于 DML/DDL；`raw`/`exec` 均返回 Promise 并由操作 context 取消。
- 每个操作使用所属请求/定时任务的总超时 context（`runtime_timeout`，默认 2 秒）；超时后查询取消，宿主数据库结果晚到时不再 resolve/reject Promise 或执行 JS continuation；已结束操作中的 `app.db` 终端调用立即抛错 `操作已结束`。`Stop`/热重载取消全部在途查询与事务并在请求收尾后关闭该站点所有连接的主库/只读 `sql.DB` 池。

### 5.8 内置 CommonJS 工具库（`http` / `hash` / `crypto` / `jwt` / `url`）

通过 `require("http")`、`require("hash")`、`require("crypto")`、`require("jwt")`、`require("url")` 加载；bare 名优先解析，每个 runtime 缓存同一模块对象，只读使用，不在加载阶段访问环境变量或文件系统。

**`http`**：Promise 异步客户端，请求方法只能在请求处理器、`app.notFound` 或定时任务中调用（绑定当前操作 context，加载阶段调用抛错；操作超时/Stop/热重载会中止在途请求并忽略迟到结果）。

```js
const http = require("http");
const res = await http.post("https://api.example.com/v1/items", {
  headers: { "X-API-Key": app.settings.apiKey },
  query: { page: 1, q: "a b" },          // 值支持字符串/数字/布尔/数组；null/undefined 忽略
  body: { name: "demo" },                // 非字符串自动 JSON 序列化，并在未显式设置 Content-Type 时补 application/json
  timeoutMs: 5000,                       // 可选；实际截止时间受剩余操作超时约束
  followRedirects: true,                 // 默认 true；maxRedirects 默认 5
  maxRequestBytes: 4 * 1024 * 1024,      // 默认 4 MiB
  maxResponseBytes: 4 * 1024 * 1024,     // 默认 4 MiB（解压后同样计入）
  decompress: true,                      // 默认 true（支持 gzip 响应解压）
  responseEncoding: "utf8",              // utf8（默认）| base64
  tls: { insecureSkipVerify: false, serverName: "", caPem: "", clientCertPem: "", clientKeyPem: "" }
});
// res: { status, ok, url, headers(小写键、多值以 ", " 连接), body, bytes(解码前字节数) }
```

- 便捷方法：`http.request(url, options)` 与 `http.get/head/post/put/patch/delete(url, options)`；`get/head/post/...` 强制对应 HTTP 方法，`request` 默认 GET 并允许 `options.method`；仅接受 `http://`/`https://` URL。
- 仅网络/超时/大小限制/重定向上限/TLS 或协议错误/取消等 reject Promise；非 2xx 响应正常 resolve（由 JS 根据 `res.status` 判断）。
- 重定向：301/302/303 将非 HEAD 请求转为 GET 并清空 body，307/308 保留方法与 body；跨 origin 重定向删除 `Authorization`/`Cookie`；超过 `maxRedirects` reject。
- `headers` 与 `query` 的 null/undefined 值忽略；`body` 为字符串原样发送，为对象/数组按 JSON 发送；请求体/响应体分别受 `maxRequestBytes`/`maxResponseBytes` 正整数限制；响应 headers 的小写键多值逗号连接。
- TLS 默认校验证书，可按请求用 `tls.caPem` / `serverName` / `insecureSkipVerify` / 成对 `clientCertPem`+`clientKeyPem` 覆盖；PEM 可来自 `app.settings`；日志不记录请求/响应体、Authorization/Cookie 或密钥。

**`hash`**（同步，加载阶段与运行时均可用）：算法大小写不敏感 `md5`/`sha1`/`sha256`/`sha384`/`sha512`；编码 `utf8`（默认输入）/`hex`（默认输出）/`base64`/`base64url`。
- `hash.createHash(algorithm)` / `hash.createHmac(algorithm, key[, keyEncoding])` 返回 `{ update(data[, inputEncoding]), digest([outputEncoding]) }`（`digest` 只能调用一次）；
- 便捷函数：`hash.md5/sha1/sha256/sha384/sha512(data[, outputEncoding])`、`hash.hmac(algorithm, key, data, { keyEncoding, dataEncoding, outputEncoding })`。

**`crypto`**（同步）：
- 随机/编码：`randomBytes(length[, encoding])`（默认 hex，长度 1–1 MiB）、`randomUUID()`、`timingSafeEqual(a, b[, encoding])`（长度不同返回 `false`）；`base64Encode/base64Decode/base64urlEncode/base64urlDecode/hexEncode/hexDecode`（编码默认 utf8 输入、hex 输出，解码默输出 utf8）。
- AES-CBC（PKCS#7）：`aesCbcEncrypt({ key, iv, data, keyEncoding, ivEncoding, dataEncoding, outputEncoding, padding })` / `aesCbcDecrypt({...})`，默认 utf8 输入、base64 输出、padding=true；非法密钥/IV/padding 抛错。
- AES-GCM：`aesGcmEncrypt({ key, data, aad, keyEncoding, dataEncoding, aadEncoding, nonceLength, outputEncoding })` 返回 `{ nonce, ciphertext, tag }`（默认 12 字节 nonce、16 字节 tag、base64 编码）；`aesGcmDecrypt({...})` 校验 tag 失败抛错。
- RSA：`rsaSign({ algorithm: "RSA-SHA256"|"RSA-SHA384"|"RSA-SHA512"|"RSA-SHA1", privateKeyPem, data, dataEncoding, outputEncoding })` 与 `rsaVerify({ algorithm, publicKeyPem, data, signature, dataEncoding, signatureEncoding })` 返回布尔；PEM 支持 PKCS#1/PKCS#8/PKIX/证书公钥。
- ECDSA：`ecdsaSign/ecdsaVerify({ algorithm: "ES256"|"ES384"|"ES512", privateKeyPem/publicKeyPem, data, ..., format })`，`format` 默认 `ieee`（固定长度 `r||s`，JWT 使用），可选 `der`；P-256/P-384/P-521 对应。

**`jwt`**（同步）：签名使用 base64url 无 padding，ECDSA 使用 IEEE P1363。
- `jwt.sign(payload, key, options?)`：`algorithm` 支持 `HS256/384/512`、`RS256/384/512`、`ES256/384/512`（默认 HS256）；支持 `expiresIn`（秒数或 `"1h"` duration 字符串）、`notBefore`、`issuer`、`audience`、`subject`、`header`、`keyEncoding`；未提供 `iat` 时自动添加当前秒级时间戳。
- `jwt.verify(token, key, options?)`：校验签名、拒绝 `alg:none` 与不支持算法、要求 `alg` 匹配 `options.algorithms`（字符串或数组）或默认允许列表、校验 `exp`/`nbf`（支持 `clockToleranceSeconds`、`ignoreExpiration` 可跳过过期）、`issuer`/`audience`；返回 payload 对象，失败抛 JS `Error`；HS 算法拒绝 PEM 形式密钥以防算法混淆。
- `jwt.decode(token, { complete?: boolean })`：不验签；默认返回 payload，`complete: true` 返回 `{ header, payload, signature }`；格式错误抛错。

**`url`**（同步）：
- `url.parse(input)` 返回 `{ protocol, hostname, port, host, pathname, search, query, hash }`（重复 query key 为数组）；`url.format(obj)` 生成 URL；
- `url.encodeQuery(value)` / `url.decodeQuery(input)` 支持字符串/对象/数组（重复 key 按数组，数组编码为重复 key）；`url.percentEncode(value)` 使用 RFC3986 编码（空格 `%20`、保留 `~`、编码 `*`）；不提供 DNS 解析。

### 5.9 反向代理 `app.proxy(pattern, config)`

加载阶段纯配置注册，配置必须是可导出的普通 JS 值（不支持函数/每请求回调）；命中后由 Go 层直接转发，不进入 goja、不创建 JS 操作上下文、不受 `runtime_timeout` 限制。

```js
app.proxy("/api", {
  match: "prefix",                 // exact | prefix（默认，按路径边界匹配）| regex（Go RE2 匹配 r.URL.Path）
  methods: ["GET", "POST"],        // 可选；缺省匹配标准方法 GET/HEAD/POST/PUT/PATCH/DELETE/OPTIONS
  upstreams: [
    "http://127.0.0.1:9001",
    { url: "http://127.0.0.1:9002/base", weight: 2, backup: false }
  ],
  loadBalancer: "weightedRoundRobin", // roundRobin | weightedRoundRobin（默认，平滑权重）| leastConn | random
  healthCheck: {
    enabled: true, path: "/health", intervalMs: 5000, timeoutMs: 2000,
    unhealthyAfter: 3, healthyAfter: 2, expectedStatus: [200]
  },
  rewrite: {
    stripPrefix: "/api", pathRegex: "^/v1/(.*)$", replacement: "/$1", addPrefix: "",
    query: { set: {}, add: {}, remove: ["debug"] }
  },
  preserveHost: false,
  host: "backend.internal",
  headers: {
    request: { set: {}, add: {}, remove: [] },
    response: { set: {}, add: {}, remove: [] }
  },
  timeouts: { connectMs: 5000, responseMs: 30000, idleMs: 60000 },
  retry: { attempts: 1, methods: ["GET", "HEAD", "OPTIONS"], statuses: [502, 503, 504], backoffMs: 0 },
  tls: { insecureSkipVerify: false, serverName: "", caPem: "", clientCertPem: "", clientKeyPem: "" },
  websocket: true,
  streaming: { flushIntervalMs: -1 }, // -1 立即刷新（SSE），0 不周期刷新，正数按间隔刷新
  compression: { gzip: false },       // false 删除上游 Accept-Encoding 由外层 gzip 处理；true 透传/协商 gzip 并避免双重压缩
  maxBodyBytes: 10 * 1024 * 1024,
  errorResponse: { status: 502, body: "Bad Gateway", headers: {} }
});
```

- 约束：`pattern` 必须以 `/` 开头且不含 `?`/`#`/NUL；`match` 默认 `prefix`；同一站点重复注册相同 `pattern`、未知字段、非法值、非法 URL/header/regex/TLS PEM 或函数值导致加载失败并保留旧 runtime。配置可直接引用 `app.settings` 中的普通值（上游、token、TLS PEM 等）。
- 匹配优先级：先按 `methods` 过滤；再 `exact > 最长 prefix > regex 注册顺序`；代理优先于 JS 路由、静态目录与 `app.notFound`；宿主 `/api/healthz` 仍优先于代理。命中代理后的失败返回 `errorResponse`，不会落入 JS notFound/静态 404。
- 上游与负载均衡：`upstreams` 必填非空，元素为 `http(s)://` URL 字符串或 `{ url, weight?, backup? }`（`weight` 默认 1 正整数，`backup` 默认 false；URL 可含基础路径，不可含用户信息/查询/锚点）；健康检查启用时优先健康主上游，全部主上游不健康时使用健康 backup；无可用上游返回 `errorResponse`。健康检查按上游独立后台 GET 探测（启动乐观健康并立即首轮探测，连续失败/成功达阈值切换健康状态）；随 runtime 启动，Stop/热重载停止旧协程。
- 改写顺序：`stripPrefix`（边界匹配，剩余为空补 `/`）→ `pathRegex`/`replacement`（必须同时配置，Go 正则替换）→ `addPrefix` → 拼接上游 URL 基础路径；查询参数按 `remove` → `set` 覆盖 → `add` 追加保留其他；请求/响应头按 `remove` → `set` → `add`（值为字符串或字符串数组，头名合法且拒绝 CR/LF 与 hop-by-hop 头）；`host` 覆盖上游 `Host`，`preserveHost=true` 保留客户端 Host；自动维护 `X-Forwarded-For`/`X-Forwarded-Proto`/`X-Forwarded-Host`，移除 hop-by-hop 头。
- 超时/重试/请求体：`connectMs` 连接超时、`responseMs` 等待响应头超时、`idleMs` 空闲连接/流式读超时（均正整数）；`retry.attempts` 为总尝试次数（含首次，1–10），仅当方法在 `retry.methods` 且发生 transport/超时错误或命中 `retry.statuses` 时重试，优先切换其他健康上游，等待 `backoffMs * attempt` 线性退避并遵守请求取消；启用重试时请求体先缓冲并受 `maxBodyBytes` 限制，其他情况流式转发；超过 `maxBodyBytes`（Content-Length 或读取流）返回 413 JSON `{"ok":false,"error":"请求内容过大"}`；最终失败返回最后一次上游响应或 `errorResponse`。
- TLS/流式/协议：`tls` 应用于所有 https 上游（默认校验证书，`serverName` 覆盖 SNI/校验名，`caPem` 替换根证书，`clientCertPem`/`clientKeyPem` 成对用于 mTLS，PEM 在加载时校验）；`websocket` 默认 true 支持 Upgrade 双向流式转发，false 时拒绝 Upgrade（426）；响应体流式复制不聚合，`streaming.flushIntervalMs` 控制刷新；`compression.gzip=false` 删除上游 `Accept-Encoding`，由站点外层 gzip 中间件处理客户端压缩；`true` 保留上游 gzip 并不再二次压缩。
- 错误/日志：无可用上游、transport 错误、响应超时等返回 `errorResponse`（默认 502 `Bad Gateway`，`headers` 可覆盖默认 `Content-Type: text/plain; charset=utf-8`）；日志记录站点、pattern、上游 URL、方法、路径与错误摘要，不记录请求/响应体、Authorization/Cookie、查询敏感值或 TLS 私钥。代理请求使用独立请求 context，客户端断开、Stop 或热重载时取消上游请求；代理响应不进入 goja 单事件循环，因此阻塞的 JS 处理器不会阻塞代理请求。

---

## 6. 自动 SSL 证书（ACME + 可插拔 DNS provider / 部署驱动）

程序内置多证书自动管理（`config.go` / `acme.go` / `ssl.go` / `aliyun.go` / `dnspod.go` / `deploy_*.go`）：使用 Let's Encrypt ACME DNS-01 签发证书；每个证书在 `site.toml` 内联配置 DNS provider 参数（`[site.certificates.<name>.dns]`，支持 `aliyun`/`dnspod`、直接凭据/endpoint/TTL）与部署驱动（`aliyun-alb` 或 `local`，`aliyun-alb` 直接配置凭据）；后台协程每 12 小时检查一次，每张证书到期前 30 天独立自动续签。不需要外部脚本或 cron。

**配置归属**：应用 `config.toml` 只提供 `[sites]` 与 `[acme]`（ACME 邮箱/目录，见第 7.2 节）；域名、证书、DNS provider 与部署驱动全部属于站点，配置在 `site.toml` 的 `[[site.domains]]` 与 `[site.certificates.<name>]`（见第 4 节）。启动时程序直接扫描 `<sites-root>/*/site.toml`，把各站点的 `certificates` 聚合为 SSL 目标并校验：

| 站点字段 | 必填 | 说明 |
| --- | --- | --- |
| `site.domains[].host` | 是 | 路由域名，精确域名（不支持通配符），也用于 Host 匹配 |
| `site.domains[].certificate` | 否 | 绑定到某证书分组；绑定的 host 自动进入该证书 SAN |
| `site.certificates.<name>.zone` | 是 | 该组域名所属 DNS Zone；同组所有 SAN 须属于该 Zone 或其子域（跨 Zone 拆成多张证书） |
| `site.certificates.<name>.extra_domains` | 否 | 仅加入证书 SAN 的额外域名（如 `*.example.com` 通配符），不参与路由 |
| `site.certificates.<name>.dns.type` | 是 | 内联 DNS provider：`aliyun`（Alidns）或 `dnspod`（腾讯云 DNSPod API 2021-03-23）；旧顶层 `dns_provider` 已移除并报错提示迁移 |
| `dns.access_key_id` / `dns.access_key_secret` | 条件 | `aliyun` DNS 直接凭据（生产仅写入服务器 `site.toml`，0600，不提交仓库） |
| `dns.secret_id` / `dns.secret_key` | 条件 | `dnspod` DNS 直接凭据 |
| `dns.endpoint` | 否 | DNS API endpoint，合法 `http(s)://` URL；默认 Alidns/DNSPod 官方地址 |
| `dns.ttl` | 否 | TXT 记录 TTL，60–86400 整数，默认 600 |
| `site.certificates.<name>.deploy.driver` | 是 | 部署驱动：`aliyun-alb` 或 `local` |
| `deploy.listener_id` | 条件 | `aliyun-alb` 必填，目标 ALB HTTPS 监听 ID |
| `deploy.region` | 否 | `aliyun-alb` 可选，默认 `cn-hangzhou` |
| `deploy.default` | 否 | `aliyun-alb` 可选；同一 `listener_id` 必须有且仅有一个 `true` |
| `deploy.access_key_id` / `deploy.access_key_secret` | 条件 | `aliyun-alb` 直接凭据（上传 CAS/同步 ALB 使用） |

聚合校验规则：每个证书分组至少绑定一个站点域名；证书最终 SAN 为绑定域名（按 `site.domains` 顺序）+ `extra_domains`，去重后 1–100 个且都在 `zone` 内；同一域名不能出现在多个证书；跨站点域名/证书标识不得重复；每个存在 `aliyun-alb` 目标的 listener 必须有且仅有一个 `default = true`（不同 listener 各自独立）；`local` 不允许 `listener_id`/`region`/`default`；任一站点 `site.toml` 缺失/非法/冲突时启动记录 ERROR 并跳过自动 SSL，HTTP 站点继续运行。修改域名/证书/provider/驱动配置需重新生成站点并重启服务生效。

三种模式通过站点证书配置组合：

- **共用证书（SAN）**：多个 `[[site.domains]]` 绑定同一个 `certificate = "website"`，或在该分组添加 `extra_domains`；
- **不共用证书**：站点内多个 `[site.certificates.<name>]` 分组（或跨站点证书）；同一 listener 下 `deploy.default = true` 作为默认证书，其余绑定为 ALB 443 扩展（SNI）证书；不同 listener 各自维护默认证书；
- **泛域名证书**：`*.` 不包含主域，需一起配置；例如 `site.domains` 绑定主域、`extra_domains = ["*.example.com"]`（或直接把通配符列入额外 SAN）。

**DNS provider**

- `aliyun`：使用阿里云 Alidns `AddDomainRecord` / `DeleteDomainRecord` / `DescribeDomainInfo`；直接读取该证书 `[site.certificates.<name>.dns]` 的 `access_key_id` / `access_key_secret`；`dns.endpoint` 可覆盖默认 `https://alidns.aliyuncs.com`，`dns.ttl` 控制 TXT 记录 TTL（默认 600）。
- `dnspod`：使用腾讯云 API 3.0（`dns.endpoint` 默认 `https://dnspod.tencentcloudapi.com`，版本 `2021-03-23`，TC3-HMAC-SHA256）；`CreateRecord` 添加 TXT、`DeleteRecord` 删除（按 zone + RecordId）、`DescribeDomainList` 的 `EffectiveDNS` 查询权威 NS；直接读取该证书 `dns.secret_id` / `dns.secret_key`；`dns.ttl` 控制 TXT TTL（默认 600）。
- 缺少某证书所需凭据或调用失败只影响该证书的签发并记录该证书 ERROR，不影响其他证书、其他 provider 或站点 HTTP；凭据只存在于服务器 `site.toml`（0600，不提交仓库），不写入日志/状态文件。
- `ssl-state.json` v2 新增可选 `deploy_driver`/`deploy_region` 字段；驱动切换或 ALB region 变更时旧状态失效并重新签发（旧状态缺字段保持兼容）；`aliyun-alb` 的校验会拒绝 `local:` 前缀证书标识。

**部署驱动**

- `aliyun-alb`：新证书上传到阿里云 CAS（名称 `<siteID>-<certName>-<UTC时间>`），再按目标 `listener_id` 同步：默认证书调用 `UpdateListenerAttribute`；扩展（SNI）证书先 `AssociateAdditionalCertificatesWithListener` 关联并轮询确认 `Associated`，续期时再解绑旧证书并轮询确认移除；列表查询自动处理 `NextToken` 分页；失败时下周期重试同步不重复签发，不解绑默认证书或其他目标使用中的证书。
- `local`：固定写入 `<data>/certs/<siteID>/<certName>/fullchain.pem`（0644）与 `privkey.pem`（0600），目录强制 0700；先完整写入两个临时文件，备份旧文件后成对替换，任一步失败回滚旧文件并清理临时/备份文件；状态 `cert_identifier` 为 `local:<fullchain SHA-256>`；文件缺失/内容不匹配/私钥为空时 `Validate` 失败并触发重新签发；不调用 CAS/ALB。

**证书生命周期与状态**

1. 启动时与每 12 小时逐证书检查；单张失败不影响其他证书与网站运行。
2. 需要签发/续期时：生成 ACME 订单 → 使用该证书的 DNS provider 添加 `_acme-challenge` TXT（主域与 `*.` 多条 TXT 共存）→ 查询权威 NS 确认生效 → 完成 DNS-01 验证并清理 TXT → 生成 ECDSA P-256 私钥与 CSR → 完成订单。
3. 部署驱动 `Provision` / 本地写入/上传后，按目标复合标识 `<siteID>/<certName>` 原子写入 `data/ssl-state.json`（v2 格式，0600），再执行 `Sync`；`aliyun-alb` 旧扩展证书 ID 保存在 `previous_cert_identifier` 中直至解绑确认成功。
4. 每个目标独立记录 provider/driver 与错误；证书私钥不写入状态文件（`local` 写入固定文件，CAS 上传不经本地长期保存）。
5. 旧版 v1 单证书状态文件视为无状态并重新签发为 v2；旧 `[[certificates]]` 的裸名称状态 key 不再匹配新复合标识，会重新签发；CAS 历史证书不自动删除。
6. `acme-account.key` 与 `ssl-state.json` 均保存在 `-data` 目录（0600）。

**凭证与权限**

- 凭据直接配置在站点 `site.toml`（生产仅存服务器 `site.toml`，0600，不提交仓库），不再使用环境变量：
  - 阿里云：`[site.certificates.<name>.dns]` 的 `access_key_id`/`access_key_secret` 与 `[site.certificates.<name>.deploy]` 的 `access_key_id`/`access_key_secret`
  - 腾讯云：`[site.certificates.<name>.dns]` 的 `secret_id`/`secret_key`
- 阿里云 RAM 自定义策略所需动作：`alidns:AddDomainRecord`、`alidns:DeleteDomainRecord`、`alidns:DescribeDomainInfo`、`yundun-cert:UploadUserCertificate`、`alb:ListListenerCertificates`、`alb:UpdateListenerAttribute`、`alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`（ALB 动作资源目前为 `*`，实测限定到监听/实例 ARN 会 403）。
- 腾讯云 DNSPod 凭证需有域名记录管理权限（`CreateRecord`/`DeleteRecord`/`DescribeDomainList`）。

**HTTP→HTTPS 跳转**

当 `-base-url` 以 `https://` 开头且请求头 `X-Forwarded-Proto: http`（由 ALB 监听开启注入）时，程序返回 301（GET/HEAD）或 308（其他方法）跳转到 `-base-url` 下的同一路径与查询串；`/api/healthz` 豁免。ALB 需开启 `X-Forwarded-Proto` 与 `X-Forwarded-For`。

**测试（Let's Encrypt Staging）**

```bash
/opt/tessera/tessera -addr 127.0.0.1:18081 -data /tmp/tessera-ssl-staging \
  -config /tmp/tessera-staging-config.toml
```

使用临时 `config.toml`（`[acme] directory` 指向 Staging、`[sites] root` 指向测试站点根目录）与临时数据目录/端口；测试站点证书建议使用 `deploy.driver = "local"` 避免改动生产 ALB，验证后清理临时目录（Staging 证书不会上传 CAS）。

**说明**

- Let's Encrypt 证书有效期 90 天，续期阈值 30 天；避免频繁删除 `ssl-state.json` 触发重签。
- 证书由 Let's Encrypt 免费签发；阿里云「个人测试证书（免费版）」没有公开的自动下单接口，因此未采用。
- `go.mod`（保持 `go 1.24.0`）：`golang.org/x/crypto v0.48.0`、`github.com/BurntSushi/toml v1.6.0`、`github.com/dop251/goja v0.0.0-20250630131328-58d95d85e994`、`gorm.io/gorm v1.31.2`、`gorm.io/driver/mysql v1.6.0`、`gorm.io/driver/postgres v1.6.0`（Go 1.20 兼容；最新版的 Go 1.25 要求未采用）、`github.com/glebarez/sqlite v1.11.0`（纯 Go SQLite，`CGO_ENABLED=0` 可构建），间接依赖含 `golang.org/x/text v0.34.0`、`github.com/go-sql-driver/mysql v1.8.1`、`github.com/jackc/pgx/v5 v5.6.0`、`modernc.org/sqlite v1.23.1`。

---

## 7. CLI 与应用配置

### 7.1 命令行参数

命令行参数优先于非敏感环境变量：

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-addr` | `XF_ADDR` | `:8080` | HTTP 监听地址 |
| `-data` | `XF_DATA_DIR` | `data` | 自动 SSL 与运行数据目录（保存 `ssl-state.json`、`acme-account.key` 等）；站点 SQLite 等数据库路径由站点 `site.toml` 的 `[databases.<name>].dsn` 直接配置 |
| `-base-url` | `XF_BASE_URL` | 空 | 对外访问地址，例如 `https://example.com`；去首尾空白与末尾 `/`，非空时必须为合法 `http(s)://`（不含路径/查询/锚点），非法时启动记录 ERROR 并退出（退出码 1）。以 `https://` 开头时启用 HTTP→HTTPS 重定向 |
| `-sites-dir` | `XF_SITES_DIR` | 空 | 站点根目录覆盖项（优先级最高）；未设置时读取 `config.toml` 的 `[sites].root`，无配置时默认 `<可执行文件目录>/sites` |
| `-trust-proxy` | `XF_TRUST_PROXY` | `false` | 保留兼容参数（当前无服务端限流，不使用客户端 IP） |
| `-generate` | — | 空 | 静态生成模式：站点源目录（需同时指定 `-out`） |
| `-out` | — | 空 | 静态生成模式：输出目录 |
| `-config` | `XF_CONFIG` | 空 | 应用配置文件路径；未指定时读取**可执行文件同目录**的 `config.toml` |
| `-version` | — | — | 打印版本号后退出（优先于 `-generate`） |

自动 SSL 的 ACME 邮箱/目录只从 `config.toml` 的 `[acme]` 读取，不再通过命令行或环境变量配置。**所有 DNS provider、部署驱动凭据与数据库 DSN 直接配置在站点 `site.toml` 中**，不再使用环境变量或 `aliyun.env` 文件：

- 阿里云 DNS：`[site.certificates.<name>.dns]` 的 `access_key_id`、`access_key_secret`
- 腾讯云 DNSPod：`[site.certificates.<name>.dns]` 的 `secret_id`、`secret_key`
- 阿里云 ALB 部署：`[site.certificates.<name>.deploy]` 的 `access_key_id`、`access_key_secret`（`aliyun-alb`）
- 数据库：`[databases.<name>]` 的 `dsn` 与可选 `read_dsns`（多个 DSN 直接写入 TOML 数组）

缺少某类凭据只影响使用该 provider/driver 的证书，不影响其他证书与站点 HTTP 服务。生产环境的真实密钥只存在于服务器上的 `<sites-root>/<id>/site.toml`（权限 `0600`），**不提交到 Git/仓库**；仓库中的 `sites/<id>/site.toml` 不包含生产密钥，部署时保留或重新写入服务器 `site.toml` 的凭据字段。数据库示例：

```toml
[databases.main]
driver = "sqlite"
dsn = "file:/var/lib/tessera/data/app.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
default = true
```

> 站点 `site.toml` 含生产密钥，请设置 `chmod 600` 并确保备份安全；SQLite 目录必须可写，生产需确保 `-data` 目录可写（例如 systemd `ReadWritePaths`）。

### 7.2 `config.toml`

应用级 TOML 配置文件，默认放在**可执行文件同目录**（例如 `/opt/tessera/config.toml`），**不要放到 `/etc`**。仅包含站点根目录与 ACME 账户/目录配置，**不包含域名、证书、provider、部署驱动或 ALB 监听**：

```toml
[sites]
root = "sites"                      # 相对路径相对于 config.toml 所在目录；省略时默认 "sites"

[acme]
email = "admin@example.com"         # 可选
directory = ""                      # 留空 = Let's Encrypt 生产；测试可填 Staging
```

配置解析规则：

- 只允许 `[sites]`（`root`）与 `[acme]`（`email`、`directory`）；未知字段报错。
- 出现 `[[certificates]]`、`[alb]` 或 `[acme].region` 直接报错并提示迁移到站点 `site.toml` 的 `[[site.domains]]`／`[site.certificates.<name>]`／`[site.certificates.<name>.deploy]`。
- ACME 邮箱/目录只从本文件读取；无 `config.toml` 时使用默认值（Let's Encrypt 生产、无联系邮箱），不再读取环境变量或旧命令行参数。
- 配置文件解析/校验失败：记录 ERROR 日志；SSL 跳过自动管理，站点根目录回退默认 `<可执行文件目录>/sites`，**静态站点仍继续启动**。
- 自动 SSL 目标全部来自 `<sites-root>/*/site.toml` 的 `[site.certificates]`；没有站点配置证书时自动 SSL 关闭。
- 站点根目录优先级：`-sites-dir` / `XF_SITES_DIR` → `-config` / 同目录 `config.toml` 的 `[sites].root`（相对配置文件目录）→ 无配置时 `<可执行文件目录>/sites`。
- 修改站点域名/证书/provider/部署驱动配置后需重启服务生效（运行时热重载不会重配 SSL 管理器）。

---

### 7.3 多站点运行行为

- **启动加载**：NewSiteServer 在开始监听前扫描 `<sites-root>/*/site.toml`，为每个站点创建 runtime 并执行根目录 `index.js`（同时解析 `templates/**`）；数据库连接池延迟到首次数据库操作才打开，数据库配置/DSN 不可用不影响站点加载与静态页面。
- **Host 匹配**：请求 `Host` 规范化为小写、去端口、去末尾 `.` 后匹配 `site.toml` 的 `[[site.domains]].host`。
  - 匹配成功：由该站点 runtime 处理请求；
  - 未匹配：触发站点目录重扫（默认最多每秒一次）；仍无匹配则使用 `default = true` 站点；没有默认站点时静态返回 404、`/api/*` 返回 404 JSON。
- **静态文件**：完全由站点 JS 的 `app.static` 注册；不注册静态目录的站点静态请求走路由/notFound/404；`/api/healthz` 宿主保留。
- **共享中间件**：安全响应头（CSP、`X-Content-Type-Options`、`X-Frame-Options`、`Referrer-Policy`、`Permissions-Policy`）；可压缩文本响应自动 gzip；`-base-url` 为 `https://` 且 `X-Forwarded-Proto: http` 时，除 `/api/healthz` 外的请求 301（GET/HEAD）或 308（其他方法）跳转 HTTPS。
- **健康检查**：`GET/HEAD /api/healthz` 由宿主处理（站点 JS 注册该路径会被拒绝）；其他方法 405 `Allow: GET, HEAD`。
- **缓存策略**：JS 渲染 HTML 响应默认 `Cache-Control: no-cache`；静态 HTML `no-cache`；CSS/JS `public, max-age=31536000, immutable`；`sitemap.xml`/`robots.txt` 由 JS 路由按需设置（默认 `no-store` 或文本响应默认 `no-store`，如需缓存可由响应头覆盖）；图片/字体等 `public, max-age=604800`。

### 7.4 新增/部署一个站点

无需修改 Go 二进制：

1. 新建独立目录 `sites/<id>/`：`site.toml`（仅 Go 配置：`[site]` 含 `[[site.domains]]`/可选 `[site.certificates.<name>]`，加可选 `[databases.<name>]`）、根 `index.js`、可选 JS 模块（含内容数据模块如 `lib/site-data.js`）、可选 `templates/*.html`、可选 `static/**`（→ `public/static/**`）与可选 `public/**`（静态文件）。
2. 纯静态站点：`index.js` 只需 `app.static("/", "public");`；动态站点在 `index.js` 注册路由，用 `ctx.render` 渲染模板，可按需注册 `app.every`/`app.cron`/`app.notFound`；需要数据库时在 `site.toml` 添加 `[databases.<name>]` 并直接配置 `dsn`（可按需配置 `read_dsns`），生产真实 DSN 仅写入服务器 `site.toml`（0600，不提交仓库），并在 `index.js`/模块中使用 `async`/`await` + `app.db` / `app.db("name")` / `.read` / `.write`。
3. 生成并上传：
   ```powershell
   .\build.ps1 -Version 1.10.2
   # 或仅生成该站点：
   go run . -generate sites\<id> -out dist\sites\<id>
   ```
   将 `dist/sites/<id>/` 整体上传到服务器 `<sites-root>/<id>/`（线上示例为 `/opt/tessera/sites/<id>/`）。
4. 域名与证书：在站点 `site.toml` 的 `[[site.domains]]` 添加一个或多个路由域名；需要自动证书时添加 `[site.certificates.<name>]`（配置 `zone`、可选 `extra_domains` 通配符、内联 `[site.certificates.<name>.dns]`、`deploy`），并在对应 `[[site.domains]]` 通过 `certificate = "<name>"` 绑定；`aliyun-alb` 需配置 `listener_id`/`region`/`default`，`local` 固定写入 `<data>/certs/<siteID>/<certName>/`。将路由域名 DNS 解析到目标后重启 `tessera` 服务，SSL 管理器在启动时汇总所有站点证书目标并按需签发/部署。
5. 新站点目录上传后，未知 Host 请求触发重扫即可发现并加载（默认节流 1 秒）；重启 `tessera` 服务可立即生效并完成自动 SSL 目标汇总。若配置了 `[databases.<name>]`，在新站点服务器 `site.toml`（0600）直接写入主库 `dsn` 及可选 `read_dsns`（SQLite 路径需位于可写目录），不使用环境文件。
6. 验证：`curl -H 'Host: <新域名>' http://127.0.0.1:8080/` 与 `/api/healthz`；如使用数据库，验证 `app.db` 路由写入/查询成功，并在 `dsn` 缺失时确认静态页面仍可访问。
7. 移除站点：删除 `<sites-root>/<id>/site.toml`（或整个目录）后触发未知 Host 重扫（或重启服务），对应 runtime/watcher/定时任务/数据库连接池停止；站点不再参与 SSL 目标汇总（需重启服务生效），历史证书与 ALB 绑定不会自动删除。

---

## 8. 构建、部署与运维

### 8.1 构建

#### 一键构建（推荐）

```powershell
# Windows PowerShell（在项目根目录执行；默认版本 1.10.2）
.\build.ps1 -Version 1.10.2
```

> 程序名称为 Tessera；当前构建脚本、健康检查中的 `service` 字段与历史部署仍沿用 `xinfu-site` 这一可执行文件标识，部署时可将产物安装/重命名为 `tessera`。

脚本会：

1. 以 `CGO_ENABLED=0`、`-trimpath`、`-s -w` 构建三个平台二进制；
2. 清空并遍历 `sites\*` 中含 `site.toml` 的目录，使用 `dist\xinfu-site-windows-amd64.exe -generate sites\<id> -out dist\sites\<id>` 生成每个站点。

| 文件 | 目标平台 |
| --- | --- |
| `dist/xinfu-site-windows-amd64.exe` | Windows x64 |
| `dist/xinfu-site-linux-amd64` | Linux x64（常见云服务器） |
| `dist/xinfu-site-linux-arm64` | Linux ARM64（ARM 云主机） |
| `dist/sites/<id>/` | 每个站点的运行产物（`site.toml`、`index.js`、JS 模块、`templates/`、`public/`） |

#### 手动构建与生成

```bash
# 当前平台二进制（可执行文件名可自定义，例如 tessera）
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -X main.version=1.10.2" -o tessera .
./tessera -version

# Linux amd64 交叉编译
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 \
  go build -trimpath -ldflags "-s -w -X main.version=1.10.2" -o dist/tessera-linux-amd64 .

# 生成站点（示例站为 sites/guizhouxinfu，任意站点同理）
./tessera -generate sites/guizhouxinfu -out dist/sites/guizhouxinfu
```

> 修改模板、样式、JS 模块、字体、图片、页面处理器、`site.toml` 或 `[databases.<name>]` 配置（含主库/只读 DSN）时：重新执行 `-generate`（或 `build.ps1`）并上传站点目录即可，**不需要重新编译/上传二进制**；运行时 watcher 会重载站点配置与连接池，生产也可重启服务立即生效。修改 Go 代码（runtime、模板引擎、require、调度器、数据库 API、SSL 等）时才需要重新构建二进制。

---

### 8.2 部署目录与步骤

```text
/opt/tessera/
├── tessera                       # 编译后的单二进制（可由 dist/xinfu-site-linux-amd64 安装/改名）
├── config.toml                   # 应用配置（与可执行文件同目录，默认自动读取）
├── sites/
│   └── <id>/
│       ├── site.toml             # 站点唯一配置（含生产凭据/DSN 时 chmod 600）
│       ├── index.js              # 服务端 JS 入口（永不静态暴露）
│       ├── lib/                  # 站点 JS 模块
│       ├── templates/            # 可选：ctx.render 模板
│       └── public/               # 可选：静态资源（与 static/ 生成结果）
└── data/ 或独立 -data 目录       # SSL 状态/acme-account.key、站点 SQLite 等运行数据
```

部署/升级步骤：

1. 本地构建：`.\build.ps1 -Version <version>` 或手动 `CGO_ENABLED=0 go build`；确认目标站点产物为生成后的 `dist/sites/<id>/`（`site.toml`、`index.js`、模块、`templates/`、`public/`，不存在 `site.json` 中间产物）。
2. 安装二进制到部署目录（如 `/opt/tessera/tessera`，`chmod 755`），站点目录上传到 `<sites-root>/<id>/`（如 `/opt/tessera/sites/<id>/`）。
3. 编辑应用配置 `/opt/tessera/config.toml`（`[sites]`、`[acme]`），只包含应用级设置；域名、证书、DNS/部署凭据与数据库 DSN 都在各站点 `site.toml`。
4. 如站点使用自动 SSL/托管数据库：直接在服务器 `<sites-root>/<id>/site.toml` 写入 `[site.certificates.<name>.dns]`、`[site.certificates.<name>.deploy]` 的凭据以及 `[databases.<name>]` 的 `dsn`，设置 `chmod 600 site.toml`，不要提交仓库；不使用环境变量文件。
5. 创建可写的 `-data` 目录（如 `/var/lib/tessera/data`），启动 systemd 服务；修改站点/模板/模块后可通过热重载生效，修改二进制或 SSL 证书目标后重启服务。
6. 验证：
   - `https://<domain>/api/healthz` 返回 `version`；
   - 站点页面返回 200，未知路径 404，`/site.toml`、`/site.json`、`/index.js`、`/lib/*.js`、`/templates/*.html` 返回 404；
   - 运行日志无配置/站点/SSL/JS/模板/数据库错误；检查 `data/ssl-state.json`（如使用自动 SSL）。

### 8.3 systemd 示例

`/etc/systemd/system/tessera.service`：

```ini
[Unit]
Description=Tessera multi-site web host
After=network.target

[Service]
Type=simple
WorkingDirectory=/opt/tessera
ExecStart=/opt/tessera/tessera -addr 0.0.0.0:8080 \
  -data /var/lib/tessera/data -base-url https://example.com
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadOnlyPaths=/opt/tessera
ReadWritePaths=/var/lib/tessera/data

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now tessera
sudo systemctl status tessera
curl http://127.0.0.1:8080/api/healthz
```

> 程序默认读取可执行文件同目录的 `config.toml` 与各站点 `site.toml`；站点目录只读即可运行，运行数据写入 `-data` 目录。DNS/部署凭据与数据库 DSN 直接配置在服务器站点 `site.toml`（0600），不使用 `EnvironmentFile`/`aliyun.env`。

### 8.4 可选：Nginx 反向代理示例

```nginx
server {
    listen 80;
    server_name example.com www.example.com;
    client_max_body_size 1m;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

- 应用**不信任 `X-Forwarded-Host`**；多站点按 `Host` 路由，请保留 `proxy_set_header Host $host;`。
- 生产环境建议配合 `-base-url https://<主域名>` 开启 HTTP→HTTPS 重定向。
- 如果由 ALB/Nginx 终止 TLS，Tessera 只需监听内网端口；自动 SSL 仍可通过 `aliyun-alb` 部署驱动同步 ALB 证书，或通过 `local` 写入本地目录供 Nginx 使用。

### 8.5 数据、备份与升级

- `-data` 目录保存自动 SSL 运行数据：`ssl-state.json`（多证书状态，0600）、`acme-account.key`（ACME 账户私钥，0600）；使用 `local` 部署驱动时还包含 `certs/<siteID>/<certName>/`。站点自己的 SQLite 等数据库路径由站点 `site.toml` 的 `[databases.<name>].dsn` 决定，建议放在该目录以便统一备份和限制写权限。
- 备份：应用 `config.toml`、各站点 `site.toml`（含生产凭据时注意 `0600`，不要提交仓库）、`-data` 目录中的 SSL 状态/账户密钥/数据库文件，以及站点源码或构建产物。备份含密钥，需限制权限并安全保管。
- 升级：替换二进制/站点产物并重启服务；保留服务器站点 `site.toml` 中的生产凭据与 DSN。热重载会在 `site.toml`、站点 JS/模板/资源变化时重建 runtime，但 SSL 证书目标汇总与二进制升级仍需重启服务。

## 9. 示例站点 `sites/guizhouxinfu`

`sites/guizhouxinfu/` 是随仓库提供的完整示例站点，用于展示 Tessera 的实际用法，而不是程序核心：

- 多页面 `ctx.render` 模板渲染、JS 路由、自定义 404、动态 `sitemap.xml`/`robots.txt`；
- `async` 联系表单写入 SQLite、`app.cron` 每日清理、蜜罐/校验/超时恢复；
- `[site.settings]`、`[site] runtime_timeout`、`[databases.main].dsn` 直接配置；
- 证书分组、`aliyun` DNS 与 `aliyun-alb` 部署配置占位（生产密钥不提交仓库）；
- 响应式前端、字体子集与静态资源组织。

示例站点的页面/接口列表、联系表单约定与内容维护说明见 [`sites/guizhouxinfu/README.md`](sites/guizhouxinfu/README.md)。你可以删除该目录或复制它作为自己站点的起点。

## 10. 测试、验证与版本记录

开发/测试环境：Windows 11、Go 1.27.1；`go.mod` 声明 `go 1.24.0`。常用验证命令：

```powershell
go test ./... -count=1
go vet ./...
$env:CGO_ENABLED = "0"; go build ./...
.\build.ps1 -Version 1.10.2
```

**最近一次 v1.10.2 验证摘要**：

- 所有 DNS/部署凭据与数据库 DSN 直接配置在 `site.toml`，运行时不再读取密钥环境变量；旧 `*_env`/`dsn_env`/`read_dsn_envs` 字段按未知字段拒绝；凭据缺失只影响对应证书，错误不输出密钥/DSN；`go test ./... -count=1`、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.10.2` 通过。
- 本地冒烟：healthz `1.10.2`；示例站 6 个页面 200；`/site.toml`、`/site.json`、`/lib/site-data.js` 等 404；联系表单通过 `site.toml` 直配 SQLite DSN 成功写入。
- 生产 ECS + ALB 部署验证：systemd active、healthz `1.10.2`、页面/静态资源 200、敏感路径 404、无 warning/SSL 错误、`contact_messages` 保持 6 行、`ssl-state.json` 哈希与证书标识不变。生产服务器 `site.toml` 已写入直接凭据（0600），`aliyun.env` 已删除、systemd `EnvironmentFile=` 已移除。

完整的历史测试、各版本上线部署哈希与验证记录（含早期 v1.4.0–v1.10.1 使用 `site.json`/环境变量的历史状态）见 [`docs/verification.md`](docs/verification.md)。

### 定位与边界

- **TLS 终止不在本进程内**：Tessera 负责 ACME DNS-01 签发与证书部署（`aliyun-alb` 同步 ALB，`local` 写入目录供 Nginx 等使用）；HTTPS 流量由 ALB/Nginx 等前置层终止。Tessera 自身监听 HTTP。
- **不是 Node.js**：服务端 JS 是内嵌 goja 运行时，不提供 npm、`fs`、`process.env`、`setTimeout`/`setInterval` 或 Node 内置模块；只支持文档列出的 `app` API 与内置 `http`/`hash`/`crypto`/`jwt`/`url`。
- **数据库**：SQLite 使用纯 Go 驱动并已由示例站集成测试；MySQL/PostgreSQL 驱动已接入并通过配置/驱动选择/无网络打开测试，尚未在真实 MySQL/PostgreSQL 服务器验证读写。
- **证书能力**：阿里云 Alidns + `aliyun-alb` 为生产当前路径；腾讯云 DNSPod、自定义 DNS endpoint/TTL、`local` 部署驱动由单元/契约测试覆盖，尚未在生产实际触发签发。
- **反向代理与内置工具库**：已由单元测试、本地 `httptest` 与构建产物冒烟覆盖；示例站未启用外部上游，尚未在线上真实流量验证与第三方上游兼容性。
- **平台**：Linux arm64 仅交叉编译，未在 ARM 实机运行；启发式测试环境为 Windows 11。
- **非目标**：不提供图形化管理后台、集群编排、多节点一致性存储或包管理生态；定位是单进程多站点宿主。
