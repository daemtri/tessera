# Tessera

Tessera 是一个用 Go 编写的多站点 Web 托管服务：单二进制、TOML 配置，并内嵌常驻的服务端 JavaScript 运行时（goja）。可以用类似 Caddy / Nginx 的方式托管多个站点，同时让每个站点用 JavaScript 编写动态路由、模板页面、定时任务、数据库逻辑和反向代理。

仓库内 `sites/guizhouxinfu/` 只是一个示例站点（完整企业官网，含 SQLite 联系表单与自动证书配置），不是程序本体，可删除或替换。

## 特性

- **单二进制、多站点**：一个进程按 Host 路由多个站点；未知 Host 触发站点目录重扫，新站点默认 1 秒内自动发现。
- **目录即站点**：`sites/<id>/site.toml` 是唯一配置源（无 `site.json` 中间产物）；支持热重载，加载失败保留旧 runtime。
- **服务端 JS**：`index.js` 加载时执行一次，请求与定时任务复用同一 goja runtime；支持 `async`/`await`/Promise、模板渲染、`app.every` / `app.cron`。
- **反向代理**：`app.proxy(pattern, config)` 加载期声明，命中后 Go 直接转发（负载均衡、健康检查、重试、路径/头改写、TLS/mTLS、WebSocket/SSE、gzip、请求体限制）。
- **内置工具库**：`http`、`hash`、`crypto`、`jwt`、`url`；无需 Node.js/npm。
- **数据库**：多命名连接、读写分离（`dsn`/`read_dsns`）、GORM；支持 MySQL、PostgreSQL、SQLite（纯 Go，`CGO_ENABLED=0`）。
- **自动 SSL**：Let's Encrypt ACME DNS-01；支持阿里云 Alidns / 腾讯云 DNSPod DNS 与 `aliyun-alb` / `local` 部署驱动；到期前 30 天自动续期。
- **配置安全**：所有密钥与 DSN 直接写入站点 `site.toml`（生产文件 `0600`），不读取密钥环境变量；日志不记录请求/响应体、密钥、DSN、SQL 参数。
- **单二进制部署**：`CGO_ENABLED=0`，构建 Windows / Linux amd64 / arm64。

## 快速开始

要求 **Go 1.24+**；运行时不需要 Node.js。

```powershell
# 构建三平台二进制并生成站点产物
.\build.ps1
```

构建产物为 `dist/tessera-windows-amd64.exe`、`dist/tessera-linux-amd64`、`dist/tessera-linux-arm64` 与 `dist/sites/<id>/`（默认版本见 `build.ps1`）。本地也可以直接 `go run .`：

```powershell
# 生成并运行示例站点
go run . -generate sites\guizhouxinfu -out .\.tmp\sites\guizhouxinfu
go run . -addr 127.0.0.1:8080 -sites-dir .\.tmp\sites -data .\.tmp\data -base-url http://127.0.0.1:8080
```

打开 <http://127.0.0.1:8080>，或：

```bash
curl -H "Host: guizhouxinfu.com" http://127.0.0.1:8080/api/healthz
```

### 最小站点

`sites/hello/site.toml`：

```toml
[site]
id = "hello"
base_url = "http://hello.example.com"
default = true

[[site.domains]]
host = "hello.example.com"
```

`sites/hello/index.js`：

```js
app.static("/", "public");

app.get("/api/ping", async function (ctx) {
  return { ok: true, host: ctx.host, asset: app.assetVersion };
});

app.notFound(function (ctx) {
  return ctx.json(404, { ok: false, error: "not found" });
});
```

在 `sites/hello/public/index.html` 放一个静态首页即可；生成并运行：

```powershell
go run . -generate sites\hello -out .\.tmp\sites\hello
go run . -addr 127.0.0.1:8080 -sites-dir .\.tmp\sites -data .\.tmp\data
curl -H "Host: hello.example.com" http://127.0.0.1:8080/api/ping
```

## 工作方式

```text
sites/<id>/
├── site.toml          # 站点配置（域名、证书、设置、超时、数据库）
├── index.js           # 服务端 JS 入口（必需）
├── lib/**/*.js        # 服务端模块（可选）
├── templates/*.html   # ctx.render 模板（可选）
├── static/**          # 生成到 public/static/**（可选）
└── public/**          # 静态资源（可选，需通过 app.static 注册）
```

请求匹配站点后按优先级处理：

`/api/healthz` > `app.proxy` > 精确 HTTP 路由 > `any` 路由 > `app.static` > `app.notFound` > 404。

- 每个站点独立 runtime、事件循环、模块缓存、数据库连接池、定时任务和反向代理健康检查。
- `index.js`、依赖模块、`templates/**`、`site.toml`、`public/**` 变化自动重建 runtime；新 runtime 成功后才替换旧实例。
- `site.toml`、`index.js`、`lib/`、`templates/` 等 `public/` 之外的服务端文件永不静态暴露。

## 配置

### 应用配置 `config.toml`

默认读取可执行文件同目录的 `config.toml`（可用 `-config` 指定）：

```toml
[sites]
root = "sites"                 # 站点根目录；相对路径基于 config.toml 所在目录

[acme]
email = "admin@example.com"    # 可选
directory = ""                 # 留空使用 Let's Encrypt 生产环境
```

### 站点配置 `site.toml`

```toml
[site]
id = "demo"
base_url = "https://demo.example.com"
default = true                 # 未知 Host 的兜底站点
runtime_timeout = "2s"         # 处理器/定时任务总超时，10ms–10m

[site.settings]                # 只读配置，运行时冻结为 app.settings
apiBase = "https://api.example.com"

[[site.domains]]
host = "demo.example.com"
certificate = "website"        # 可选；绑定到证书分组

[site.certificates.website]
zone = "example.com"
extra_domains = ["*.example.com"]

[site.certificates.website.dns]
type = "aliyun"                # aliyun | dnspod
access_key_id = "..."
access_key_secret = "..."

[site.certificates.website.deploy]
driver = "aliyun-alb"          # aliyun-alb | local
listener_id = "lsn-..."
region = "cn-hangzhou"
default = true
access_key_id = "..."
access_key_secret = "..."

[databases.main]
driver = "sqlite"              # mysql | postgres | sqlite
dsn = "file:data/app.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
# read_dsns = ["..."]          # 可选只读副本
default = true
```

- 证书凭据和数据库 DSN 都直接写在 `site.toml`；生产环境仅将真实密钥保存在服务器 `site.toml`（`chmod 600`），不要提交到 Git。
- DNS provider：`aliyun` 用 `access_key_id`/`access_key_secret`，`dnspod` 用 `secret_id`/`secret_key`；可选 `endpoint`、`ttl`（60–86400，默认 600）。
- `aliyun-alb` 需要 `listener_id`；同一 `listener_id` 必须有且仅有一个 `default = true`。`local` 写入 `<data>/certs/<siteID>/<certName>/`。
- `[database]` 旧格式仍兼容（等价于名为 `default` 的默认连接）；`read_dsns` 只读轮询失败会回退主库。
- 未知字段、非法值、冲突配置在生成或启动时报错；旧环境变量字段（`*_env`、`dsn_env`、`read_dsn_envs`）已移除。

## 站点运行时

```js
const http = require("http");
const hash = require("hash");

app.static("/static", "public/static");
app.get("/", function (ctx) {
  return ctx.render("home.html", { Title: "Demo" });
});
app.get("/api/items", async function (ctx) {
  const rows = await app.db.table("items").find();
  return { items: rows };
});
app.cron("0 3 * * *", async function () {
  console.log("cleanup", hash.sha256("ok"));
});
app.proxy("/upstream", {
  match: "prefix",
  upstreams: ["http://127.0.0.1:9001"],
  healthCheck: { enabled: true, path: "/health" }
});
app.notFound(function (ctx) {
  return ctx.json(404, { ok: false, error: "not found" });
});
```

- `require` 仅支持站点内相对 `.js` 路径与内置模块；相对 `require` 只在加载阶段可用。
- 处理器 `ctx` 提供 `method`、`path`、`host`、`headers`、`query`、`body`、`bodyText`，响应助手 `ctx.render` / `ctx.json` / `ctx.text`，或直接返回 JSON 值。
- 不暴露 `fs`、`process.env`、`setTimeout`、Node 内置模块；同一站点 JS 在单事件循环中串行执行。

### 数据库 `app.db`

```js
await app.db.table("items").create({ id: 1, name: "alpha" });
const rows = await app.db.table("items").where("name = ?", "alpha").find();
const same = await app.db("main").table("items").first();
const out = await app.db.transaction(async (tx) => {
  await tx.table("items").update({ name: "beta" });
  return { ok: true };
});
```

未配置数据库时 `app.db` 为 `undefined`；连接池在首次操作时惰性打开，数据库不可用不影响静态页面与其他站点。

### 内置模块

- `require("http")`：Promise HTTP 客户端（重定向、gzip、超时、大小限制、TLS/mTLS）。
- `require("hash")`：MD5/SHA-1/SHA-256/SHA-384/SHA-512、HMAC。
- `require("crypto")`：随机数/UUID、AES-CBC/GCM、RSA/ECDSA、编码工具。
- `require("jwt")`：HS/RS/ES 签名与校验。
- `require("url")`：URL 解析、格式化与查询编码。

## 自动 SSL

- 在 `[site.certificates.<name>]` 配置域名分组，启动时汇总所有站点的证书目标。
- 使用 Let's Encrypt ACME DNS-01 签发；每 12 小时检查一次，到期前 30 天自动续期。
- 部署驱动：`aliyun-alb`（上传 CAS 并同步 ALB 默认/扩展证书）或 `local`（写入 `<data>/certs/...`，供 Nginx 等使用）。
- 缺少某张证书的凭据只影响该证书，不影响其他证书或站点 HTTP。
- 本进程不终止 TLS；HTTPS 由前置 ALB/Nginx 等负责。

## CLI

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-addr` | `TESSERA_ADDR` | `:8080` | HTTP 监听地址 |
| `-data` | `TESSERA_DATA_DIR` | `data` | SSL 状态/ACME 账户等运行数据目录 |
| `-base-url` | `TESSERA_BASE_URL` | 空 | 对外地址；`https://` 时启用 HTTP→HTTPS 重定向 |
| `-sites-dir` | `TESSERA_SITES_DIR` | 空 | 站点根目录覆盖（优先于 `config.toml`） |
| `-trust-proxy` | `TESSERA_TRUST_PROXY` | `false` | 兼容参数 |
| `-config` | `TESSERA_CONFIG` | 空 | 应用配置文件路径 |
| `-generate` / `-out` | — | 空 | 校验并生成站点到输出目录（不连接网络/数据库） |
| `-version` | — | — | 打印版本号 |

密钥/DSN 永远只从 TOML 读取，不使用环境变量。

## 构建与部署

```bash
# 当前平台二进制
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -X main.version=1.11.0" -o tessera .

# 交叉编译示例
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -o dist/tessera-linux-amd64 .

# 生成站点
./tessera -generate sites/guizhouxinfu -out dist/sites/guizhouxinfu
```

生产部署建议目录：

```text
/opt/tessera/
├── tessera
├── config.toml
├── sites/<id>/{site.toml,index.js,lib/,templates/,public/}
└── data/                 # 或通过 -data 指定独立可写目录
```

`site.toml` 含生产密钥时使用 `chmod 600`；升级时保留服务器 `site.toml` 中的凭据与 DSN。systemd 示例：

```ini
[Service]
WorkingDirectory=/opt/tessera
ExecStart=/opt/tessera/tessera -addr 0.0.0.0:8080 -data /var/lib/tessera/data -base-url https://example.com
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/tessera/data
```

## 示例站点

`sites/guizhouxinfu/` 是一个完整示例：多页面模板渲染、`sitemap.xml`/`robots.txt`、`async` 联系表单写入 SQLite、`app.cron` 清理、自动 SSL 配置占位与响应式静态资源。说明见 [`sites/guizhouxinfu/README.md`](sites/guizhouxinfu/README.md)。

## 开发

```powershell
go test ./... -count=1
go vet ./...
$env:CGO_ENABLED = "0"; go build ./...
.\build.ps1
```

## 限制

- 不负责 TLS 终止；证书通过 `aliyun-alb` 或 `local` 部署。
- 服务端 JS 不是 Node.js 运行时，不提供 npm 生态、`fs`、`process.env` 或 `setTimeout`。
- SQLite 已作为示例站集成测试；MySQL/PostgreSQL 驱动已接入，但未在真实服务器上做读写验证。
- 腾讯云 DNSPod、自定义 DNS endpoint/TTL、`local` 部署驱动由测试覆盖，尚未在生产实际签发验证。
- Linux arm64 仅交叉编译验证。
