# Tessera Rust 重构（阶段 1：核心宿主与双运行时）设计

**状态：** 已完成需求澄清与设计确认，待用户审阅  
**日期：** 2026-12-28  
**范围：** 第 1 阶段（核心宿主 + JS/Wasm 站点运行时）；后续阶段见文末路线图

---

## 1. 目标

用 Rust 完全重写 Tessera 宿主，产出单一 `tessera` 可执行文件。宿主同时支持两种站点，且每个站点只能是其中一种：

- 根目录有 `index.js`：JS 站点，使用 **Boa** 引擎执行服务端 JavaScript；
- 根目录有 `index.wasm`：Wasm 站点，使用 **Wasmtime** 执行，通过单一 HTTP 入口响应请求。

第 1 阶段交付可独立运行、可测试的核心宿主：多站点 Host 路由、TOML 配置、静态文件、MiniJinja 模板、热重载、站点发现、JS 站点运行时、Wasm 站点运行时（含能力隔离）、健康检查与基础 CLI。现有 Go 实现不要求兼容；本阶段完成后仓库只保留 Rust 实现并移除 Go 代码与构建。

## 2. 非目标（本阶段不做）

- JS 内置模块 `http` / `hash` / `crypto` / `jwt` / `url` 与 `app.db`：阶段 2。
- 反向代理 `app.proxy`：阶段 3。
- 自动 SSL（ACME、DNS provider、ALB/local 部署驱动）：阶段 4。
- 现有示例站 `sites/guizhouxinfu` 迁移与生产切换：阶段 5。
- 内置 TLS 终止；HTTPS 由前置 ALB/Nginx 等承担。
- 跨平台交叉编译流水线；`build.ps1` 构建当前宿主平台，Linux 构建在 Linux 上进行。

## 3. 技术栈与 Workspace

- Rust stable（当前环境 1.100，MSVC 工具链）
- Tokio + Axum/Hyper：HTTP 服务与异步运行时
- Boa 0.22：JS 引擎（纯 Rust）
- Wasmtime 52 + `wasmtime-wasi`：Wasm 运行时（纯 Rust，WASI preview1）
- MiniJinja：HTML 模板引擎（纯 Rust）
- `toml` + `serde`：配置解析
- `clap`：CLI
- `tracing`：结构化日志
- `notify`：文件系统变更监听
- `reqwest` + rustls（Wasm HTTP capability 客户端；也在后续阶段复用于代理/ACME）
- `tokio::net`（Wasm TCP/UDP socket capability）
- `sha2`：`asset_version` 计算；`mime_guess`：静态文件类型
- `thiserror` / `anyhow`：错误类型与 CLI 错误上下文

Cargo workspace 结构：

```text
Cargo.toml                         # workspace
crates/
  tessera-config/                  # config.toml / site.toml 解析、校验、默认值
  tessera-template/                # MiniJinja 加载、渲染上下文、自动转义
  tessera-js/                      # Boa 运行时、站点事件循环、CommonJS 加载、app/ctx
  tessera-wasm/                    # Wasmtime 引擎/模块缓存、ABI、WASI、能力隔离、资源限制
  tessera-host/                    # 站点 registry、Host 路由、静态文件、热重载、HTTP 中间件、CLI 校验
  tessera/                         # 唯一 binary：参数解析、启动、信号与组件装配
```

依赖方向：`tessera` → `tessera-host` → `tessera-js` / `tessera-wasm` / `tessera-template` / `tessera-config`；各运行时 crate 不实现 HTTP 路由或站点发现。

## 4. 应用配置与 CLI

### 4.1 `config.toml`

默认读取可执行文件同目录的 `config.toml`；`--config <path>` 可显式指定（文件不存在/解析失败时启动失败）。配置文件不存在且未显式指定时使用默认值。

```toml
[server]
listen = "0.0.0.0:8080"       # HTTP 监听地址
base_url = ""                 # 可选；全局对外地址，用于 HTTP→HTTPS 重定向
data_dir = "data"             # SSL 状态、ACME 账户、每站点 Wasm 数据目录等的根
trust_proxy = false           # 保留兼容配置

[sites]
root = "sites"                # 相对 config.toml 所在目录

[acme]
email = ""                    # 可选
directory = ""                # 留空 = Let's Encrypt 生产环境
```

- 未知字段、非法地址、非法 URL 在启动时报错并退出码 1。
- 仅允许 `[server]`、`[sites]`、`[acme]`；`[acme]` 在第 1 阶段只解析保存，阶段 4 使用。
- **不使用环境变量读取任何配置**（非敏感与敏感均走 CLI/TOML）。
- HTTP→HTTPS 重定向目标：若 `[server] base_url` 以 `https://` 开头则用它；否则若匹配站点的 `base_url` 为 `https://` 则用站点地址；两者都非 https 则关闭重定向。请求带 `X-Forwarded-Proto: http` 时，除 `/api/healthz` 外的 GET/HEAD 返回 301，其他方法返回 308。

### 4.2 CLI

```text
tessera [serve] [OPTIONS]
tessera check [OPTIONS]
tessera --version
```

`serve`（默认子命令）参数：

| 参数 | 覆盖配置项 |
| --- | --- |
| `--config <path>` | 配置文件路径（默认 `<可执行文件目录>/config.toml`） |
| `--listen <addr>` | `server.listen` |
| `--sites-dir <path>` | `sites.root`（优先级最高） |
| `--data-dir <path>` | `server.data_dir` |
| `--base-url <url>` | `server.base_url` |
| `--trust-proxy` | `server.trust_proxy` |

`check`：不启动监听、不访问网络、不执行站点脚本；校验 `config.toml`、指定/全部站点的 `site.toml`、入口互斥规则、模板文件可解析、JS 语法可编译（不执行）、Wasm 模块可编译且导出符合 ABI；任一项失败返回非零退出码。支持 `--config`、`--sites-dir`、`--site <path>`（校验单个站点目录）。

## 5. 站点模型与 `site.toml`

### 5.1 目录约定

```text
sites/<id>/
├── site.toml            # 必需；扁平的站点配置
├── index.js             # JS 站点入口（与 index.wasm 互斥）
├── index.wasm           # Wasm 站点入口（与 index.js 互斥）
├── lib/**/*.js          # JS 站点的相对模块（可选）
├── templates/*.html     # MiniJinja 模板（可选）
└── public/**            # 静态资源（可选，需 app.static 注册）
```

- 每站点可写数据不在站点目录内，而位于 `<data_dir>/sites/<id>/`（Wasm `data:` 挂载与阶段 2 数据库可放置于此）。
- 站点目录名必须等于 `site.toml` 的 `id`，匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`。
- 必须且只能存在 `index.js` 或 `index.wasm` 之一；同时存在或都不存在时站点配置/加载失败。
- 服务端文件（`site.toml`、`index.js`、`lib/`、`templates/`、`index.wasm` 等）永不静态暴露。
- 不再保留静态生成器/复制步骤；站点目录直接运行，`tessera check` 负责离线校验。

### 5.2 扁平化 `site.toml`

```toml
id = "guizhouxinfu"
base_url = "https://guizhouxinfu.com"
default = true
runtime_timeout = "2s"

[settings]
apiBase = "https://api.example.com"

[[domains]]
host = "guizhouxinfu.com"
certificate = "website"

[[domains]]
host = "www.guizhouxinfu.com"
certificate = "website"

[certificates.website]
zone = "guizhouxinfu.com"
extra_domains = ["*.guizhouxinfu.com"]

[certificates.website.dns]
type = "aliyun"
access_key_id = "..."
access_key_secret = "..."

[certificates.website.deploy]
driver = "aliyun-alb"
listener_id = "lsn-..."
region = "cn-hangzhou"
default = true
access_key_id = "..."
access_key_secret = "..."

[databases.main]
driver = "sqlite"
dsn = "file:data/app.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
read_dsns = []
default = true
max_open_conns = 10
max_idle_conns = 5
conn_max_lifetime = "30m"
conn_max_idle_time = "5m"

# 仅 Wasm 站点允许出现 [wasm]、[wasm.env]、[wasm.fs]；JS 站点出现即报错
```

字段与校验规则：

- 必填：`id`、`base_url`、至少一个 `[[domains]]`。
- `base_url` 必须是合法 `http(s)://` URL，主机必须在 `domains` 中，不能包含查询/锚点/用户信息。
- `default` 可选布尔，默认 false；全局最多一个站点 `default = true`。
- `runtime_timeout` 可选 Go 风格 duration 字符串（如 `"2s"`、`"500ms"`），默认 `2s`，范围 `10ms–10m`。
- `[settings]` 可选任意嵌套 TOML 表，运行时转成 JSON 兼容值并深度冻结。
- `[[domains]]` 仅允许 `host`（必填，精确域名、小写、去末尾点、不支持通配符/IP/协议/端口）与 `certificate`（可选）；跨站点同一 host 不允许重复。
- `[certificates.<name>]`：名称匹配 `^[a-z][a-z0-9_-]{0,31}$`；`zone` 必填非通配符域名；`extra_domains` 可选非空字符串数组；SAN = 绑定该证书的域名（按 `domains` 声明顺序）+ `extra_domains`，去重后 1–100 个且都在 `zone` 或其子域；同一域名不能属于多个证书；每个证书至少绑定一个域名。
- `[certificates.<name>.dns]`：`type` 必填 `aliyun` | `dnspod`；`aliyun` 用 `access_key_id`/`access_key_secret`，`dnspod` 用 `secret_id`/`secret_key`；可选 `endpoint`（合法 http(s) URL）、`ttl`（60–86400，默认 600）；跨 provider 字段混用报错；凭据允许为空，阶段 4 运行时缺失只影响该证书。
- `[certificates.<name>.deploy]`：`driver` 必填 `aliyun-alb` | `local`；`aliyun-alb` 必填 `listener_id`，可选 `region`（默认 `cn-hangzhou`）、`default`（布尔）、`access_key_id`/`access_key_secret`；`local` 仅允许 `driver`；同一 listener 同站点最多一个 `default = true`（全局唯一性在启动聚合时校验）。
- `[databases.<name>]`：`driver` 必填 `mysql` | `postgres` | `sqlite`；`dsn` 直接配置（非空、无控制字符）、`read_dsns` 可选非空不重复 DSN 数组；`default` 可选；连接池/时长规则与默认值同上；连接名匹配 `^[a-z][a-z0-9_]{0,31}$` 且不能是保留名（`table/raw/exec/transaction/read/write/connection/name/length/prototype/constructor/call/apply/bind/arguments/caller/toString/valueOf/hasOwnProperty/__proto__`）；单连接未写 `default` 自动为默认，显式 `default = false` 则不自动；最多一个 `default = true`。
- 密钥/DSN 只存在 `site.toml`（生产 `chmod 600`）；不支持任何 `*_env`/`dsn_env` 等环境变量字段；未知字段一律报错。
- 旧 Go 格式（`[site]` 嵌套等）不兼容，解析时报错并提示新扁平格式。

## 6. 宿主行为

### 6.1 启动、站点发现与路由

- 启动时扫描 `<sites-root>/*/site.toml`，按目录名排序逐个校验和加载站点；站点配置无效或入口加载失败时记录 ERROR 并跳过该站点（有效配置但入口加载失败时保留该站点的 Host 映射，返回 503）；重复 `id`/重复 host/多个 `default=true` 时先加载者生效并记录 ERROR。
- `/api/healthz` 为宿主保留：`GET/HEAD` 返回 `{"ok":true,"service":"tessera","version":"<version>","time":"<RFC3339>"}`；其他方法 405 `Allow: GET, HEAD`。
- Host 匹配：Host 头转小写、去端口与末尾点；匹配 `domains[].host`。未匹配时触发站点目录重扫（最多每秒一次），仍无匹配则用 `default=true` 站点；无默认站点时非 API 返回纯文本 404，`/api/*` 返回 JSON 404 `{"ok":false,"error":"接口不存在"}`。
- `/api`、`/api/*` 不走静态回退；未命中返回 JSON 404。
- 站点目录删除/失效时移除其 Host 路由并停止 runtime/watcher。

### 6.2 中间件与限制

- 中间件顺序：请求 ID/日志上下文 → Host 规范化 → `/api/healthz` → HTTP→HTTPS 重定向 → Host 路由 → 站点处理。
- 基础响应头：`X-Content-Type-Options: nosniff`、`X-Frame-Options: SAMEORIGIN`、`Referrer-Policy: strict-origin-when-cross-origin`；站点响应可覆盖。
- 文本响应按 `Accept-Encoding` 支持 gzip（流式响应不整体缓冲）。
- 宿主级错误：`/api/*` 返回 JSON `{"ok":false,"error":"..."}`；非 API 返回纯文本。错误不泄露内部路径、密钥、DSN、SQL 参数或请求/响应体。
- 监听请求体上限：JS/Wasm 站点入口请求体超过 1 MiB 返回 413 JSON（非 API 返回纯文本）；JS/Wasm 响应体超过 16 MiB 返回 500 通用错误。
- 日志：`tracing` 字段包含 site、method、host、path、status、duration；不记录 body、Authorization/Cookie、查询串敏感值、密钥、DSN、SQL 参数。
- 信号：Ctrl-C/SIGTERM 触发优雅关闭：停止监听、watcher、站点定时器/Wasm 实例、等待在途请求完成（有界超时后退出）。

### 6.3 静态文件

- 仅 JS 站点通过 `app.static(prefix, dir)` 注册；`prefix` 以 `/` 开头、非空、不能是 `/api` 前缀、禁止 `?`/`#`/`\`/NUL/`..`/`//`；`dir` 是相对站点根目录的现有目录，拒绝绝对路径、反斜杠、`..` 与符号链接逃逸。
- 同一前缀重复注册报错；请求按最长前缀边界匹配，命中后不回退更短前缀。
- 只允许 `GET`/`HEAD`（其他方法 405 `Allow: GET, HEAD`）；拒绝目录列表。
- 解析顺序：精确文件 → `<path>/index.html` → `<path>.html`；路径含 `..`/反斜杠/NUL 拒绝；通过 `cap-std`/安全目录句柄读取，禁止逃逸站点根目录。
- 响应带 `Content-Type`（`mime_guess`）、`ETag`（基于文件 mtime+size 或内容哈希）、`Last-Modified`，支持 `If-None-Match`/`If-Modified-Since` 返回 304；`Cache-Control` 默认：HTML `no-cache`，其余 `public, max-age=3600`（示例站/站点响应头可覆盖）。
- 服务端文件即使注册 `app.static("/", ".")` 也永不读取/暴露。

### 6.4 模板（MiniJinja）

- 每站点加载 `templates/*.html`；模板名必须是 `templates/` 下 `.html` 相对文件名（不允许 `..`/路径分隔符/反斜杠/NUL）。
- Autoescape 开启；模板错误返回 500 通用 JSON/文本并记录 ERROR（含模板名，不含渲染数据）。
- `ctx.render(template, data, status?)` 自动合并基础变量（处理器传入的 data 覆盖基础变量）：
  - `base_url` = 站点 `base_url`
  - `asset_version` = `public/**` 全部文件按相对路径排序后的 SHA-256 前 16 位十六进制（无 `public/` 时为空串）
  - `current_path` = `ctx.path`
  - `canonical` = `base_url` 去尾斜杠 + `current_path`
  - `year` = 当前 UTC 年份
- 模板提供 `|safe` 等 MiniJinja 内置过滤器；不再提供 Go 模板语法兼容；示例站模板在阶段 5 重写。

### 6.5 热重载与发现

- 使用 `notify` 递归监听站点根目录 + 站点根目录（用于发现新站点/删除）；事件 200ms debounce。
- 每站点监听：`site.toml`、入口文件、`lib/**/*.js`、`templates/**/*.html`、`public/**`。
- 变化后重新读取 `site.toml`、校验入口互斥、构建新 runtime（重新编译/加载 JS 或 Wasm、模板），成功才原子替换 `Arc<SiteRuntime>`；失败保留旧 runtime，同一失败指纹只记录一次 ERROR，直到文件状态再次变化。
- 旧 runtime 在所有在途请求释放 `Arc` 后停止定时器/释放 Wasm 实例。
- `site.toml` 的 domain/cert 变化在阶段 1 只影响 Host 路由；证书目标聚合在阶段 4 接入。

## 7. JS 站点运行时（Boa）

### 7.1 执行模型

- 每个 JS 站点一个独立 worker 线程，持有 Boa `Context`；请求、定时任务、加载/重载命令在该线程串行执行。
- 宿主通过 `tokio::sync::mpsc` 投递请求与定时消息，结果经 oneshot 返回；站点线程用 `recv` 等待事件，执行期间不阻塞其他站点。
- 加载阶段 `index.js` 同步执行；随后才允许注册完成并开始处理请求。
- Promise/job queue：处理器返回 Promise 时挂起该请求，站点线程继续驱动 Boa job queue/等待宿主异步结果（阶段 2 的 DB/HTTP 通过同一机制接入）；请求总超时到期后取消宿主操作并返回 504，迟到结果丢弃。
- 资源限制：单次处理器/定时任务/加载受 `runtime_timeout` 约束；使用 Boa 的运行时限制/中断机制停止同步死循环；请求体 1 MiB、响应体 16 MiB 上限。

### 7.2 `app` API（加载阶段可注册）

- `app.baseURL`：站点 `base_url` 字符串。
- `app.assetVersion`：`public/**` 摘要。
- `app.settings`：`site.toml [settings]` 的 JS 值，深度冻结（对象/数组只读），未配置为 `{}`。
- `app.static(prefix, dir)`：见 6.3；仅在加载阶段调用，否则抛错。
- `app.get/post/put/patch/delete/head/options/any(path, handler)`：精确路径匹配；`path` 以 `/` 开头，不含 `?`/`#`/`\`/NUL/`..`；重复注册同方法路径报错；`/api/healthz` 保留不可注册。
- `app.notFound(handler)`：加载阶段注册一个函数；用于非 `/api` 的 GET/HEAD 未命中路由/静态；`/api/*` 未命中固定 JSON 404。
- `app.every(ms, handler)`：`ms` 为 >=1 有限整数；首次等待 `ms` 后执行，之后间隔 `ms`；回调无参数，可返回 Promise；同站点串行不重叠；单次执行受 `runtime_timeout` 限制。
- `app.cron("分 时 日 月 周", handler)`：5 段本地时间 cron（`*`、列表、范围、步长；日/周同时限制时任一匹配；Vixie 语义）；非法表达式加载失败；回调规则同 `app.every`。
- 阶段 1 不提供 `app.proxy`、`app.db` 与内置 `http/hash/crypto/jwt/url` 模块（阶段 2/3 加入）。

### 7.3 请求处理器与响应

`handler(ctx)`，`ctx` 字段：

| 字段 | 说明 |
| --- | --- |
| `method` | 大写请求方法 |
| `path` | 请求路径 |
| `host` | 规范化 Host（小写、去端口） |
| `headers` | 小写键 → 字符串；同名多值以 `, ` 连接 |
| `query` | 查询参数键 → 首个值字符串 |
| `body` | `Content-Type: application/json` 且解析成功时的 JS 值；否则 `null` |
| `bodyText` | 原始请求体文本（UTF-8，替换非法字节） |
| `bodyError` | JSON 解析失败错误字符串，否则空串 |

响应助手：

- `ctx.render(templateName, data?, status?)`：返回 HTML 响应；默认 `Content-Type: text/html; charset=utf-8`、`Cache-Control: no-cache`。
- `ctx.json(status, value, headers?)`：JSON 响应；默认 `Content-Type: application/json; charset=utf-8`、`Cache-Control: no-store`。
- `ctx.text(status, text, headers?)`：文本响应；默认 `text/plain; charset=utf-8`、`Cache-Control: no-store`。
- 处理器直接返回普通 JS 对象/数组/字符串/数字/布尔 → 200 JSON；返回 `undefined`/`null` → 204；返回响应助手对象 → 按其响应发送。
- 状态码必须 200–599 整数；越界或非法 headers 视为处理器错误。
- 路由优先级：精确方法路由 > `any` 路由 > 静态目录 > `app.notFound` > 根静态 404.html / 纯文本 404（阶段 3 的反向代理将插在路由之前）。

### 7.4 模块与错误

- `require`：仅支持相对 `./`/`../` 路径与 CommonJS（`module.exports`/`exports`）；解析顺序 `<path>.js` → `<path>/index.js`；加载文件必须在站点根目录内（真实路径校验）；仅加载阶段允许相对 `require`；每 runtime 模块缓存，循环引用返回部分 exports。
- 不暴露 `process`、`process.env`、`fs`、`Buffer`、`child_process`、原始 socket、`setTimeout`/`setInterval`、Node 内置模块；提供 `console.log/info/warn/error` 映射到 `tracing`（含 site/phase/route，截断/不记录 body 与密钥）。
- 未捕获异常/Promise reject/非法返回/getter 抛错/序列化失败：记录 ERROR（站点、路由、错误摘要），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`（非 API 路径返回纯文本 500）；超时返回 504 JSON `{"ok":false,"error":"处理超时"}`（非 API 返回纯文本 504）。
- 加载失败（语法、执行异常、注册冲突、模板错误）时新 runtime 不替换旧 runtime；首次加载失败保留该站点 Host 并返回 503。

## 8. Wasm 站点运行时（Wasmtime）

### 8.1 生命周期与 ABI

- 入口固定 `<site>/index.wasm`；加载时用共享 `wasmtime::Engine` 编译模块并缓存；模块必须导出线性内存 `memory` 与函数：
  - `tessera_alloc(req_len: u32) -> u32`
  - `tessera_handle(req_ptr: u32, req_len: u32) -> i32`
  - `tessera_response_ptr() -> u32`
  - `tessera_response_len() -> u32`
- 每站点一个 worker 线程持有一个持久 `Store`/`Instance`，请求间状态保留；实例 trap/超时/热重载后销毁，后续请求重新实例化；若实例化/启动函数失败，站点返回 503。
- 加载时校验导出符号与类型、必需内存、未知导入（仅允许 `wasi_snapshot_preview1` 与 `tessera`）；不合法则加载失败。

**二进制帧协议（全小端）：**

- 通用字段：`str/bytes` = `u32 len` + 原始字节；`headers` = `u32 count` + 重复 (`name`, `value`) 字节串。
- 请求帧 `TSRQ`（宿主 → guest）：
  - `magic[4] = "TSRQ"`、`version u8 = 1`、`flags u8 = 0`、`reserved u16 = 0`
  - `method`（str）、`target`（str，path + `?query`）、`headers`、`body`（bytes）
- 响应帧 `TSRS`（guest → 宿主）：
  - `magic[4] = "TSRS"`、`version u8 = 1`、`status u16`、`reserved u8 = 0`
  - `headers`、`body`
- 调用流程：宿主读取请求体（≤1 MiB）→ 编码 `TSRQ` → 调用 `tessera_alloc(req_len)` 并在 guest 内存写入请求帧（检查越界/零指针）→ 调用 `tessera_handle(ptr,len)`；返回值非 0 或 trap 时返回 500 通用错误；返回 0 后调用 `tessera_response_ptr/len` 读取 `TSRS` 帧（≤16 MiB）并校验 magic/version/status/headers 后写回 HTTP 响应。
- 响应头过滤 hop-by-hop 头并重算 `Content-Length`；非法头名/值、状态码不在 100–599 视为 guest 错误返回 500；不向客户端暴露 trap 细节。

### 8.2 能力配置（文件系统/环境隔离，网络默认开放）

```toml
[wasm]
max_memory_bytes = 67108864       # 默认 64 MiB；StoreLimits 限制线性内存
fuel = 50000000                   # 可选；未设置则不设 fuel 上限，仍受 runtime_timeout 约束

[wasm.env]                        # 显式注入；不继承宿主环境变量
APP_ENV = "production"

[wasm.fs]
mounts = [
  # site:<rel> 相对站点目录；强制 writable=false；路径必须存在且不得越界
  { guest = "/public", path = "site:public", writable = false },
  # data:<rel> 相对每站点数据目录 <data_dir>/sites/<id>/；目录自动创建；可写
  { guest = "/data", path = "data:cache", writable = true },
]
```

能力规则：

- **文件系统**：通过 WASI preview1 preopen dir 暴露；只允许 `site:<相对路径>`（只读，`writable=true` 报配置错误）与 `data:<相对路径>`（映射到 `<data_dir>/sites/<id>/`，可读写）；禁止空 `guest`、重复 `guest`、`..`、绝对 host 路径与任意宿主机路径；挂载目录 canonicalize 后必须位于对应根内；符号链接/`..` 逃逸由 WASI/cap-std 拒绝。
- **网络**：默认完全开放，不设目标/地址/端口白名单，不拦截私有/回环/链路本地/云元数据 IP，不限制协议类别；支持出站/监听 TCP、UDP 与 DNS 解析。WASI 上下文启用网络（`inherit_network`/地址解析），并通过 `tessera` 宿主导入暴露 TCP/UDP socket 与 HTTP(S) 便捷能力（见 8.3、8.4）。仅保留资源上限（`runtime_timeout`、内存、请求/响应体上限）与 TLS 证书校验，避免错误配置导致进程失控。
- **环境变量**：仅 `[wasm.env]` 字符串键值，禁止从宿主进程环境读取/透传。
- **标准 I/O 与 WASI**：WASI preview1 提供 clock/random/stdout/stderr；stdin 为空；stdout/stderr 捕获到 `tracing`（单请求 ≤64 KiB，截断并标记）；不提供 args/environment（除显式 env）与预打开目录（除显式 mounts）。
- **资源限制**：线性内存 ≤ `max_memory_bytes`；`runtime_timeout` 通过 Wasmtime epoch 中断（后台 10ms tick）与可选 fuel 共同限制每次调用（含实例化/start）；响应体 ≤16 MiB；超时返回 504 通用错误并销毁实例，trap 返回 500 通用错误并销毁实例。

### 8.3 出站 HTTP capability ABI

宿主导入模块名为 `tessera`，提供无目标限制（无白名单、无私网拦截）的 HTTP(S) 便捷能力：

- `http_request(req_ptr: u32, req_len: u32) -> i32`
  - 读取 guest 内存中的 `THRQ` 请求帧：`magic="THRQ"`、`version=1`、`flags u8=0`、`reserved u16=0`、`method`、`url`（绝对 URL）、`headers`、`body`；
  - 返回 0 表示成功（响应帧保存在宿主侧，可能是任意 HTTP 状态码），非 0：`1` 帧非法、`2` 网络/TLS 错误、`3` 超时、`4` 响应过大；
  - 允许任意 `http`/`https` 目标（含本地/内网地址）；强制 TLS 证书校验；重定向最多 5 次；禁止非 http(s) scheme、CR/LF 头注入与 hop-by-hop 头；请求/响应受 `runtime_timeout`、1 MiB 请求体与 16 MiB 响应体上限约束。
- `http_response_len() -> u32`：成功时返回响应帧字节数，失败返回 0。
- `http_response_read(dst_ptr: u32, dst_len: u32) -> i32`：将响应帧复制到 guest 内存，返回复制字节数；越界返回负值。响应帧为 `THRS`：`magic="THRS"`、`version=1`、`status u16`、`reserved u8=0`、`headers`、`body`。
- 每次 `http_request` 覆盖上一个响应槽；guest 需在下一次 `http_request` 前通过 `http_response_read` 读取；宿主不调用 guest 导出函数进行重入分配。

### 8.4 TCP/UDP socket capability ABI

宿主导入模块 `tessera` 提供阻塞式、无目标/地址/端口限制的 TCP/UDP/DNS 能力；fd 为宿主维护的每实例句柄表，实例销毁时全部关闭；每次操作受当前操作剩余 `runtime_timeout` 约束，超时返回负错误码。地址参数为 guest 内存中的 UTF-8 host（域名/IP/空串），端口为 `u32`：

- `tcp_connect(host_ptr: u32, host_len: u32, port: u32) -> i32`：连接远端，返回 fd（≥0）或负错误码；
- `tcp_listen(host_ptr: u32, host_len: u32, port: u32) -> i32`：绑定并监听（`0.0.0.0:0` 等由 host 解析），返回 fd；
- `tcp_accept(fd: i32) -> i32`：接受连接并返回新 fd；
- `tcp_send(fd: i32, ptr: u32, len: u32) -> i32`：发送字节，返回写入字节数或负错误码；
- `tcp_recv(fd: i32, ptr: u32, len: u32) -> i32`：读取字节，`0` 表示 EOF，负值为错误；
- `udp_bind(host_ptr: u32, host_len: u32, port: u32) -> i32`：绑定 UDP socket，返回 fd；
- `udp_send_to(fd: i32, host_ptr: u32, host_len: u32, port: u32, ptr: u32, len: u32) -> i32`：发送 UDP 数据报，返回发送字节数或负错误码；
- `udp_recv_from(fd: i32, ptr: u32, len: u32, addr_ptr: u32, addr_cap: u32, port_ptr: u32) -> i32`：接收数据报，写入来源地址（UTF-8 字符串）与端口指针，返回字节数或负错误码；
- `socket_close(fd: i32) -> i32`：关闭 TCP/UDP fd。

DNS 在 `tcp_connect`/`udp_send_to` 内部由宿主解析；不限制 IPv4/IPv6、回环、内网、链路本地或元数据地址；不限制端口与绑定地址；不暴露原始 IP 包/ICMP。负错误码至少区分非法参数/句柄、DNS/连接/IO 错误、超时；具体数值由测试固定并记录在实现文档。

## 9. 安全、日志与错误处理

- 配置解析/校验错误、站点加载错误、请求错误均使用 `tracing` 结构化记录；只记录安全摘要（错误分类、站点、路由/路径、耗时），不记录密钥/DSN/请求体/响应体。
- 文件路径统一使用规范化 + 根目录限制；静态、模板、JS require、Wasm mounts 均拒绝逃逸。
- WASM 默认不挂载文件系统、不继承环境变量；网络默认开放（无目标限制）；`[wasm]`/`[wasm.env]`/`[wasm.fs]` 出现在 JS 站点为校验错误。
- 所有 JS/Wasm 入口超时和响应大小均有硬限制；超时/陷阱后不污染下一次请求或其他站点。
- 配置校验错误在 `check` 中返回非零并输出明确字段路径；运行时单站点损坏不影响其他站点。

## 10. 测试与验收标准

- **配置/站点模型**：新扁平 `site.toml` 合法/非法用例（entry 互斥、id=目录名、domains/certificates/db/wasm 字段、重复 host/id/default、未知字段、旧格式拒绝、`site.toml` 600 权限不检查但文档要求）。
- **宿主**：Host 路由、默认站点、未知 Host 重扫、healthz、重定向、错误 JSON/纯文本、静态路径穿越/符号链接/304/clean URL、模板渲染与自动转义、热重载成功替换/失败保留旧 runtime/删除站点清理。
- **JS/Boa**：加载期注册限制、同步/异步/模板返回、状态码/headers、`require` 相对路径与越界拒绝、缓存/循环、定时任务与超时中断、单站点互斥、多站点隔离、JS 语法错误保留旧 runtime、请求/响应大小限制。
- **Wasm/Wasmtime**：使用 WAT/测试模块覆盖 `TSRQ`/`TSRS` 200/404/header/body 回显、非法帧/越界/trap/超时/超大响应、`index.js`+`index.wasm` 互斥；WASI 读写挂载隔离（site 只读、data 可写、逃逸拒绝）、`[wasm.env]` 不继承宿主环境；本地 TCP/UDP echo 测试覆盖 socket capability（连接/监听、收发、DNS/回环/内网不受限、超时/非法句柄）；HTTP capability 帧与错误码；内存/fuel/epoch 限制、实例 trap 后重建。
- **CLI/构建**：`tessera check` 校验成功/失败；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace` 全部通过；Go 代码、模块、构建脚本依赖全部移除，仓库仅由 Cargo 构建。

## 11. 后续阶段路线图

- **阶段 2**：JS `app.db`（sqlx 连接池、读写分离、查询/事务 API）与内置 `http`/`hash`/`crypto`/`jwt`/`url`。
- **阶段 3**：反向代理 `app.proxy`（负载均衡、健康检查、重试、改写、TLS/mTLS、WebSocket/SSE、gzip、请求体限制）。
- **阶段 4**：自动 SSL（ACME DNS-01、AliDNS/DNSPod、ALB/local 部署、状态持久化）。
- **阶段 5**：重写示例站到 MiniJinja/新 JS API，更新 README/部署脚本/systemd，生产 ECS 切换到 Rust `tessera`，删除旧 Go 源码与构建产物。
