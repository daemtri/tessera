# Tessera

Tessera 是一个用 Rust 编写的多站点 Web 托管服务：单一可执行文件、TOML 配置、按 Host 路由多个站点。每个站点可以用服务端 JavaScript（Boa）编写路由、模板页面和定时任务，或用 WebAssembly Component（Wasmtime，WASI Preview 2）通过标准 HTTP 入口处理请求（模板与定时任务仅 JS 站点支持）。运行与构建都不依赖 Node.js。

## 特性

- **单二进制、多站点**：一个进程按 Host 路由多个站点；未知 Host 会触发站点目录重扫，新站点自动发现。
- **目录即站点**：`sites/<id>/` 就是一个完整站点，扁平 `site.toml` 是唯一配置源；支持热重载，加载失败保留旧 runtime。
- **双站点运行时**：站点入口严格互斥，只能是 `index.js`（Boa）或 `index.wasm`（Wasmtime）。
- **JS 站点**：支持 HTTP 路由、相对路径 CommonJS `require`、MiniJinja 模板渲染、静态目录、`app.every` / `app.cron` 定时任务与只读 `app.settings`。
- **Wasm 站点**：标准 WASI Preview 2 Component，单一 HTTP 入口 `wasi:http/incoming-handler@0.2.x`；网络通过标准 `wasi:sockets` / `wasi:http` 默认开放，文件系统仅显式挂载，配置通过 `wasi:config/store` 只读提供。
- **模板**：MiniJinja 自动转义，提供 `base_url`、`asset_version`、`current_path`、`canonical`、`year` 等基础变量。
- **自动 SSL**：通过 ACME DNS-01 自动签发与续期证书，支持 Aliyun/DNSPod DNS 与 Aliyun ALB/local 部署（见“自动 SSL”）。
- **安全**：所有密钥与 DSN 直接写在 `site.toml`（生产文件建议 `0600`），不从环境变量读取配置；日志不记录请求/响应体、Authorization/Cookie、密钥、DSN 或 SQL 参数。
- **资源限制**：请求体上限 1 MiB、响应体上限 16 MiB；每个站点的处理器/定时任务/实例调用受 `runtime_timeout`（默认 2s，范围 10ms–10m）约束。

## 快速开始

要求 **Rust 1.98+**（edition 2024）；运行时不需要 Node.js。

```powershell
# 方式一：直接使用 Cargo 构建（产物为 target/release/tessera 或 tessera.exe）
cargo build --release --locked

# 方式二：构建当前平台并复制到 dist/
.\build.ps1
```

`build.ps1` 只构建当前宿主平台：Windows 输出 `dist/tessera-windows-amd64.exe`，Linux/macOS 输出 `dist/tessera-<os>-<arch>`。加 `-DebugMode` 可构建 debug 版本并复制 debug 二进制。

### 最小站点

`sites/hello/site.toml`：

```toml
id = "hello"
base_url = "http://hello.example.com"
default = true

[settings]
greeting = "hello"

[[domains]]
host = "hello.example.com"
```

`sites/hello/index.js`：

```js
app.static("/", "public");

app.get("/api/ping", function (ctx) {
  return { ok: true, host: ctx.host, greeting: app.settings.greeting };
});
```

在 `sites/hello/public/index.html` 放一个静态首页即可。运行并访问：

```powershell
cargo run -p tessera -- --sites-dir sites --data-dir data --listen 127.0.0.1:8080
curl -H "Host: hello.example.com" http://127.0.0.1:8080/api/ping
```

宿主保留健康检查接口 `GET /api/healthz`：

```bash
curl -H "Host: hello.example.com" http://127.0.0.1:8080/api/healthz
```

## 工作方式

```text
sites/<id>/
├── site.toml          # 站点配置（域、设置、运行时等）
├── index.js           # JS 站点入口（与 index.wasm 互斥）
├── index.wasm         # Wasm 站点入口（与 index.js 互斥）
├── lib/**/*.js        # JS 站点相对模块（可选）
├── templates/*.html   # MiniJinja 模板（可选）
└── public/**          # 静态资源（可选，需 app.static 注册）
```

每站点可写数据位于 `<data_dir>/sites/<id>/`，不放入站点目录。`site.toml`、`index.js`、`index.wasm`、`lib/`、`templates/` 等服务端文件永不静态暴露。

请求按 Host 匹配站点；`/api/healthz` 为宿主保留接口。JS 站点内部优先级：精确方法路由 > `any` 路由 > `app.static` > `app.notFound` > 根静态挂载 `404.html` / 纯文本 404；`/api/*` 未命中固定返回 JSON 404。

- 每个站点拥有独立 worker 线程与 runtime；同一站点的请求与定时任务串行执行，站点间互不影响。
- 每个站点监听 `site.toml`、入口文件、`lib/**/*.js`、`templates/**/*.html`、`public/**`；变化后构建新 runtime，成功才原子替换旧实例，失败保留旧 runtime 并记录日志。
- 新站点目录或未知 Host 会自动触发重扫；仅当站点目录或 `site.toml` 被删除时才移除其路由。`site.toml` 无效、重载冲突或新 runtime 启动失败时保留旧配置/旧 runtime 并记录 ERROR；首次加载时运行时不健康仍保留该站点 Host 映射并返回 503，配置无效则跳过该站点。

## 配置

配置只来自 CLI 与 TOML 文件，不读取环境变量。

### 应用配置 `config.toml`

默认读取可执行文件同目录的 `config.toml`，也可以用 `--config` 指定：

```toml
[server]
listen = "0.0.0.0:8080"
base_url = ""          # 可选；为 https:// 时对 X-Forwarded-Proto: http 请求做 HTTPS 重定向
data_dir = "data"      # 运行数据根目录
trust_proxy = false    # 保留兼容配置

[sites]
root = "sites"         # 站点根目录；相对 config.toml 所在目录

[acme]
email = ""             # 可选，ACME 账户联系邮箱
directory = ""         # 留空使用 Let's Encrypt 生产环境
```

`[acme]` 供自动 SSL 使用（见“自动 SSL”）：`directory` 为空时使用 Let's Encrypt 生产目录，也可指向 staging/测试目录。非法字段或取值会在启动时报错。

### 站点配置 `site.toml`

使用扁平格式，旧式 `[site]` 嵌套写法会直接报错：

```toml
id = "demo"                 # 必须与站点目录名一致
base_url = "https://demo.example.com"
default = false             # 未知 Host 的兜底站点；全局最多一个 true
runtime_timeout = "2s"      # 处理器/定时任务/实例调用超时，10ms–10m

[settings]                  # 只读配置：JS 中冻结为 app.settings
apiBase = "https://api.example.com"

[[domains]]
host = "demo.example.com"   # 精确域名，小写，不支持通配符/IP/端口
# certificate = "website"   # 可选，绑定证书分组
```

- 必填字段为 `id`、`base_url` 和至少一个 `[[domains]]`；`base_url` 的主机必须在 `domains` 中。
- `[settings]` 支持任意嵌套 TOML 表，运行时转为 JSON 兼容值并深度冻结。
- `[databases.<name>]` 的配置结构会被解析和校验（如未知字段、范围、重复项）。JS 站点的 `app.db` 当前支持默认数据库为 SQLite（Turso 引擎）的最小 CRUD 能力。
- `[certificates.<name>]` 配置自动 SSL 证书分组，结构见下方“证书配置”。
- `[wasm]`、`[wasm.env]`、`[wasm.fs]` 仅允许出现在 Wasm 站点；JS 站点出现即配置错误。
- 未知字段、旧格式、非法域名或越界值会在校验时报错；跨站点重复 id/host 或多个 `default = true` 时，宿主按目录名排序让先加载者生效，其余站点拒绝加载并记录 ERROR。

### 证书配置

在站点 `site.toml` 中通过 `[[domains]]` 的 `certificate` 字段绑定证书分组，并声明该分组的 DNS 与部署方式：

```toml
[[domains]]
host = "demo.example.com"
certificate = "website"

[[domains]]
host = "www.example.com"
certificate = "website"

[certificates.website]
zone = "example.com"                # 必填；证书域名所属 DNS 根域
extra_domains = ["*.example.com"]   # 可选；追加到 SAN，非空且必须在 zone 内

[certificates.website.dns]
# 凭据只能内联写在 site.toml；不支持环境变量或 CLI 参数
type = "aliyun"                     # aliyun 或 dnspod
access_key_id = "<aliyun-ak-id>"             # 占位符，勿提交真实凭据
access_key_secret = "<aliyun-ak-secret>"     # 占位符
# endpoint = "https://alidns.aliyuncs.com"    # 可选；覆盖默认 API 地址
# ttl = 600                                   # 可选；60–86400，默认 600
# DNSPod 写法：
# type = "dnspod"
# secret_id = "<dnspod-secret-id>"
# secret_key = "<dnspod-secret-key>"
# endpoint = "https://dnspod.tencentcloudapi.com"  # 可选；覆盖默认 API 地址

[certificates.website.deploy]
driver = "aliyun-alb"               # aliyun-alb 或 local
listener_id = "<alb-listener-id>"   # aliyun-alb 必填
region = "cn-hangzhou"              # 可选；默认 cn-hangzhou
default = true                      # 是否设为该 listener 的默认证书
access_key_id = "<aliyun-ak-id>"             # aliyun-alb 内联凭据（占位符）
access_key_secret = "<aliyun-ak-secret>"     # 占位符

# local 部署只允许 driver 字段：
# [certificates.website.deploy]
# driver = "local"
```

- 证书名需匹配 `^[a-z][a-z0-9_-]{0,31}$`；每个证书至少绑定一个 `[[domains]]` 域名，SAN 为绑定域名（声明顺序）加 `extra_domains` 去重，且所有域名必须在 `zone` 内。
- `[certificates.<name>.dns].type`：`aliyun` 使用 `access_key_id`/`access_key_secret`，`dnspod` 使用 `secret_id`/`secret_key`，混用字段会报错；`endpoint` 为可选的 HTTP(S) API 地址，`ttl` 范围 60–86400（默认 600）。凭据缺失仅在需要为该目标签发时报错，不影响其余目标。
- `[certificates.<name>.deploy]`：`aliyun-alb` 需要 `listener_id` 与内联 `access_key_id`/`access_key_secret`，可选 `region`、`default`（默认 `false`）；`local` 仅允许 `driver = "local"`，出现其他字段会报错。
- 同一 ALB `listener_id` 在所有站点中必须恰好有一个 `default = true`（`local` 不参与），由 `tessera check` 全局校验。

## CLI

```text
tessera [serve] [OPTIONS]
tessera check [OPTIONS]
tessera --version
```

`serve` 是默认子命令。`serve` 参数：

| 参数 | 覆盖配置项 | 说明 |
| --- | --- | --- |
| `--config <path>` | — | 配置文件路径，默认 `<可执行文件目录>/config.toml` |
| `--listen <addr>` | `server.listen` | HTTP 监听地址 |
| `--sites-dir <path>` | `sites.root` | 站点根目录 |
| `--data-dir <path>` | `server.data_dir` | 运行数据目录 |
| `--base-url <url>` | `server.base_url` | 对外地址 |
| `--trust-proxy` | `server.trust_proxy` | 保留兼容开关 |

`serve` 在启动 HTTP 监听的同时，会在后台运行自动 SSL 巡检任务（见“自动 SSL”）；若全局证书配置无效（如某 ALB listener 的默认证书数量不是 1），只记录 ERROR 并跳过自动 SSL，HTTP 服务继续启动。

`check` 不启动监听、不访问网络、不执行站点脚本、不签发证书，只校验：

- `config.toml` 与站点 `site.toml`（字段、范围、入口互斥、`id` 与目录名一致）；
- 模板文件可解析、JS 语法可编译、Wasm Component 可编译且导出符合 ABI；
- 多站点扫描时额外校验全局证书规则：每个存在 `aliyun-alb` 目标的 ALB listener 必须恰好一个 `default = true`（`local` 不参与）；`--site` 单站点模式只校验站点自身配置，不判断跨站点 listener 规则。

支持 `--config <path>`、`--sites-dir <path>`，以及 `--site <dir>` 校验单个站点。成功输出 `check ok: <n> site(s)`，失败返回非零退出码并给出字段/站点错误路径。

```powershell
cargo run -p tessera -- check --site sites\hello
cargo run -p tessera -- --version
```

## 自动 SSL

`tessera serve` 会读取所有站点的 `[certificates.<name>]` 目标并在后台自动维护证书；目标为空时不启动该任务。

- **巡检与续期**：启动后立即巡检一次，之后每 12 小时巡检一次；证书在到期前 30 天内，或域名列表、部署驱动、ALB region、已记录状态变化，或部署校验失败时自动重新签发（仅修改 `zone`、`ttl`、`endpoint` 不会触发重签）。配置变更后需重启生效。
- **ACME DNS-01**：使用 `[acme].email`（可选）与 `[acme].directory`（为空即 Let's Encrypt 生产目录）创建或复用账户；为每个域名添加 `_acme-challenge` TXT 记录后，向 zone 的权威 NS 逐个查询并取交集等待生效。无论签发成功、失败、超时还是进程关闭，本次添加的 TXT 记录都会在独立超时内清理（清理失败时记录 WARN 并继续）。
- **账户密钥**：`<data_dir>/acme-account.key` 为 PKCS#8 PEM（ECDSA P-256，权限 `0600`）；已有密钥直接复用并与旧 Go 版格式兼容，存在时永不覆盖，解析失败只报错并跳过签发。
- **状态文件**：`<data_dir>/ssl-state.json`（v2），按 `<site>/<cert>` 记录域名、证书标识、到期/签发时间及部署信息；兼容旧版缺失字段，文件损坏或版本不符时按空状态重试。
- **local 部署**：原子写入 `<data_dir>/certs/<site>/<cert>/fullchain.pem`（`0644`）与 `privkey.pem`（`0600`），目录权限 `0700`；只写文件，不触发 Nginx/Caddy reload。
- **aliyun-alb 部署**：上传证书到 CAS 后同步 ALB listener 的默认证书或 SNI 扩展证书，轮询等待生效，并清理不再被使用的旧 `previous` 证书；CAS 历史证书不删除。
- **失败隔离**：单个证书/目标失败只记录 ERROR 并在下个巡检周期重试，不影响其他目标，也不退出 HTTP 服务；凭据缺失仅在使用该目标时报错。
- **全局校验**：所有 `aliyun-alb` 目标按 `listener_id` 分组，每个 listener 必须恰好一个 `default = true`（`local` 不参与）。`tessera check` 离线校验该规则并在失败时返回非零；`serve` 遇到无效全局配置只禁用自动 SSL，HTTP 仍正常提供服务。

## JS 站点运行时

```js
const util = require("./lib/util");

app.static("/static", "public");

app.get("/", function (ctx) {
  return ctx.render("home.html", { title: "Demo" });
});

app.get("/api/ping", async function (ctx) {
  return { ok: true, host: ctx.host, path: ctx.path, version: app.assetVersion };
});

app.every(60000, function () {
  console.log("tick", util.describe("ok"));
});

app.cron("0 3 * * *", function () {
  console.log("cleanup");
});

app.notFound(function (ctx) {
  return ctx.text(404, "Not Found");
});
```

`app` API（均在加载阶段注册）：

- `app.baseURL`、`app.assetVersion`（`public/**` 内容摘要前 16 位十六进制）、`app.settings`（`[settings]` 的深度冻结对象）。
- `app.get` / `app.post` / `app.put` / `app.patch` / `app.delete` / `app.head` / `app.options` / `app.any(path, handler)`：精确路径匹配；`/api/healthz` 保留。
- `app.static(prefix, dir)`：挂载站点内静态目录；仅 `GET`/`HEAD`，支持 clean URL（`<path>`、`<path>/index.html`、`<path>.html`）与 `ETag`/`Last-Modified`/304。
- `app.every(ms, handler)` 与 `app.cron("分 时 日 月 周", handler)`：5 段本地时间 cron；同站点串行不重叠，单次执行受 `runtime_timeout` 限制。
- `app.notFound(handler)`：用于非 `/api` 的 `GET`/`HEAD` 未命中请求；未注册时回退根静态挂载（前缀 `/`）的 `404.html`（404、HTML、`Cache-Control: no-cache`，HEAD 无 body），否则纯文本 404。
- `app.proxy(pattern, config)`：加载阶段注册纯配置反向代理，命中后由宿主直接转发，不执行 JS 路由/静态/notFound，不消耗 `runtime_timeout`，也不受 JS 1 MiB 请求体/16 MiB 响应体限制；`/api/healthz` 与 HTTP→HTTPS 重定向仍由宿主优先处理。

### 反向代理 `app.proxy`

```js
app.proxy("/api", {
  match: "prefix",              // exact | prefix | regex，默认 prefix
  methods: ["GET", "POST"],     // 可选；缺省匹配标准 HTTP 方法
  upstreams: [
    "http://127.0.0.1:9001",
    { url: "http://127.0.0.1:9002/base", weight: 2, backup: false }
  ],
  loadBalancer: "weightedRoundRobin", // roundRobin | weightedRoundRobin | leastConn | random
  healthCheck: {
    enabled: true,
    path: "/health",
    intervalMs: 5000,
    timeoutMs: 2000,
    unhealthyAfter: 3,
    healthyAfter: 2,
    expectedStatus: [200]
  },
  rewrite: {
    stripPrefix: "/api",
    pathRegex: "^/v1/(.*)$",
    replacement: "/$1",
    addPrefix: "",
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
  tls: {
    insecureSkipVerify: false,
    serverName: "",
    caPem: "",
    clientCertPem: "",
    clientKeyPem: ""
  },
  websocket: true,
  streaming: { flushIntervalMs: -1 },
  compression: { gzip: false },
  maxBodyBytes: 10 * 1024 * 1024,
  errorResponse: { status: 502, body: "Bad Gateway", headers: {} },
  basicAuth: {
    realm: "Restricted",          // 可选；默认 Restricted
    users: { admin: "change-me" } // 可选；多用户映射
  }
});
```

- `basicAuth` 可选，用于给代理路由增加 HTTP Basic Auth：`{ realm?, users: { 用户名: 密码 } }`，`users` 非空、用户名不得含 `:` 或控制字符、密码不得含 CR/LF/NUL、`realm` 默认 `Restricted`（可安全放入 quoted-string 的 ASCII）；凭据也可放在 `app.settings` 中。命中路由后、读取请求体/Upgrade/连接上游前验证 `Authorization: Basic ...`，失败返回 401 `Unauthorized` 与 `WWW-Authenticate: Basic realm="..."`、`Cache-Control: no-store`；认证成功默认移除客户端 `Authorization` 再转发上游，需要向后端传认证头时用 `headers.request.set/add` 显式覆盖；日志不记录凭据，生产环境应通过 HTTPS/ALB 提供传输加密。

- `app.proxy` 仅可在加载阶段调用；`pattern` 必须以 `/` 开头且不含 `?`/`#`/NUL；同一站点重复 pattern 报错。配置必须是纯数据对象（支持 `app.settings` 的冻结对象），函数、symbol、bigint、undefined、非有限数字、循环引用、嵌套过深/配置过大均导致加载失败；非法配置（未知字段、非法 URL/正则/Header/TLS PEM 等）直接导致站点加载失败，热重载失败时保留旧代理。
- 路由匹配：`methods` 缺省只匹配标准方法；`exact` 优先，其次最长 `prefix`（按路径边界，`/api` 不匹配 `/api2`），最后按注册顺序匹配 `regex`。匹配使用百分号解码后的路径，含反斜杠、NUL、`..` 路径段或非法编码时不会转发；代理优先于 JS 路由、静态目录和 `app.notFound`。
- 路径改写依次执行 `stripPrefix` → `pathRegex`/`replacement` → `addPrefix` → 拼接上游基础路径；查询支持 `remove`/`set`/`add`。请求/响应 Header 支持 `remove`/`set`/`add`，自动移除 hop-by-hop 头及 `Connection` 列出的头、`Proxy-*`，维护 `X-Forwarded-For`/`X-Forwarded-Proto`/`X-Forwarded-Host`，并支持 `preserveHost`/`host` 控制上游 `Host`。
- 上游可选 `backup` 与 `weight`；健康检查在后台探测并在连续失败/成功后切换主备与熔断；重试支持配置方法、状态码、线性退避，重试时在 `maxBodyBytes` 内缓冲并重放请求体；`connectMs`/`responseMs`/`idleMs` 分别约束建连+TLS、等待响应头、响应体空闲读取。
- `maxBodyBytes` 默认 10 MiB，超限返回 413 JSON `{"ok":false,"error":"请求内容过大"}`；超时、连接失败、无可用上游等返回 `errorResponse`（默认 502 `Bad Gateway`），可自定义状态码/正文/Header。
- `tls` 支持自签跳过校验（`insecureSkipVerify`）、自定义根证书（`caPem`）、SNI/校验名覆盖（`serverName`）与 mTLS 客户端证书（`clientCertPem`/`clientKeyPem` 必须成对提供）；PEM 在加载阶段校验，错误与日志不输出私钥/PEM 内容。
- `websocket` 默认允许 HTTP Upgrade 双向流式隧道，设为 `false` 返回 426；响应体流式转发、不聚合，`streaming.flushIntervalMs` 控制刷新（默认 `-1` 立即刷新，正数按间隔合并，`0` 不启用周期刷新）。`compression.gzip=false` 时删除上游 `Accept-Encoding` 并交给宿主外层 gzip 压缩，`true` 时透传协商并避免双重压缩。
- 热重载成功时新请求立即使用新代理规则，旧健康检查停止；旧在途代理请求（含 SSE/WebSocket）按旧规则优雅完成，随后释放旧资源；热重载失败保留旧 runtime 与旧代理。代理日志记录站点、pattern、上游 URL、方法、路径与错误摘要，但不记录查询串、请求/响应体、Authorization/Cookie、完整 Header 或 TLS 私钥。

处理器 `ctx` 字段：`method`、`path`、`host`、`headers`、`query`、`body`（JSON 请求体解析结果，否则 `null`）、`bodyText`、`bodyError`。响应方式：

- `ctx.render(template, data?, status?)`：渲染 `templates/*.html`（MiniJinja 自动转义，自动合并基础变量，`data` 可覆盖）。
- `ctx.json(status, value, headers?)`、`ctx.text(status, text, headers?)`：指定状态码与可选响应头。
- 直接返回普通对象/数组/字符串/数字/布尔值 → 200 JSON；返回 `undefined`/`null` → 204。

模块与限制：

- `require` 仅支持站点内相对 `./` / `../` 路径与 CommonJS（`module.exports` / `exports`），解析顺序为 `<path>.js` → `<path>/index.js`；只允许在加载阶段使用，越界加载会被拒绝。
- 支持 `async`/`await`/Promise；未捕获异常返回 500，超时返回 504，站点 worker 在错误后仍可继续处理后续请求。
- 不暴露 `fs`、`process`、`Buffer`、`child_process`、`setTimeout`/`setInterval` 或 Node 内置模块；`console.log/info/warn/error` 写入宿主结构化日志。
- 当站点配置了默认数据库且驱动为 `sqlite` 时提供 `app.db`（Turso 引擎）：`app.db.exec(sql, ...args)`、`app.db.table(name).where(clause, ...args).create(rowOrRows)`、`.where(...).delete()`；调用返回 Promise，仅在请求处理器与定时任务中可用，DSN 不会暴露给 JS 或日志。
- 当前阶段尚未提供内置模块 `require("http" | "hash" | "crypto" | "jwt" | "url")`、MySQL/PostgreSQL 运行时及完整数据库查询能力。

## Wasm 站点运行时

站点入口 `index.wasm` 必须是 WebAssembly Component，并导出标准接口 `wasi:http/incoming-handler@0.2.x`；核心模块或缺少该导出的组件会被拒绝。组件在站点 worker 线程中的持久实例里运行，请求间状态保留；trap、失败、超时或热重载后实例销毁并在下一次请求重建。

Wasm 站点的 `site.toml` 可额外配置：

```toml
[wasm]
max_memory_bytes = 67108864     # 默认 64 MiB
fuel = 50000000                 # 可选；未设置时不设 fuel 上限（仍受 runtime_timeout 约束）

[wasm.env]                      # 显式注入，不继承宿主环境变量
APP_ENV = "production"

[wasm.fs]
mounts = [
  # 相对站点目录；强制只读，writable = true 会报错；路径必须存在且不得越界
  { guest = "/public", path = "site:public", writable = false },
  # 相对 <data_dir>/sites/<id>/；目录自动创建；默认只读，writable = true 时可写
  { guest = "/data", path = "data:cache", writable = true },
]
```

标准 WASI Preview 2 能力：

- **`wasi:http`**：通过 `wasi:http/incoming-handler` 接收请求；`wasi:http/outgoing-handler` 可访问任意 `http`/`https` 目标（含本地/内网），强制 TLS 证书校验。请求体由宿主完整读入内存后分发（上限 1 MiB，超出返回 413），Wasm 响应体也在返回前完整收集到内存（上限 16 MiB，超出返回 500）；WASI 流类型仅在组件内部使用。
- **`wasi:sockets`（默认开放、无限制）**：TCP 连接/监听/接受、UDP 收发与 DNS 解析均可用；不设目标、地址或端口白名单，不拦截回环/私有/链路本地地址；仅保留资源上限与超时保护，不提供原始 IP 包/ICMP。
- **`wasi:filesystem`（默认不挂载）**：只允许通过 `[wasm.fs].mounts` 显式挂载。`site:<相对路径>` 只读（`writable = true` 报配置错误）；`data:<相对路径>` 映射到 `<data_dir>/sites/<id>/`（目录自动创建），默认只读，仅当显式 `writable = true` 时授予读写权限；`guest` 路径必须以 `/` 开头，禁止 `..`、绝对宿主路径和重复挂载，规范化后必须位于对应根目录内。
- **`wasi:config/store`（只读）**：绑定 `wasi:config/store@0.2.0-rc.1`，将扁平 `[settings]` 暴露给组件，仅提供 `get` / `get-all` 读取接口。嵌套表用 `.` 连接键名（如 `database.host`），布尔值为 `true`/`false`，数字为十进制文本，数组与叶表值使用紧凑 JSON 字符串；未配置 `[settings]` 时为空 store，修改后热重载的新实例读取新值。
- **环境变量**：仅注入 `[wasm.env]`，不读取或透传宿主进程环境变量。
- **其他**：`wasi:cli`、`wasi:clocks`、`wasi:random`、`wasi:io` 标准接口已链接；无启动参数，stdin 为空，stdout/stderr 捕获到日志（单请求 ≤64 KiB，超出截断并标记）；`wasi:cli/terminal-*` 接口已链接，但捕获的 stdout/stderr 报告为非终端，因此 `get-terminal-*` 返回 none（不提供交互终端）。
- **资源限制**：线性内存受 `max_memory_bytes` 限制；`fuel` 可选，设置时实例化与每个请求前重置为该预算并在耗尽时 trap，未设置时不设 fuel 上限（仍受 `runtime_timeout` 约束）；实例化/初始化与请求处理受 `runtime_timeout` 限制（epoch 中断）。请求处理超时返回 504，实例化/初始化或重建失败/超时返回 503，trap、显式 fuel 耗尽或响应超限返回 500；失败后实例被销毁并在下一次请求重建，错误不会污染后续请求或其他站点。

## 安全与限制

- 本进程不终止 TLS；HTTPS 由前置 ALB/Nginx 等承担，自动 SSL 只负责签发/续期并将证书部署到 ALB 或本地文件。
- 配置不使用环境变量；日志不记录请求体/响应体、Authorization/Cookie、密钥、DSN 或 SQL 参数；证书私钥、ACME 账户密钥、AK/SK（`access_key_secret`/`secret_key`）等凭据不会写入日志。
- 宿主拒绝路径穿越、百分号编码逃逸与符号链接逃逸；服务端文件永不静态暴露。
- 当前阶段尚未实现：完整 JS 数据库与内置工具库（阶段 2，当前仅提供默认 SQLite/Turso 的 `app.db` 最小 CRUD）。
- 服务端 JS 不是 Node.js 运行时，不提供 npm 生态、`fs`、`process.env` 或 `setTimeout`。
- `build.ps1` 仅构建当前平台，不提供跨平台交叉编译流水线。

## 构建与部署

```powershell
# 构建当前平台 release 二进制（生成 target/release/tessera 或 tessera.exe）
cargo build --release --locked

# 构建并复制当前平台二进制到 dist/（Unix 上使用 pwsh ./build.ps1）
.\build.ps1

# debug 版本（target/debug 与 dist/）
.\build.ps1 -DebugMode
```

生产部署建议目录：

```text
/opt/tessera/
├── tessera
├── config.toml
├── sites/<id>/{site.toml,index.js|index.wasm,lib/,templates/,public/}
└── data/                 # 或通过 --data-dir 指定独立可写目录
```

`site.toml` 含生产密钥时使用 `chmod 600`。systemd 示例：

```ini
[Service]
WorkingDirectory=/opt/tessera
ExecStart=/opt/tessera/tessera --config /opt/tessera/config.toml --listen 0.0.0.0:8080 --data-dir /var/lib/tessera/data
Restart=on-failure
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/tessera/data
```

## 示例站点

仓库内 `sites/guizhouxinfu/` 是已迁移到新扁平 `site.toml`、MiniJinja 模板与 `public/` 静态目录的完整示例站点（多页面、静态资源、SQLite 联系表单与定时清理），可直接用 `tessera check --site` 校验并运行。

## 开发

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
```

技术栈：Rust（edition 2024）、Tokio、Axum/Hyper、Boa、Wasmtime + wasmtime-wasi/-http/-config、Turso（SQLite）、MiniJinja、TOML/serde、clap、notify、tracing。
