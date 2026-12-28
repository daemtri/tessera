# Tessera

Tessera 是一个用 Rust 编写的多站点 Web 托管服务：单一可执行文件、TOML 配置、按 Host 路由多个站点。每个站点可以用服务端 JavaScript（Boa）编写路由、模板页面和定时任务，或用 WebAssembly Component（Wasmtime，WASI Preview 2）通过标准 HTTP 入口处理请求（模板与定时任务仅 JS 站点支持）。运行与构建都不依赖 Node.js。

## 特性

- **单二进制、多站点**：一个进程按 Host 路由多个站点；未知 Host 会触发站点目录重扫，新站点自动发现。
- **目录即站点**：`sites/<id>/` 就是一个完整站点，扁平 `site.toml` 是唯一配置源；支持热重载，加载失败保留旧 runtime。
- **双站点运行时**：站点入口严格互斥，只能是 `index.js`（Boa）或 `index.wasm`（Wasmtime）。
- **JS 站点**：支持 HTTP 路由、相对路径 CommonJS `require`、MiniJinja 模板渲染、静态目录、`app.every` / `app.cron` 定时任务与只读 `app.settings`。
- **Wasm 站点**：标准 WASI Preview 2 Component，单一 HTTP 入口 `wasi:http/incoming-handler@0.2.x`；网络通过标准 `wasi:sockets` / `wasi:http` 默认开放，文件系统仅显式挂载，配置通过 `wasi:config/store` 只读提供。
- **模板**：MiniJinja 自动转义，提供 `base_url`、`asset_version`、`current_path`、`canonical`、`year` 等基础变量。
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
email = ""             # 可选，供后续自动证书阶段使用
directory = ""         # 留空使用 Let's Encrypt 生产环境
```

`[acme]` 当前阶段仅解析与校验并保存，尚未执行证书签发。未知字段或非法值会在启动时报错。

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
- `[certificates.<name>]` 与 `[databases.<name>]` 的配置结构会被解析和校验（如未知字段、范围、重复项）。JS 站点的 `app.db` 当前支持默认数据库为 SQLite（Turso 引擎）的最小 CRUD 能力；证书签发/部署属于后续阶段。
- `[wasm]`、`[wasm.env]`、`[wasm.fs]` 仅允许出现在 Wasm 站点；JS 站点出现即配置错误。
- 未知字段、旧格式、非法域名或越界值会在校验时报错；跨站点重复 id/host 或多个 `default = true` 时，宿主按目录名排序让先加载者生效，其余站点拒绝加载并记录 ERROR。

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

`check` 不启动监听、不访问网络、不执行站点脚本，只校验：

- `config.toml` 与站点 `site.toml`（字段、范围、入口互斥、`id` 与目录名一致）；
- 模板文件可解析、JS 语法可编译、Wasm Component 可编译且导出符合 ABI。

支持 `--config <path>`、`--sites-dir <path>`，以及 `--site <dir>` 校验单个站点。成功输出 `check ok: <n> site(s)`，失败返回非零退出码并给出字段/站点错误路径。

```powershell
cargo run -p tessera -- check --site sites\hello
cargo run -p tessera -- --version
```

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

处理器 `ctx` 字段：`method`、`path`、`host`、`headers`、`query`、`body`（JSON 请求体解析结果，否则 `null`）、`bodyText`、`bodyError`。响应方式：

- `ctx.render(template, data?, status?)`：渲染 `templates/*.html`（MiniJinja 自动转义，自动合并基础变量，`data` 可覆盖）。
- `ctx.json(status, value, headers?)`、`ctx.text(status, text, headers?)`：指定状态码与可选响应头。
- 直接返回普通对象/数组/字符串/数字/布尔值 → 200 JSON；返回 `undefined`/`null` → 204。

模块与限制：

- `require` 仅支持站点内相对 `./` / `../` 路径与 CommonJS（`module.exports` / `exports`），解析顺序为 `<path>.js` → `<path>/index.js`；只允许在加载阶段使用，越界加载会被拒绝。
- 支持 `async`/`await`/Promise；未捕获异常返回 500，超时返回 504，站点 worker 在错误后仍可继续处理后续请求。
- 不暴露 `fs`、`process`、`Buffer`、`child_process`、`setTimeout`/`setInterval` 或 Node 内置模块；`console.log/info/warn/error` 写入宿主结构化日志。
- 当站点配置了默认数据库且驱动为 `sqlite` 时提供 `app.db`（Turso 引擎）：`app.db.exec(sql, ...args)`、`app.db.table(name).where(clause, ...args).create(rowOrRows)`、`.where(...).delete()`；调用返回 Promise，仅在请求处理器与定时任务中可用，DSN 不会暴露给 JS 或日志。
- 当前阶段尚未提供 `app.proxy`、内置模块 `require("http" | "hash" | "crypto" | "jwt" | "url")`、MySQL/PostgreSQL 运行时及完整数据库查询能力。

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

- 本进程不终止 TLS；HTTPS 由前置 ALB/Nginx 等承担。
- 配置不使用环境变量；日志不记录请求体/响应体、Authorization/Cookie、密钥、DSN 或 SQL 参数。
- 宿主拒绝路径穿越、百分号编码逃逸与符号链接逃逸；服务端文件永不静态暴露。
- 当前阶段尚未实现：完整 JS 数据库与内置工具库（阶段 2，当前仅提供默认 SQLite/Turso 的 `app.db` 最小 CRUD）、反向代理 `app.proxy`（阶段 3）、自动 SSL/ACME 签发与部署（阶段 4）。`[certificates.*]` 与 `[acme]` 目前仅完成配置解析与校验。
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
