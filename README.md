# Tessera

Tessera 是一个用 Rust 编写的多站点 Web 托管服务：单一可执行文件、TOML 配置、按 Host 与可选 URL 路径前缀路由多个站点。每个站点可以用服务端 JavaScript（Boa）编写路由、模板页面和定时任务，或用 WebAssembly Component（Wasmtime，WASI 0.3 异步）通过标准 HTTP 入口处理请求（Wasm 站点可选导出定时任务 tick；模板渲染仍仅 JS 站点支持）。运行与构建都不依赖 Node.js。

## 特性

- **单二进制、多站点**：一个进程按 Host 与可选挂载路径前缀路由多个站点（同一域名下可平级挂载多个站点）；未知 Host 会触发站点目录重扫，新站点自动发现。
- **目录即站点**：`sites/<id>/` 就是一个完整站点，扁平 `site.toml` 是唯一配置源；支持热重载，加载失败保留旧 runtime。
- **双站点运行时**：站点入口严格互斥，只能是 `index.js`（Boa）或 `index.wasm`（Wasmtime）。
- **JS 站点**：支持 HTTP 路由、相对路径 CommonJS `require` **与原生 ESM `import`/`export`**（按文件语法自动识别，可混用）、内置模块 `http` / `hash` / `crypto` / `jwt` / `url`、MiniJinja 模板渲染、静态目录、`app.every` / `app.cron` 定时任务与只读 `app.settings`。
- **Wasm 站点**：WASI 0.3 异步 Component，HTTP 入口 `wasi:http/service@0.3.0`（异步 `wasi:http/handler@0.3.0`）；网络通过标准 `wasi:sockets` / `wasi:http` 默认开放，文件系统仅显式挂载，配置通过 `wasi:config/store` 只读提供；数据库通过自定义异步 WIT `tessera:database@0.1.0`（`async func` + `stream<row>`）与 JS 站点共享同一套 `[databases]` SQLite/MySQL/PostgreSQL 运行时；站点级共享 KV 通过异步 `tessera:shared-kv@0.1.0` 在同站点 HTTP worker 与调度 worker 间共享（纯内存、可按站点配置容量/TTL/淘汰）；可选导出 `tessera:scheduler/handler@0.1.0` 的异步 `tick(now-ms: u64)`，按 `[wasm] schedule_interval` 周期执行后台任务；支持 `[wasm] workers = N`（1–32，默认 1）并行处理请求，`workers > 1` 时定时任务由独立调度 worker 执行。
- **模板**：MiniJinja 自动转义，提供 `base_url`、`asset_version`、`current_path`、`canonical`、`year` 等基础变量。
- **前端声明式 UI**：与模板引擎互相独立的单页应用方案；`frontend/index.js` 用纯 JS（`html` Proxy 标签工厂 + Signal + `model` 双向绑定 + 客户端路由）声明组件，站点加载时自动校验与版本化打包，支持 CSR、SPA 与同构 SSR + 水合，不依赖 Node.js。
- **自动 SSL**：通过 ACME DNS-01 / HTTP-01 / TLS-ALPN-01 自动签发与续期证书，支持 Aliyun/DNSPod DNS 与 Aliyun ALB/local 部署；证书按域名（host）绑定并可由同域名的无证书路径站点共享；配置 `server.https_listen` 后由本地部署证书直接对外提供 HTTPS（见“自动 SSL”）。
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
├── frontend/          # 前端 SPA（可选，独立于模板引擎）
│   ├── index.js       # ESM 入口，默认导出根组件函数
│   └── index.css      # 可选全局样式
└── public/**          # 静态资源（可选，需 app.static 注册）
```

每站点可写数据位于 `<data_dir>/sites/<id>/`，不放入站点目录。`site.toml`、`index.js`、`index.wasm`、`lib/`、`templates/`、`frontend/` 等服务端文件永不静态暴露；`frontend/` 中只有经版本化前端管线提供的编译产物可通过 `/_tessera/frontend/...` 访问。

请求按 Host 与挂载路径匹配站点（精确 Host 组 > 单层通配 Host 组 > `default` 根兜底，同组内最长路径前缀优先，详见“同域名路径挂载站点”）；`/api/healthz` 与 ACME 验证路径为宿主保留接口，优先于 HTTPS 重定向与站点路由。JS 站点内部优先级：精确方法路由 > `any` 路由 > `app.static` > `app.notFound` > 根静态挂载 `404.html` / 纯文本 404；`/api/*` 未命中固定返回 JSON 404。

- 每个站点拥有独立 worker 线程与 runtime；同一站点任意时刻只有一段 JS 在串行执行，但请求或定时任务等待异步 `http` 时其他请求与定时任务仍可继续推进，站点间互不影响。
- 每个站点监听 `site.toml`、入口文件、`lib/**/*.js`、`templates/**/*.html`、`frontend/**`、`public/**`；变化后构建新 runtime，成功才原子替换旧实例，失败保留旧 runtime 并记录日志。
- 新站点目录或未知 Host 会自动触发重扫；仅当站点目录或 `site.toml` 被删除时才移除其路由。`site.toml` 无效、重载冲突或新 runtime 启动失败时保留旧配置/旧 runtime 并记录 ERROR；首次加载时运行时不健康仍保留该站点 Host 映射并返回 503，配置无效则跳过该站点。

## 配置

配置只来自 CLI 与 TOML 文件，不读取环境变量。

### 应用配置 `config.toml`

默认读取可执行文件同目录的 `config.toml`，也可以用 `--config` 指定：

```toml
[server]
listen = "0.0.0.0:8080"
https_listen = ""      # 可选；如 "0.0.0.0:443"，由 tessera 用 local 部署证书直接提供 HTTPS
base_url = ""          # 可选；为 https:// 时对 X-Forwarded-Proto: http 请求做 HTTPS 重定向（优先于站点 base_url）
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

使用扁平格式，站点 ID 直接取自站点目录名（`sites/<id>/site.toml`），`site.toml` 中不再写 `id` 字段；旧式 `[site]` 嵌套写法或出现 `id` 字段会直接报错：

```toml
# 站点 ID 自动取目录名（如 sites/demo/ → demo），无需在配置中声明
base_url = "https://demo.example.com"
default = false             # 未知 Host 的兜底站点（兜底始终挂载在根路径 /）；全局最多一个 true
runtime_timeout = "2s"      # 处理器/定时任务/实例调用超时，10ms–10m

[settings]                  # 只读配置：JS 中冻结为 app.settings
apiBase = "https://api.example.com"

[[domains]]
host = "demo.example.com"   # 精确域名或单层通配符（如 *.example.com）；小写，不支持 IP/端口
# path = "/"                # 可选挂载路径，默认 /；如 /inkos 或 /a/b
# certificate = "website"   # 可选，绑定证书分组

[databases.main]            # 可选；完整字段与行为见“数据库 app.db”
driver = "sqlite"           # sqlite | mysql | postgres
dsn = "file:data/site.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
default = true
# read_dsns = ["file:data/site-ro.db?mode=ro"]  # 只读副本；轮询并在全部失败后回退主库
# max_open_conns = 10       # 默认 10
# max_idle_conns = 5        # 默认 5，不能大于 max_open_conns
# conn_max_lifetime = "30m" # 默认 30m
# conn_max_idle_time = "5m" # 默认 5m
```

- 必填字段为 `base_url` 和至少一个 `[[domains]]`；站点 ID 自动取站点目录名（目录名需匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`），配置中出现顶层 `id` 字段会报错。`base_url` 必须同时匹配 `domains` 中某个条目的 host（精确域或单层通配域）与 `path`（URL 路径归一化：空或 `/` 视为 `/`，去除尾部 `/`），否则报错 `base_url 的主机或路径不在 domains 中`。
- `[[domains]].host` 支持最左侧单层通配符 `*.<base>`（例如 `*.example.com`）。通配符只匹配一个 label：`a.example.com` 命中 `*.example.com`，`example.com` 与 `a.b.example.com` 不命中。匹配优先级为精确 Host > 单层通配符 > `default`；不同站点间相同 `(host, path)` 视为冲突（目录名排序先到先得，后加载站点被拒绝并记录 ERROR），同一 host 不同 path 可共存；精确域可与其他站点的通配域共存且精确优先。泛域名绑定证书分组时作为 SAN 写入，需 DNS-01 验证。
- `[[domains]].path` 可选，缺省 `/`；一个域名下可按不同 `path` 平级挂载多个独立站点，校验与路由规则见下方“同域名路径挂载站点”。
- `[settings]` 支持任意嵌套 TOML 表，运行时转为 JSON 兼容值并深度冻结。
- `[databases.<name>]` 配置命名数据库连接（`driver`/`dsn`/`read_dsns`/`default`/连接池参数），结构会被解析和校验（未知字段、范围、重复项等）；JS 站点据此获得完整异步 `app.db` 运行时（SQLite/Turso、MySQL/PostgreSQL sqlx、查询构建器、`raw`/`exec`、事务、命名连接与读写分离），Wasm 站点通过 `tessera:database@0.1.0` 复用同一套 `tessera-db` 运行时；详见下方“数据库 app.db”和“Wasm 站点数据库”。
- `[certificates.<name>]` 配置自动 SSL 证书分组，结构见下方“证书配置”。
- `[wasm]`、`[wasm.env]`、`[wasm.fs]`、`[wasm.shared_kv]` 仅允许出现在 Wasm 站点；JS 站点出现即配置错误。
- 未知字段、旧格式、非法域名或越界值会在校验时报错；跨站点重复 id、`(host, path)` 或多个 `default = true` 时，宿主按目录名排序让先加载者生效，其余站点拒绝加载并记录 ERROR。

### 同域名路径挂载站点

`[[domains]]` 支持可选 `path`（默认 `/`），同一个域名下可以把多个站点按不同路径前缀平级挂载，例如 `example.com/admin` 与 `example.com/inkos`；各站点仍独立配置 runtime、数据库、Wasm 与静态目录，不要求存在根路径站点。

一个域名两个路径站点的 `site.toml` 示例（证书归属站点挂载在 `/admin`，无证书的 `/inkos` 站点复用同一域名的证书）：

```toml
# sites/admin/site.toml：证书归属站点，挂载路径不必是 /
base_url = "https://example.com/admin"

[[domains]]
host = "example.com"
path = "/admin"                      # 证书 SAN 只看 host，path 不参与
certificate = "main"                 # 该域名的证书归属站点（无证书路径站点复用）

[certificates.main]
challenge = "http-01"                # 可选；http-01 / dns-01（默认）/ tls-alpn-01

[certificates.main.deploy]
driver = "local"                     # 配合 server.https_listen 直接提供 HTTPS；aliyun-alb 写法见下文
```

```toml
# sites/inkos/site.toml：同域名的无证书路径站点，复用 example.com 的证书
base_url = "https://example.com/inkos"

[[domains]]
host = "example.com"
path = "/inkos"
```

- **路径校验**：`path` 缺省为 `/`；先去除首尾空白，再要求以 `/` 开头且仅接受 `/` 或 `/a`、`/a/b` 形式（无尾斜杠）；禁止空段（`//`）、`.`/`..` 段、`?`、`#`、`*`、内部空白/控制字符与反斜杠，错误字段为 `domains[i].path`。站点内重复 `(host, path)` 报错；同一 host 不同 path 允许。
- **路由顺序**：精确 Host 组 > 单层通配 Host 组 > `default` 根兜底。命中精确或通配 Host 组后只在该组内按最长 `path` 前缀匹配，要求段边界（`/go` 匹配 `/go` 与 `/go/...`，不匹配 `/google`），组内未命中返回 404（不回落到其他组或 `default`）；只有该 Host 没有任何精确/通配路由时才落到 `default = true` 站点，且兜底始终以根路径 `/` 提供服务（即使该站点自身的 `[[domains]]` 声明了非根 `path`）。没有根站点时，未被任何挂载路径匹配的 `/` 返回 404。
- **冲突处理**：相同 `(host, path)` 的跨站点冲突沿用目录名排序先到先得，后加载站点被跳过并记录 ERROR。
- **前缀独占与剥离**：宿主先按外部路径选站，再把挂载前缀剥离后交给子站点 runtime/proxy/static（`/inkos/foo` → 内部 `/foo`，`/inkos/` → 内部 `/`，保留 query）；`/prefix` 无尾斜杠时返回 `308` 到 `/prefix/`（保留 query）。子站点内 `app.static("/static", "public")`、`app.proxy`、JS 路由与 `app.notFound` 都只看到剥离后的内部路径，因此多个站点可同时使用 `/static/...` 而互不冲突；根站点不会截获其他挂载前缀下的请求。
- **`base_url` 与路径变量**：`base_url` 必须带挂载路径（见上）；JS `app.baseURL` 与模板 `base_url` 自动包含该路径；`ctx.path` 与模板 `current_path` 为剥离前缀后的站点内路径。
- **HTTPS 重定向**：全局 `config.toml` 配置了 `https://` 的 `server.base_url` 时优先以其为基址；否则使用命中站点 `base_url` 的 origin 加原始外部路径与查询串（`/inkos/a?x=1` → `https://example.com/inkos/a?x=1`），不会重复拼接挂载前缀。
- **宿主保留路径**：`/api/healthz` 与 ACME HTTP-01 验证路径 `/.well-known/acme-challenge/` 始终由宿主优先处理（先于 HTTPS 重定向与挂载路由），不进入路径站点。
- **路径编码**：挂载 `path` 与请求的原始 URL 路径按字节直接匹配，不做百分号解码或 URL 规范化；非 ASCII 路径段应写成百分号编码后的 ASCII 形式（如 `/%E4%B8%AD%E6%96%87`），否则浏览器发送的编码请求路径无法与配置中的非编码字符匹配。
- **升级注意**：旧版本仅校验 `base_url` 的主机、忽略其 URL 路径；现在 `base_url` 的路径必须与某个 `[[domains]].path` 匹配（否则报错 `base_url 的主机或路径不在 domains 中`）。已有配置若在 `base_url` 中写了非根路径（如 `https://example.com/inkos`）但 `[[domains]]` 未写 `path`（当时默认 `/`），升级后需补上 `path = "/inkos"` 或去掉 `base_url` 中的路径。
- **限制**：挂载路径只支持精确段前缀，不支持路径通配符、正则或 URL 重写规则；宿主不自动重写 HTML/JS 中的 URL 或 `Location`/`Set-Cookie`，资源链接需使用 `base_url`（含挂载路径）或相对路径，详见“安全与限制”。

### 证书配置

在站点 `site.toml` 中通过 `[[domains]]` 的 `certificate` 字段绑定证书分组，并声明该分组的验证方式（`challenge`，默认 `dns-01`）与部署方式：

```toml
[[domains]]
host = "demo.example.com"
certificate = "website"

[[domains]]
host = "www.example.com"
certificate = "website"

[certificates.website]
challenge = "dns-01"                # 可选；dns-01（默认）、http-01 或 tls-alpn-01
zone = "example.com"                # dns-01 必填；证书域名所属 DNS 根域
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

# HTTP-01：不需要 zone 与 [certificates.<name>.dns]，由 tessera 宿主响应验证文件
[[domains]]
host = "http-demo.example.com"
certificate = "website-http"

[certificates.website-http]
challenge = "http-01"
extra_domains = ["static.http-demo.example.com"]  # 可选；仅精确域名，不允许通配符

[certificates.website-http.deploy]
driver = "local"                     # 或 aliyun-alb（字段同上）

# TLS-ALPN-01：不需要 zone 与 [certificates.<name>.dns]；需要 config.toml 配置 server.https_listen
[[domains]]
host = "alpn-demo.example.com"
certificate = "website-alpn"

[certificates.website-alpn]
challenge = "tls-alpn-01"

[certificates.website-alpn.deploy]
driver = "local"
```

- 证书名需匹配 `^[a-z][a-z0-9_-]{0,31}$`；每个证书至少绑定一个 `[[domains]]` 域名，SAN 为绑定域名（声明顺序）加 `extra_domains` 去重；`[[domains]].path` 不参与 SAN，证书只按 host 绑定。`challenge` 可选 `dns-01`（默认）、`http-01` 或 `tls-alpn-01`。
- 同一域名（精确字符串，含 `extra_domains`）在所有站点的证书目标中只能出现一次，同一站点的不同证书目标之间也受此限制；跨站点重复声明时 `tessera check`、自动 SSL 目标收集与管理台保存校验报错（`tessera check`/自动 SSL 错误信息为 `certificate domain ... is claimed by multiple certificate targets`）。同域名的无证书路径站点不参与该检查，直接复用该域名的证书。
- `http-01` / `tls-alpn-01`：禁止配置 `zone` 与 `[certificates.<name>.dns]`（出现即报错），绑定域名与 `extra_domains` 均不得包含通配符；通配符证书必须继续使用 `dns-01`。`extra_domains` 仍须非空、合法、去重，SAN 合计 1–100 个。`tls-alpn-01` 要求 `config.toml` 配置 `server.https_listen`（`tessera check` 校验），并在 `https_listen` 上响应 ALPN `acme-tls/1`。
- `dns-01`：`zone` 必填，所有域名必须在 `zone` 内；`[certificates.<name>.dns].type` 支持 `aliyun`（使用 `access_key_id`/`access_key_secret`）与 `dnspod`（使用 `secret_id`/`secret_key`），混用字段会报错；`endpoint` 为可选的 HTTP(S) API 地址，`ttl` 范围 60–86400（默认 600）。凭据缺失仅在需要为该目标签发时报错，不影响其余目标。
- `[certificates.<name>.deploy]`：`aliyun-alb` 需要 `listener_id` 与内联 `access_key_id`/`access_key_secret`，可选 `region`、`default`（默认 `false`）；`local` 仅允许 `driver = "local"`，出现其他字段会报错。
- 同一 ALB `listener_id` 在所有站点中必须恰好有一个 `default = true`（`local` 不参与），由 `tessera check` 全局校验。
- `local` 部署 + `server.https_listen`：tessera 直接读取 `<data_dir>/certs/<site>/<cert>/{fullchain.pem,privkey.pem}` 提供 HTTPS，按 SNI（host）选择精确域名或单层通配符证书；`dns-01`、`http-01`、`tls-alpn-01` 三种验证方式签发的本地证书都适用，续期替换文件后新连接自动生效。`aliyun-alb` 部署仍由 ALB 提供 HTTPS。
- 路径站点共享证书：`[[domains]].path` 不影响证书归属与部署。同域名下只需一个站点绑定 `certificate`（归属站点可挂载在任意路径，如 `/admin`）；其他无 `certificate` 的路径站点自动复用该域名的证书——`aliyun-alb` 由 ALB listener 的默认/SNI 证书覆盖整个域名，`local` 部署 + `server.https_listen` 由宿主按 SNI 返回同一份本地证书，`/admin` 与 `/inkos` 的 HTTPS 握手都使用该证书。
- 切换 `challenge` 验证方式不强制重签已有效的证书，下一次续期时按当前配置的验证方式签发。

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
| `--https-listen <addr>` | `server.https_listen` | 原生 HTTPS 监听地址（如 `0.0.0.0:443`） |
| `--sites-dir <path>` | `sites.root` | 站点根目录 |
| `--data-dir <path>` | `server.data_dir` | 运行数据目录 |
| `--base-url <url>` | `server.base_url` | 对外地址 |
| `--trust-proxy` | `server.trust_proxy` | 保留兼容开关 |

`serve` 在启动 HTTP 监听的同时，会在后台运行自动 SSL 巡检任务（见“自动 SSL”）；若全局证书配置无效（如某 ALB listener 的默认证书数量不是 1），只记录 ERROR 并跳过自动 SSL，HTTP 服务继续启动。

`check` 不启动监听、不访问网络、不执行站点脚本、不签发证书，只校验：

- `config.toml` 与站点 `site.toml`（字段、范围、入口互斥、目录名符合站点 ID 规则，且不再接受 `id` 字段）；
- 模板文件可解析、JS 语法可编译（`index.js` / `lib/**/*.js` 同时识别 CommonJS 与 ESM；ESM 入口会校验导入图与命名导出）、前端 `frontend/**/*.js` 模块语法与导入图可解析（相对导入必须显式 `.js`）、Wasm Component 可编译且导出符合 ABI；
- 多站点扫描时额外校验全局证书规则：同一域名（host，不含 path）不能出现在多个证书目标中；每个存在 `aliyun-alb` 目标的 ALB listener 必须恰好一个 `default = true`（`local` 不参与）；`--site` 单站点模式只校验站点自身配置，不判断跨站点域名/listener 规则。

支持 `--config <path>`、`--sites-dir <path>`，以及 `--site <dir>` 校验单个站点。成功输出 `check ok: <n> site(s)`，失败返回非零退出码并给出字段/站点错误路径。

```powershell
cargo run -p tessera -- check --site sites\hello
cargo run -p tessera -- --version
```

## 自动 SSL

`tessera serve` 会读取所有站点的 `[certificates.<name>]` 目标并在后台自动维护证书；目标为空时不启动该任务。

- **巡检与续期**：启动后立即巡检一次，之后每 12 小时巡检一次；证书在到期前 30 天内，或域名列表、部署驱动、ALB region、已记录状态变化，或部署校验失败时自动重新签发（仅修改 `challenge`、`zone`、`ttl`、`endpoint` 不会触发重签）。配置变更后需重启生效。
- **ACME DNS-01**：使用 `[acme].email`（可选）与 `[acme].directory`（为空即 Let's Encrypt 生产目录）创建或复用账户；为每个域名添加 `_acme-challenge` TXT 记录后，向 zone 的权威 NS 逐个查询并取交集等待生效。无论签发成功、失败、超时还是进程关闭，本次添加的 TXT 记录都会在独立超时内清理（清理失败时记录 WARN 并继续）。
- **ACME HTTP-01**：`challenge = "http-01"` 的证书不调用 DNS provider；签发期间把各域名的 token 与 key authorization 登记到宿主内存，由 `tessera serve` 在 `/.well-known/acme-challenge/<token>` 返回（优先于 HTTPS 重定向与站点路由，不落盘）。无论签发成功、失败、超时还是取消都会清理本次 token；仅修改验证方式不会触发重签。
- **ACME TLS-ALPN-01**：`challenge = "tls-alpn-01"` 的证书不调用 DNS provider；签发期间把域名的 key authorization SHA-256 摘要登记到宿主内存，`https_listen` 在 ALPN 为 `acme-tls/1` 的握手时返回带 SAN 与 critical `acmeIdentifier` 扩展的临时自签证书（握手后关闭连接，不落盘）。无活跃 challenge 时 `acme-tls/1` 握手失败；成功、失败、超时或取消均清理摘要；普通 HTTPS 流量继续使用本地部署证书。
- **账户密钥**：`<data_dir>/acme-account.key` 为 PKCS#8 PEM（ECDSA P-256，权限 `0600`）；已有密钥直接复用并与旧 Go 版格式兼容，存在时永不覆盖，解析失败只报错并跳过签发。
- **状态文件**：`<data_dir>/ssl-state.json`（v2），按 `<site>/<cert>` 记录域名、证书标识、到期/签发时间及部署信息；兼容旧版缺失字段，文件损坏或版本不符时按空状态重试。
- **local 部署**：原子写入 `<data_dir>/certs/<site>/<cert>/fullchain.pem`（`0644`）与 `privkey.pem`（`0600`），目录权限 `0700`；配置 `server.https_listen` 时由宿主 HTTPS 监听直接读取并提供服务（按 SNI host 匹配域名/通配符，与站点挂载路径无关，同域名的其他路径站点共享该证书；证书文件变化自动生效），否则只写文件，不触发 Nginx/Caddy reload。
- **aliyun-alb 部署**：上传证书到 CAS 后同步 ALB listener 的默认证书或 SNI 扩展证书，轮询等待生效，并清理不再被使用的旧 `previous` 证书；CAS 历史证书不删除。
- **失败隔离**：单个证书/目标失败只记录 ERROR 并在下个巡检周期重试，不影响其他目标，也不退出 HTTP 服务；凭据缺失仅在使用该目标时报错。
- **全局校验**：同一域名在所有证书目标中只能声明一次（path 不参与）；所有 `aliyun-alb` 目标按 `listener_id` 分组，每个 listener 必须恰好一个 `default = true`（`local` 不参与）。`tessera check` 离线校验这些规则并在失败时返回非零；`serve` 遇到无效全局配置（如跨站点重复证书域名或 listener 默认证书数量不为 1）只记录 ERROR 并禁用自动 SSL，HTTP 仍正常提供服务。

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
- `ctx.page(props?, options?)`：返回前端 SPA 页面（独立于模板引擎，需站点存在 `frontend/index.js`）。`props` 传给根组件；`options` 支持 `ssr`（默认 `true`，设为 `false` 时只返回 CSR 空壳）、`status`（默认 200）、`title`（默认取 `props.title`）、`lang`（默认 `zh-CN`）、`favicon`（可选图标 URL 或 data URI，写入 `<link rel="icon">`）。SSR 模式在服务端执行组件产出首屏 HTML 与 hook 状态，浏览器加载同一份前端产物完成水合；未知选项、非对象参数、渲染异常或未启用前端时返回 500。
- `ctx.json(status, value, headers?)`、`ctx.text(status, text, headers?)`：指定状态码与可选响应头。
- 直接返回普通对象/数组/字符串/数字/布尔值 → 200 JSON；返回 `undefined`/`null` → 204。

### 前端声明式 UI（`frontend/`）

`frontend/` 是一条**独立于 `templates/` 模板引擎**的前端页面方案：用纯 JS 声明式 API 写组件与页面，不需要 JSX/模板语法转换，也不依赖 Node.js。标签通过 `html.div` / `html.span` 等构建，子节点使用闭包收集，可以直接在闭包中写原生 `if / else / for / switch`，不再使用多子节点参数或数组。

```js
// frontend/index.js（原生 ESM；默认导出根组件）
import { html, signal, computed, useSignal, router, link } from "tessera";

const routes = {
  "/": () => {
    const count = useSignal(0);
    const name = signal("Ada");
    const doubled = computed(() => count() * 2);
    return html.section({ class: ["card", { active: count() % 2 === 0 }] }, () => {
      html.h1(() => {
        html.text("Hello, ");
        html.text(name);
      });
      html.input({ model: name, placeholder: "你的名字" }); // 双向绑定
      html.p(() => {
        html.text("count = ");
        html.text(count);
        html.text(", doubled = ");
        html.text(doubled);
      });
      html.button({ onClick: () => count.update((n) => n + 1) }, "+1");
    });
  },
  "/about/:id": (props) => html.p(() => {
    html.text("About ");
    html.text(props.params.id);
    html.text(" q=");
    html.text(props.query.q || "");
  }),
  "*": () => html.p("Not Found")
};

export default function App(props) {
  return html.div(() => {
    html.nav(() => {
      link("/", "Home");
      link("/about/7", "About");
    });
    html.main(() => {
      html.text(router(routes, props));
    });
  });
}
```

```js
// 站点 index.js：服务端路由交回前端页面；API 仍由普通路由处理
app.get("/", function (ctx) { return ctx.page({ title: "首页" }); });
app.get("/api/ping", function () { return { ok: true }; });
app.notFound(function (ctx) { return ctx.page({ title: "Not Found" }); }); // SPA 深链回退
```

- **运行时 API（模块名 `"tessera"`，由 Tessera 内置）**
  - `html`：标签构建器 Proxy。元素写法为 `html.div(props?, render?)`：`render` 为普通闭包时，在闭包内调用的 `html.*` / `link` / `html(Component, ...)` 会自动追加为当前父节点的子节点（闭包内这些构建调用返回 `undefined`；无活动父节点时返回 VNode）；`render` 也可以是单个字符串/数字/Signal/VNode 子节点。闭包内可使用原生 `if / else / for / switch`，不再支持多子节点参数和数组拼装。`html.text(value)` 追加动态文本/值，`html.fragment(() => { ... })`（或 `html.fragment({ key }, () => { ... })`）收集多个根/片段节点。组件写法为 `html(Component, props?, render?)`。支持 `class`/`style`（对象或字符串）、事件 `onClick`/`onInput` 等、布尔/普通属性；Signal/Computed 作为子节点或属性值时自动解包并追踪。
  - 响应式：`signal(initial)`（可调用读取，`.set` / `.update` / `.peek`）、`computed(fn)`、`effect(fn)`、`batch(fn)`、`untrack(fn)`、`flushSync(fn?)`。
  - 双向绑定：`html.input({ model: name })` 使用 `{ model: signal }` 属性（文本/复选框/单选框）、`html.textarea({ model: text })`、`html.select({ model: value }, () => { ...options... })`；`bind(signal, extraProps?)` 返回可展开的 `{ model }` 属性对象；组件可用 `props.model` 透传同一个 Signal。
  - 组件 Hook：`useSignal(initial)`（SSR 收集状态、水合恢复）、`useMemo(fn, deps?)`、`useEffect(fn, deps?)`（仅客户端运行，支持清理函数）。
  - 路由：`router(routes, sharedProps?)` 支持 `:param` 与 `*` 通配；路由组件接收 `{ params, query, path, search, ...sharedProps }`。`link(to, props?, render?)` 与元素标签同样使用闭包/单文本子节点并自动带 `baseURL` 路径；`navigate(to, { replace? })` 编程式跳转；客户端自动拦截同源站内 `<a>` 点击（History API + `popstate`）。
  - 手动入口：`createRoot(target).render(App, props?)` / `.hydrate(...)` / `.unmount()`、`mount(App, target, props?)`、`hydrate(App, target, props?)`；HTML 壳自动调用 `start(App)`。
- **同构 SSR + 水合**：`ctx.page` 在 Boa 中执行同一份 `frontend/` 源码并输出首屏 HTML（组件边界注释标记）与 Hook 状态；浏览器加载同一份源码（原生 ESM + import map）复用服务端 DOM 并恢复状态，结构不匹配时自动回退为客户端挂载。SSR 不执行 `effect`/`useEffect`。
- **编译与资源**：站点加载（含热重载、`tessera check`）时自动扫描 `frontend/**/*.js`，校验 ESM 语法与导入图；相对导入必须写 `.js` 后缀，裸导入仅支持 `"tessera"`，符号链接/越界路径被拒绝。`frontend/index.css` 若存在会作为全局样式自动注入。
  - 版本化资源前缀：`/_tessera/frontend/<version>/runtime.js`、`boot.js`、`style.css`、`src/<相对路径>`；GET/HEAD 返回 `Cache-Control: public, max-age=31536000, immutable`，其他方法 405，版本/文件不存在 404。
  - HTML 壳使用 `app.baseURL` 拼接资源绝对地址（路径挂载站点同样适用），并通过 `__tessera_data__` JSON 注入 `mode`、`props`、`state`、`basePath`（转义防脚本闭合）。

模块与限制：

- **CommonJS 与 ESM 双轨**：`index.js` 与 `lib/**/*.js` 默认按 CommonJS（`require` / `module.exports` / `exports`）执行；包含顶层 ESM 语法（`import` / `export` / `import.meta` / 顶层 `await` 等导致 CommonJS 包装无法解析）的文件会自动按原生 ES Module 执行。入口 `index.js` 可直接写 ESM，ESM 的相对导入同样支持 `<path>.js` 与 `<path>/index.js` 解析顺序，可使用 `import.meta` 与顶层 `await`（加载阶段可用的 Promise/同步逻辑；不可在加载阶段等待需要请求上下文的 `http`/`app.db`）。
- **ESM 内置模块**：`import http from "http"`、`import { digest, hmac } from "hash"`、`import { randomUUID } from "crypto"`、`import { sign } from "jwt"`、`import { parse } from "url"`（`sites` 同理）；默认导出为与 `require` 相同的冻结模块对象，命名导出为各模块公开函数（`http` 的 `delete` 可用 `import { delete as del } from "http"`）。
- **互操作**：ESM 可以 `import legacy from "./lib/legacy.js"` 导入 CommonJS 模块，默认导出为 `module.exports`（不提供 CJS 命名导出静态分析）；CommonJS 的 `require` 不支持加载 ESM，会报 `require cannot load ES module: ... (use import instead)`。ESM 模块中没有 `require`/`module.exports`，请使用 `import`/`export`。
- `require` 仅支持内置模块 `http` / `hash` / `crypto` / `jwt` / `url`（及授权站点的 `sites`）、站点内相对 `./` / `../` 路径与 CommonJS（`module.exports` / `exports`）；相对模块解析顺序为 `<path>.js` → `<path>/index.js`，只允许在加载阶段使用，越界加载会被拒绝。ESM 导入相对路径同样只允许 `.js` 模块与 `./`/`../` 路径，裸导入仅支持上述内置模块。
- 支持 `async`/`await`/Promise；同一站点可同时存在多个等待中的操作（如等待 `http` 的请求或定时任务），等待期间其他请求与定时任务继续执行。未捕获异常返回 500，操作超过 `runtime_timeout` 时请求返回 504、定时任务记录超时日志并继续后续调度，站点 worker 在错误后仍可继续处理后续请求。
- 除 `http`、`hash`、`crypto`、`jwt`、`url`（以及显式授权站点的 `sites`）内置模块外，不暴露 `fs`、`process`、`Buffer`、`child_process`、`setTimeout`/`setInterval` 等其他 Node 内置模块或全局；也不提供 Web `fetch`/Web Crypto/动态 `import()`（静态 ESM `import`/`export` 已支持）；`console.log/info/warn/error` 写入宿主结构化日志。
- 配置任意 `[databases.<name>]` 后提供完整异步 `app.db` 运行时（SQLite/Turso、MySQL/PostgreSQL sqlx、查询构建器、`raw`/`exec`、事务、命名连接与读写分离）；未配置数据库时 `app.db === undefined`。调用返回 Promise，仅在加载完成后的请求处理器与定时任务中可用，DSN 不会暴露给 JS 或日志。详见下方“数据库 app.db”。

### JS 内置模块

```js
// CommonJS
const http = require("http");
const hash = require("hash");
const crypto = require("crypto");
const jwt = require("jwt");
const url = require("url");

// ESM（同文件或另一模块中；相对导入需在站点内）
import http from "http";
import { digest, hmac } from "hash";
import { randomUUID } from "crypto";
import jwt, { sign } from "jwt";
import { parse } from "url";
```

- **解析、缓存与冻结**：`require(spec)` 先匹配 bare 内置名 `http` / `hash` / `crypto` / `jwt` / `url`（及 `sites`），未命中时再按相对路径 `./` / `../` 解析；其他 bare 名报错。ESM 静态导入的内置模块与 `require` 共享同一缓存和冻结对象（`import crypto from "crypto"` 与 `require("crypto")` 等价）；每个 runtime 单独缓存，模块对象及其子命名空间对象递归 `Object.freeze`，不可修改。未知内置名或内部加载失败导致站点加载失败。
- **加载阶段限制**：`require` 只在加载阶段可用，请在入口或相对模块顶层保存模块对象供处理器/定时任务使用。`hash` / `crypto` / `jwt` / `url` 在加载阶段与请求/定时任务执行期间均可调用；`http` 可以在加载阶段 `require` 得到对象，但 `http.request` / `get` / `head` / `post` / `put` / `patch` / `delete` 只有在存在当前活动操作（请求处理器、`notFound`、定时任务回调）时才能调用，在加载阶段或操作结束后调用会同步抛 `Error`（加载阶段调用会导致站点加载失败）。
- **通用选项与错误**：选项省略、`undefined` 或 `null` 时使用默认值；提供时必须是普通对象（非数组/函数），出现未知字段、字段类型错误、非有限数字或越界值同步抛 `TypeError`。算法、数据、密钥、认证校验失败抛 `Error`。错误信息只包含字段名、选项名或安全原因，不回显密钥、PEM、token、密码、请求/响应体、Header 值或 URL 查询串。
- **编码**：支持 `utf8`、`utf-8`（等价 `utf8`）、`hex`、`base64`、`base64url`，编码名忽略大小写与首尾空白，其他值同步抛 `TypeError`。`utf8` 输出要求字节为合法 UTF-8，否则抛 `Error`（`http` 的 `responseType: "text"` 例外，非法字节替换为 U+FFFD）；`hex` 必须是偶数长度十六进制且不含空白；`base64` 必须是严格标准 Base64（带 `=` 填充、不接受空白）；`base64url` 输出无填充，输入接受无填充或正确带填充，使用 `-`/`_` 字母表且不接受空白。所有同步工具单次输入与输出上限均为 16 MiB，超限抛 `Error`。
- **并发与生命周期**：同一站点同一时刻只有一段 JS 串行执行，但等待 `http`/`app.db` 的操作会让出 worker，其他请求与定时任务可继续推进；同一站点任意时刻最多一个定时任务回调在执行或等待，不重叠。每个请求处理器与定时任务回调受 `runtime_timeout` 总时限约束：操作超时后，该请求返回 504、取消该操作全部在途 HTTP/数据库任务与事务并丢弃迟到结果，定时任务记录超时日志后继续按完成时刻安排后续调度。热重载成功时新请求立即使用新 runtime，旧 runtime 的在途请求（含 HTTP 与数据库操作/事务）可优雅完成，最后引用释放后停止 worker 与连接池；热重载失败保留旧 runtime、旧数据库配置与旧代理；宿主关闭时立即取消全部在途 HTTP/数据库操作与事务并停止定时器，不执行旧 JS 回调。

#### `hash`

- `hash.digest(algorithm, data, options?)`：`algorithm` 支持 `md5` / `sha1` / `sha256` / `sha384` / `sha512`（忽略大小写与首尾空白）；`data` 为字符串；`options: { inputEncoding = "utf8", outputEncoding = "hex" }`。返回编码后的摘要字符串。
- `hash.hmac(algorithm, key, data, options?)`：`key`、`data` 为字符串；`options: { keyEncoding = "utf8", inputEncoding = "utf8", outputEncoding = "hex" }`。返回编码后的 MAC 字符串。
- 不提供流式 `update`/`digest` 对象。

```js
const hash = require("hash");

hash.digest("sha256", "abc"); // hex 摘要
hash.hmac("sha256", app.settings.hmacKey, "payload", { outputEncoding: "base64url" });
```

#### `crypto`

- **编码与随机**：`crypto.encode(data, { inputEncoding = "utf8", outputEncoding })`（`outputEncoding` 必填）；`crypto.decode(data, { inputEncoding, outputEncoding = "utf8" })`（`inputEncoding` 必填）；`crypto.randomBytes(length, { encoding = "hex" }?)`（`length` 为 1–1048576 的整数，编码仅允许 `hex` / `base64` / `base64url`，使用操作系统随机源）；`crypto.randomUUID()` 返回小写 v4 UUID；`crypto.timingSafeEqual(a, b, { encoding = "utf8" }?)` 解码后长度不同返回 `false`，长度相同使用恒定时间比较。
- **AES-CBC**：`crypto.aes.cbc.encrypt/decrypt(options)`，必填字符串 `key`、`iv`、`data`；可选 `keyEncoding = "utf8"`、`ivEncoding = "utf8"`、`dataEncoding`（加密默认 `utf8`，解密默认 `base64`）、`outputEncoding`（加密默认 `base64`，解密默认 `utf8`）、`padding = true`。`key` 长度必须为 16/24/32 字节，`iv` 必须 16 字节；`padding: true` 使用 PKCS#7，`false` 时加密数据必须非空且长度为 16 的倍数；解密密文必须非空且长度为 16 的倍数，padding 非法或校验失败抛通用 `Error`。
- **AES-GCM**：`crypto.aes.gcm.encrypt({ key, data, aad?, ... })`，必填 `key`、`data`，可选 `aad`（默认空字符串），`keyEncoding` / `dataEncoding` / `aadEncoding` 默认 `utf8`，`outputEncoding` 默认 `base64`；`key` 长度 16/24/32 字节，每次使用操作系统随机源生成 12 字节 nonce，tag 固定 16 字节；返回 `{ nonce, ciphertext, tag }`（按 `outputEncoding` 编码）。`crypto.aes.gcm.decrypt({ key, nonce, ciphertext, tag, aad?, ... })` 的 `nonce` / `ciphertext` / `tag` 默认编码均为 `base64`，`keyEncoding` / `aadEncoding` 默认 `utf8`，`outputEncoding` 默认 `utf8`；`nonce` 必须 12 字节、`tag` 必须 16 字节，认证失败抛通用 `Error`。不支持自定义 nonce 长度。
- **RSA（PKCS#1 v1.5）**：`crypto.rsa.sign({ privateKeyPem, data, algorithm = "RSA-SHA256", dataEncoding = "utf8", outputEncoding = "base64" })` 与 `crypto.rsa.verify({ publicKeyPem, data, signature, algorithm = "RSA-SHA256", dataEncoding = "utf8", signatureEncoding = "base64" })`。算法支持 `RSA-SHA256` / `RSA-SHA384` / `RSA-SHA512`（忽略大小写与首尾空白），不提供 SHA-1。私钥支持 PKCS#1（`RSA PRIVATE KEY`）或 PKCS#8（`PRIVATE KEY`），不支持加密私钥；公钥支持 PKCS#1、PKIX SPKI 或 X.509 证书内 RSA 公钥。签名不匹配或结构非法返回 `false`，密钥/配置/编码错误抛错。
- **ECDSA**：`crypto.ecdsa.sign/verify(options)` 必填 `privateKeyPem` / `publicKeyPem`、`data`、`signature`（仅 verify），可选 `algorithm`（`ES256` = P-256/SHA-256 默认、`ES384` = P-384/SHA-384、`ES512` = P-521/SHA-512，忽略大小写与首尾空白）、`format`（`"ieee"` 默认，固定长度 `r||s`，P-256/P-384/P-521 分别为 64/96/132 字节；或 `"der"`）、`dataEncoding = "utf8"`、`outputEncoding` / `signatureEncoding = "base64"`。私钥支持 SEC1（`EC PRIVATE KEY`）或 PKCS#8（`PRIVATE KEY`），公钥支持 PKIX SPKI 或 X.509 证书内 EC 公钥，曲线必须与算法匹配；签名格式/长度不匹配或验签失败返回 `false`，密钥/配置/编码错误抛错。

```js
const crypto = require("crypto");

const key = crypto.randomBytes(32); // 64 位 hex 字符串（32 字节）
const sealed = crypto.aes.gcm.encrypt({ key, keyEncoding: "hex", data: "hello" });
// sealed = { nonce, ciphertext, tag }，默认 base64
const plain = crypto.aes.gcm.decrypt({
  key,
  keyEncoding: "hex",
  nonce: sealed.nonce,
  ciphertext: sealed.ciphertext,
  tag: sealed.tag
}); // "hello"

const signature = crypto.rsa.sign({ privateKeyPem: app.settings.rsaPrivateKey, data: "message" });
const valid = crypto.rsa.verify({
  publicKeyPem: app.settings.rsaPublicKey,
  data: "message",
  signature
}); // true / false
```

#### `jwt`

- 算法集合：`HS256/HS384/HS512`、`RS256/RS384/RS512`、`ES256/ES384/ES512`。选项中的算法名忽略大小写与首尾空白；token header 中的 `alg` 必须与规范大写名称完全一致；始终拒绝 `none`。
- `jwt.sign(payload, key, options?)`：`payload` 顶层必须是普通对象（非 `null`、非数组），按 `JSON.stringify` 语义序列化；`key` 为字符串。选项：`algorithm = "HS256"`、`keyEncoding = "utf8"`（仅 HS 可用，RS/ES 显式传入抛 `TypeError`）、`expiresIn`、`notBefore`（非负整数秒，或由 `<非负整数><s|m|h|d>` 组成的一个或多个片段如 `"1h30m"`；`expiresIn` 必须大于 0，`notBefore` 可为 0）、`issuer`（字符串）、`subject`（字符串）、`audience`（字符串或字符串数组）、`header`（普通对象，作为额外 JWT header 字段）。payload 未提供 `iat` 时写入当前 Unix 秒 `iat`；提供 `expiresIn` 写入 `exp = now + expiresIn`，提供 `notBefore` 写入 `nbf = now + notBefore`；`issuer` / `subject` / `audience` 分别覆盖 `iss` / `sub` / `aud`。header 默认 `typ: "JWT"`，合并 `options.header` 后强制写入 `alg`。HS 密钥不得为空且不得包含 `-----BEGIN `；RS/ES 复用 `crypto.rsa` / `crypto.ecdsa` 的 PEM 规则，ES 签名使用固定长度 `r||s`。header、payload 各自 JSON 序列化后按无填充 base64url 编码，返回 `header.payload.signature`。
- `jwt.verify(token, key, options?)`：`token`、`key` 为字符串；token 必须是恰好 3 段非空 compact 格式，各段为无填充 base64url（拒绝 `=` 填充与空白），header、payload 解码后必须是 JSON 对象。选项：`algorithms`（字符串或字符串数组，默认 `["HS256"]`，每项必须是支持算法）、`keyEncoding = "utf8"`（仅 HS 可用，RS/ES 显式传入抛 `TypeError`）、`clockToleranceSeconds`（非负有限整数，默认 0）、`issuer`（字符串）、`audience`（字符串或字符串数组）。校验顺序：header `alg` 必须是支持算法、精确匹配规范大写名称且在 `algorithms` 允许列表中（拒绝 `none`）→ 验签（HS 使用恒定时间比较且密钥规则与 `sign` 相同，RS/ES 复用 `crypto` 公钥解析规则；签名不合法抛 `JWT signature invalid`）→ 若 payload 含 `exp` 必须为有限数字，`now >= exp + tolerance` 抛已过期错误 → 若含 `nbf` 必须为有限数字，`now + tolerance < nbf` 抛尚未生效错误 → `issuer` 严格相等、`audience` 与 payload `aud`（字符串或字符串数组）存在交集。成功返回 payload 普通对象；失败抛 `Error`，消息只含安全摘要，不回显 token 或 key。
- `jwt.decode(token, options?)`：校验 3 段非空、无填充 base64url 且 header/payload 为 JSON 对象，但不验证签名、算法白名单或时间/声明。`options: { complete = false }`；默认返回 payload 对象，`complete: true` 返回 `{ header, payload, signature }`（`signature` 为 token 原始第三段字符串）。格式非法抛安全摘要 `Error`。

```js
const jwt = require("jwt");

const token = jwt.sign({ sub: "alice", role: "admin" }, app.settings.jwtSecret, {
  expiresIn: "1h",
  issuer: "demo"
});
const payload = jwt.verify(token, app.settings.jwtSecret, {
  algorithms: ["HS256"],
  issuer: "demo"
});
const complete = jwt.decode(token, { complete: true });
```

#### `url`

- `url.parse(input)`：字符串去掉首尾空白后按绝对 URL 解析，非法 URL 抛 `Error`；返回 `{ protocol, hostname, port, host, pathname, search, query, hash }`。`protocol` 带 `:`；`hostname` 为小写主机名，IPv6 不带方括号；`port` 为显式非默认端口字符串（无或默认端口为 `""`）；`host` 为 `hostname[:port]`，IPv6 加方括号；`pathname` 为 URL 序列化路径（百分号编码形式）；`search` 带前导 `?`（无查询为 `""`）；`query` 按 `decodeQuery` 规则解码（重复 key 为数组，非法百分号编码抛错）；`hash` 带前导 `#`（无 fragment 为 `""`）。
- `url.format(parts)`：`parts` 必须是对象，`protocol` 必填字符串（末尾 `:` 规范化为一个冒号）；主机优先使用非空字符串 `host`，否则使用必填 `hostname` 加可选 `port`（字符串或非负整数），IPv6 自动补方括号；`pathname` 省略、空字符串或 `"/"` 均按 `/` 处理，其他值必须以 `/` 开头；提供 `query` 时按 `encodeQuery` 编码并优先于 `search`，否则使用 `search` 字符串（省略 `?` 时自动补上）；`hash` 可选字符串（省略 `#` 时自动补上，空字符串表示无 fragment）；以 URL 规则序列化并校验，无法组成合法 URL 抛 `Error`。
- `url.encodeQuery(value)`：`value` 必须是普通对象，键按字典序稳定输出，使用 `application/x-www-form-urlencoded`（空格编码为 `+`），返回不带 `?` 的字符串。值支持字符串、有限数字、布尔、标量数组；`null`/`undefined` 忽略，空数组忽略；嵌套对象、函数、symbol、bigint、非有限数字抛 `TypeError`；数组按原顺序重复同一 key。
- `url.decodeQuery(input)`：`input` 必须是字符串；去掉可选前导 `?`；`+` 解码为空格，`&` 分隔；空输入返回 `{}`；重复 key 返回字符串数组，否则字符串；非法百分号编码抛 `Error`，不执行 `+` 以外额外转义。
- `url.percentEncode(value)`：`value` 必须是字符串；只保留 RFC3986 unreserved 字符 `A-Z a-z 0-9 - . _ ~`，其余按 UTF-8 字节编码为大写 `%XX`（空格为 `%20`，`*` 为 `%2A`）。

```js
const url = require("url");

const parsed = url.parse("https://example.com:8443/a?x=1&y=a+b");
const formatted = url.format({
  protocol: "https",
  hostname: "example.com",
  pathname: "/search",
  query: { q: "a b", tag: ["x", "y"] }
});
url.encodeQuery({ b: 2, a: "x y" }); // "a=x+y&b=2"
url.decodeQuery("?a=1&a=2"); // { a: ["1", "2"] }
url.percentEncode("a b*"); // "a%20b%2A"
```

#### `http`

- **调用与错误**：`http.request(url, options?)` 默认方法 `GET`，可由 `options.method` 覆盖；`http.get` / `head` / `post` / `put` / `patch` / `delete(url, options?)` 由函数名固定方法，若同时提供 `options.method` 抛 `TypeError`。只有存在当前活动操作时可调用，否则同步抛 `Error`。参数/选项校验、请求体大小检查、TLS PEM 解析在返回 Promise 前同步完成，失败同步抛 `TypeError` 或 `Error`；运行期失败 reject `Error`，`error.code` 为稳定错误码（`HTTP_BUSY` 同样以 reject 返回）；成功 resolve 响应对象。URL 必须是绝对 `http://` 或 `https://` 地址（去掉首尾空白），拒绝含用户名或密码的 URL。
- **选项**（未知字段抛 `TypeError`）：
  - `method`：合法 HTTP token，规范化为大写（仅 `http.request`）。
  - `headers`：普通对象；值为字符串或字符串数组，`null`/`undefined` 忽略；拒绝非法头名/头值（含 CR/LF/NUL 或 HTTP 不允许字符）；拒绝由客户端管理的头：`host`、`content-length`、`transfer-encoding`、`connection`、`upgrade`、`keep-alive`、`proxy-connection`、`te`、`trailer` 及任意 `proxy-*`。
  - `query`：普通对象，值与 `encodeQuery` 相同的标量/数组规则，`null`/`undefined` 忽略；指定 key 覆盖 URL 原有同 key 参数（先移除原有该 key 全部值，再按标量或数组追加），其他原参数保持原顺序，指定 key 按字典序追加。
  - `body`：字符串按原始 UTF-8 发送；普通对象/数组按 `JSON.stringify` 语义序列化，未显式设置 `Content-Type` 时补 `application/json`（序列化失败抛 `TypeError`）；`null`/`undefined` 表示无请求体；其他类型抛 `TypeError`。序列化后字节数超过 `maxRequestBytes` 时同步抛 `Error`。
  - `timeoutMs`：正整数；实际超时取 `min(timeoutMs, 当前操作剩余时限)`；未提供时仅受操作截止时间约束。`timeoutMs` 到期 reject `HTTP_TIMEOUT`，操作总时限到期由事件循环返回 504。
  - `followRedirects`：布尔，默认 `true`；`maxRedirects`：非负整数，默认 `5`。
  - `maxRequestBytes`、`maxResponseBytes`：正整数，默认 4 MiB，硬上限 16 MiB，超上限抛 `TypeError`。
  - `decompress`：布尔，默认 `true`（仅处理 gzip）；`true` 且未设置 `Accept-Encoding` 时自动添加 `gzip`，响应 `Content-Encoding` 为 gzip（忽略大小写）时流式解压，解压后正文同样受 `maxResponseBytes` 限制，空 gzip 正文按空正文处理，解压失败 reject `HTTP_PROTOCOL`；`false` 时不自动添加 `Accept-Encoding` 也不解压。
  - `responseType`：`"text"`（默认，UTF-8 替换解码）或 `"base64"`（标准带填充 Base64）。
  - `tls`：仅允许用于 `https://` URL，否则抛 `TypeError`；对象字段：`insecureSkipVerify = false`、`serverName?`（非空合法 DNS/IP，覆盖 TLS SNI 与证书主机名校验）、`caPem?`（追加到系统根证书的受信 CA，可包含多张 PEM 证书）、`clientCertPem?` 与 `clientKeyPem?`（必须成对提供，用于 mTLS）。未知字段抛 `TypeError`；PEM 无法解析或证书/私钥不匹配同步抛 `Error`，错误不回显 PEM。
- **响应对象**：resolve `{ status, ok, url, headers, body, bytes }`。`status` 为 HTTP 状态码；`ok` 为 `200 <= status <= 299`；`url` 为重定向后的最终 URL；`headers` 为普通对象（key 小写，重复响应头按出现顺序以 `, ` 连接）；`body` 按 `responseType` 输出（解压后正文的文本或 Base64）；`bytes` 为解压后原始正文字节数。非 2xx 响应也会 resolve，由站点代码按 `status` 判断。
- **重定向**：`followRedirects: false` 时直接返回 3xx 响应。支持 301/302/303/307/308：301/302/303 且当前方法非 HEAD 时下一跳改为 `GET` 并丢弃请求体及 `Content-Length` / `Content-Type`；307/308 保持方法与请求体；其他 3xx 不自动跟随，直接返回响应。`Location` 相对地址基于当前 URL 解析，只允许跳转到 `http://` 或 `https://`；非法/缺失 `Location` 或超过 `maxRedirects` reject `HTTP_REDIRECT`。跨 origin（scheme、host、port 任一不同）时删除 `Authorization`、`Cookie`、`Proxy-Authorization` 请求头；每一跳继续使用请求配置的 TLS 选项校验。
- **gzip 与大小限制**：响应正文流式读取，累计（解压后）超过 `maxResponseBytes` 立即中止并 reject `HTTP_TOO_LARGE`。
- **并发限制**：每站点最多 64 个在途 HTTP 请求；满额时新调用直接 reject `HTTP_BUSY`，不排队；请求完成、失败或取消后释放名额。
- **错误码**：
  - `HTTP_TIMEOUT`：`timeoutMs` 到期（操作总时限到期由事件循环返回 504）。
  - `HTTP_CANCELLED`：请求因操作取消/关闭被中止（迟到结果不再回调 JS）。
  - `HTTP_NETWORK`：DNS、连接、读写等网络错误。
  - `HTTP_TLS`：TLS 握手、证书或主机名校验失败。
  - `HTTP_REDIRECT`：重定向次数超限或 `Location` 非法/缺失。
  - `HTTP_TOO_LARGE`：响应超过 `maxResponseBytes`。
  - `HTTP_PROTOCOL`：非法 HTTP 响应、协议错误或 gzip 解压失败。
  - `HTTP_BUSY`：站点在途 HTTP 达到 64 上限。
- **安全**：默认严格校验 TLS 证书与主机名，`insecureSkipVerify` 仅显式开启；拒绝 Header 注入与 URL userinfo；跨 origin 重定向剥离敏感头；不限制目标地址（允许回环/内网，站点代码属于受信配置）。错误消息为安全摘要，不含 URL 查询串、userinfo、Header、body、token 或密钥；HTTP 失败被站点捕获时不额外记录日志，未捕获错误只记录站点、路由与安全摘要。

```js
const http = require("http");

app.get("/api/upstream", async function (ctx) {
  try {
    const res = await http.get("https://api.example.com/v1/items", {
      query: { page: 1, tag: ["a", "b"] },
      headers: { Accept: "application/json" },
      timeoutMs: 1500,
      maxResponseBytes: 1024 * 1024,
      tls: { caPem: app.settings.upstreamCaPem, serverName: "api.internal" }
    });
    if (!res.ok) return ctx.json(502, { upstream: res.status });
    return ctx.json(200, JSON.parse(res.body));
  } catch (err) {
    if (err.code === "HTTP_TIMEOUT") return ctx.json(504, { error: "upstream timeout" });
    return ctx.json(502, { error: err.code || "HTTP_NETWORK" });
  }
});

app.every(60000, async function () {
  try {
    await http.post("https://hooks.example.com/ping", {
      body: { ok: true },
      timeoutMs: 2000
    });
  } catch (err) {
    console.warn("hook failed", err.code);
  }
});
```

### 数据库 app.db

JS 站点配置任意 `[databases.<name>]` 后获得 `app.db` 对象（`app.db` 本身冻结）；未配置任何数据库时 `app.db === undefined`。Wasm 站点没有 JS `app.db` 对象，而是通过 `tessera:database@0.1.0` WIT 接口共享同一套 `tessera-db` 数据库运行时（见“Wasm 站点数据库”）。连接池按命名连接和池惰性初始化，站点加载阶段不连接数据库、不创建数据库文件；加载完成前调用终端或事务方法返回 rejected Promise `database is only available after load`。DSN 只来自 `site.toml`，不会出现在 `app.settings`、JS、错误或日志中。

#### 配置 `[databases.<name>]`

```toml
[databases.main]
driver = "sqlite"                 # sqlite | mysql | postgres
dsn = "file:data/site.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
read_dsns = ["file:data/site-ro.db?mode=ro"]  # 可选；只读副本列表，不能为空数组或重复
default = true                    # 可选；最多一个默认连接；仅一个连接时自动成为默认
max_open_conns = 10               # 可选；默认 10，必须为正整数
max_idle_conns = 5                # 可选；默认 5，0..=max_open_conns
conn_max_lifetime = "30m"         # 可选；连接最大存活时间，默认 30m
conn_max_idle_time = "5m"         # 可选；空闲连接最大存活时间，默认 5m
```

- **SQLite DSN（Turso）**：支持可选的 `file:` 前缀与本地路径，查询参数支持 `mode=ro`（`rw`/`rwc`）与重复的 `_pragma=<name>(<value>)`（如 `busy_timeout(5000)`、`journal_mode(WAL)`）；未知/非法参数或非法 pragma 返回安全错误 `invalid database configuration`。只读池连接以只读方式打开并启用 `PRAGMA query_only = 1`。
- **MySQL/PostgreSQL DSN**：由 sqlx 解析并支持其 rustls TLS；只读池连接建立后分别执行 `SET SESSION TRANSACTION READ ONLY` / `SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`。SQLite 在本仓库通过真实本地集成测试；MySQL/PostgreSQL 本轮仅覆盖驱动适配编译与单元测试，真实数据库联调待后续安排。
- **连接池**：`max_open_conns` 限制单池连接数，获取连接可被操作截止时间取消；`max_idle_conns` 限制空闲队列；`conn_max_lifetime` / `conn_max_idle_time` 过期连接不复用；操作失败、取消或超时的连接直接丢弃不归还池；池初始化/建连失败不缓存失败结果，后续操作可重试。

#### 连接与模式

- **默认连接快捷方式**：`app.db.table(name)`、`app.db.raw(sql, ...args)`、`app.db.exec(sql, ...args)`、`app.db.transaction(callback)` 等价于默认连接的 `auto` 句柄；没有默认连接时同步抛 `default database connection is not configured`。现有 `app.db.exec`、`app.db.table(...).create`、`.where(...).delete` 用法保持兼容（终端返回 Promise，旧代码忽略返回值不受影响）。
- `app.db.connection(name?, options?)`：`name` 省略/`undefined`/`null` 取默认连接，字符串按名称匹配（不存在同步抛 `database connection not found`），其他类型同步抛 `TypeError`。`options` 省略/`null` 视为 `{}`，必须是普通对象且仅允许 `mode`：`"auto"`（默认）、`"read"`、`"write"`；未知字段或非法 `mode` 同步抛 `TypeError`。
- 返回冻结并缓存的连接句柄（同一 runtime 内相同 `name` 与 `mode` 返回同一对象），包含只读属性 `name`、`mode` 及 `table`/`raw`/`exec`/`transaction` 方法。
- 模式语义：
  - `auto`：`find`/`first`/`count`/`pluck`/`raw` 走只读路由；`create`/`update`/`delete`/`exec`/`transaction` 走主库。
  - `read`：读终端与 `raw` 仍走只读路由（只读副本全部失败时回退主库）；写终端与 `exec` reject `read-only connection does not support write operations`；`transaction` reject `transaction is not supported on read-only connection`。
  - `write`：所有操作（含读终端与 `raw`、事务）强制走主库。
- **读写分离**：`auto`/`read` 的读操作与 `raw` 在配置 `read_dsns` 时按连接级原子 round-robin 起点轮流尝试只读池；单个只读池创建或查询失败时尝试下一个；取消/超时立即停止；全部失败记录一条安全 WARN（`site`、`connection`、`driver`、安全错误分类，不含 DSN/SQL/参数/行内容）后回退主库执行同一读操作。写操作、`exec`、`transaction` 以及 `write` 模式始终走主库；事务内所有操作都走该事务的主库连接。

#### 查询构建器

`handle.table(name)` 返回不可变查询构建器（每次链式调用都返回新构建器，原对象保持不变并冻结）：

- `table(name)`：表名为 `[A-Za-z_][A-Za-z0-9_]*`，可带一个 `schema.` 前缀；非法同步抛 `Error`。
- `where(clause, ...args)` 或 `where(object)`：可按 AND 累积并混用。字符串形式要求 `clause` 非空，占位符按驱动原生风格并在本次调用内校验（见下方“占位符与参数”）；对象形式为 `{ column: value }` 生成列等值条件，`null` 生成 `IS NULL`，空对象忽略，列名必须是合法标识符且值必须是标量。参数个数/占位符不匹配、非法值/类型同步抛 `TypeError`/`Error`。
- `select(...columns)`：接受多个字符串参数或单个逗号分隔字符串，允许合法列标识符、`*`、`table.*`；调用替换之前的选择，未设置时为 `*`。
- `order(expr)`：非空 SQL 排序片段，按调用顺序累积（如 `"created_at desc"`）。`limit(n)` / `offset(n)`：非负安全整数，替换之前的值。
- 所有终端方法均返回 Promise（加载阶段/只读/校验/运行错误都以安全 `Error` 或 `TypeError` reject，支持 `.catch`）：

| 方法 | 语义 | 结果 |
| --- | --- | --- |
| `find()` | 按 `select`/`where`/`order`/`limit`/`offset` 查询 | `Array<Object>`（空结果 `[]`） |
| `first()` | 查询首行；未设置 `limit` 时追加 `LIMIT 1` | `Object \| null` |
| `count()` | `COUNT(*)`，只应用 `where`，忽略 `select`/`order`/`limit`/`offset` | `number` |
| `pluck(column)` | 只取一列，应用 `where`/`order`/`limit`/`offset` | `Array<scalar>` |
| `create(rowOrRows)` | 单行一条 INSERT；非空对象数组在主库事务中逐条 INSERT，全成或全滚 | `{ rowsAffected: number }` |
| `update(values)` | `values` 非空对象；必须已设置至少一个有效 `where` 条件，否则 reject `update requires a where condition` | `{ rowsAffected: number }` |
| `delete()` | 必须已设置至少一个有效 `where` 条件，否则 reject `delete requires a where condition` | `{ rowsAffected: number }` |

#### `raw` / `exec` 与事务

- `handle.raw(sql, ...args)` → `Promise<Array<Object>>`：原样执行原生占位符 SQL 行查询，空结果 `[]`。
- `handle.exec(sql, ...args)` → `Promise<{ rowsAffected: number }>`：执行单条 DDL/DML/写 SQL（原生占位符）；多语句脚本请拆分为多次调用。`raw`/`exec` 的 SQL 必须是非空字符串，`args` 仅支持标量；类型/空 SQL/参数校验失败返回 rejected Promise。
- `handle.transaction(callback)` → `Promise<any>`：`callback` 必须是函数（否则 reject `TypeError`）；`read` 模式 reject `transaction is not supported on read-only connection`。回调接收冻结的 `tx` 对象（仅含 `table`/`raw`/`exec`，没有 `transaction`），其中所有操作都在该主库事务连接内串行执行。
- 回调可同步或返回 Promise；回调返回值（或 Promise 结果）作为外层 Promise 的 resolve 值。回调抛错/reject 时自动回滚并原样 reject 回调错误；commit/rollback 自身失败 reject 安全错误。
- 同一操作内已处于事务时再次调用任意连接的 `transaction` 返回 rejected Promise `nested transactions are not supported`；事务结束（commit/rollback/取消）后继续调用旧 `tx` 方法返回 rejected Promise `transaction is no longer active`。不同请求可并发持有各自独立的事务。
- 操作超时、取消或宿主关闭时：取消事务命令通道并回滚（尽力）且连接直接销毁不归还池，不会继续提交，也不执行迟到 JS 回调；等待事务回调或数据库操作期间其他请求与定时任务正常推进。

#### 占位符与参数

- `raw`/`exec` SQL 原样传给驱动，不重写占位符：SQLite 与 MySQL 使用 `?`；PostgreSQL 使用 `$1`、`$2`…。
- 构建器自动生成 SQL 时使用驱动原生占位符：对象 `where`、`create` 列值、`update` SET 值自动编号；PostgreSQL 的 `where` 字符串子句在每次调用内使用连续 `$1..$n`（`n == args.length`）校验，并在合并多个 `where` 或与 `update` 的 SET 参数拼接时按偏移自动重编号；SQLite/MySQL 的 `where` 子句 `?` 数量必须等于该次调用的 `args.length`。占位符扫描跳过字符串字面量、引用标识符与 SQL 注释；`where`/`order` 原始 SQL 片段由站点负责，用户输入应通过参数传入。
- 参数值支持 `null`、布尔、有限数字（整数/浮点）、字符串；`NaN`/无穷、数组、对象、函数、symbol、bigint、`undefined` 等 reject `TypeError`（unsupported database value）。SQLite 布尔绑定为 `0`/`1`，其他驱动按驱动布尔类型绑定。`limit`/`offset` 以非负整数文本写入 SQL，不通过参数绑定。
- 结果行转换：`NULL` → `null`；布尔 → `boolean`；整数在 JS 安全整数范围（`±(2^53−1)`）内 → `number`，超出 → 十进制字符串；浮点非有限值 → `null`；`decimal`/`numeric` → 十进制字符串；文本/字符 → 字符串；二进制/bytes/BLOB → UTF-8 替换解码字符串；日期/时间/时间戳 → ISO-8601 字符串；JSON/JSONB → 解析后的 JSON 值；不支持类型 reject `unsupported database value`。行对象为普通对象，列名（含 `__proto__`）通过安全自有属性写入，不触发原型 setter。

#### 示例

```js
app.get("/api/items", async function (ctx) {
  await app.db.exec(
    "CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT, n INTEGER)"
  );
  await app.db.table("items").create([
    { id: "a", name: "alpha", n: 1 },
    { id: "b", name: "beta", n: 2 }
  ]);
  await app.db.table("items").where({ id: "a" }).update({ n: 10 });
  await app.db.table("items").where("id = ?", "b").delete();

  const row = await app.db.table("items").select("id", "name").where("n >= ?", 1).first();
  const total = await app.db.table("items").count();
  const raw = await app.db.raw("SELECT id, n FROM items WHERE id = ?", "a");
  await app.db.exec("UPDATE items SET n = ? WHERE id = ?", 11, "a");

  // 命名连接、只读副本读取与事务（PostgreSQL 使用 $1/$2 占位符）
  const analytics = app.db.connection("analytics", { mode: "read" });
  const names = await analytics.table("items").pluck("name");
  const committed = await app.db.connection("main", { mode: "write" })
    .transaction(async function (tx) {
      await tx.table("items").create({ id: "c", name: "gamma", n: 3 });
      return await tx.table("items").order("id asc").pluck("id");
    });

  return { row, total, raw, names, committed };
});
```

#### 限制、错误与生命周期

- 每个站点最多 **64** 个在途数据库请求（含查询/执行与事务 begin/commit/rollback 命令）；满额时新调用返回 rejected Promise `too many concurrent database operations`，不排队。单次操作结果序列化后不超过 **16 MiB**，超出 reject `database result exceeds limit`。所有数据库操作、连接池等待、建连、事务 begin/commit/rollback 都受所属操作 `runtime_timeout` 与取消令牌约束。
- 安全错误信息为固定摘要，不含 DSN、用户名、密码、SQL 文本、参数值、行内容或原始驱动文本：`default database connection is not configured`、`database connection not found`、`database is only available after load`、`read-only connection does not support write operations`、`transaction is not supported on read-only connection`、`nested transactions are not supported`、`transaction is no longer active`、`update requires a where condition`、`delete requires a where condition`、`database connection failed`、`database operation failed`、`database constraint violation`、`database operation is no longer active`、`too many concurrent database operations`、`database result exceeds limit`、`unsupported database value`、`invalid database configuration`。参数/选项类型错误使用 `TypeError`，其余使用 `Error`；工厂/构建器链式校验同步抛出，终端/事务命令一律返回 rejected Promise。
- 日志只记录只读副本全部失败回退主库的安全 WARN（含 `site`、`connection`、`driver`、安全错误分类）以及现有请求/定时任务错误处理中的安全摘要；不记录 SQL、参数、行数据、DSN 或结果内容。
- 热重载/配置变更成功时新请求使用新 runtime 与新数据库配置/连接池；旧 runtime 仅为在途请求/事务保留，最后引用释放后关闭其连接池；失败的热重载保留旧 runtime、旧数据库配置与旧连接池。显式 `shutdown` 立即取消所有在途数据库操作与活动事务、释放名额并丢弃 pending Promise 与迟到结果，连接池随 runtime 释放关闭。

## 站点管理能力（`sites`）与示例管理站点

Tessera 提供一个配置授权的通用 JS 宿主能力 `sites`，并在仓库 `examples/admin-site/` 提供示例管理站点（demo），用于可视化查看/新建站点、编辑 `site.toml`、编辑/删除源码、分块上传文件以及删除站点。该示例服务端入口使用原生 ESM（`import sites from "sites"` 等），前端位于 `frontend/`，完全使用新的声明式 UI（`html` Proxy、Signal、`link`/路由、SSR + 水合）与 `ctx.page`，不再使用 `templates/` 模板或 `public/` 手写页面脚本。

### 授权配置（仅来自 `config.toml`）

只有全局 `config.toml` 中被显式授权的站点才能通过 `require("sites")` 或 ESM `import sites from "sites"` 加载该能力；`site.toml` 不承载任何授权字段，也不会被解析用于授权。未配置授权的站点加载 `sites` 失败（`unknown builtin module`），普通站点仍无 `fs`、`process` 或其他通用文件能力。

```toml
# config.toml：只有被显式授权的站点才能加载 sites 模块
[capabilities.sites.tessera_admin]
allowed_sites = ["*"]
allow_create = true
allow_delete = false
```

- `allowed_sites` 必填：`["*"]` 表示除授权站点自身外的所有站点；也可写显式站点 ID 列表（不能含 `"*"`、不能重复、不能包含授权站点自身），列表中可预授权尚未创建的站点 ID。
- `allow_create` / `allow_delete` 默认 `false`；`sites.create`、`sites.delete` 分别需要对应开关为 `true`。
- 授权在启动时读取，修改 `config.toml` 后需重启 `tessera` 生效；JS 运行时不能修改授权。
- 授权站点自身永远不能作为管理目标，`config.toml` 也永不由该能力访问或修改。

### 使用示例站点

示例站点只是普通 JS 站点，不内置安装流程、不编译进 `tessera` 二进制，也不存在 `tessera install-admin` 命令或宿主管理路由/管理 Host/管理 Cookie。使用步骤：

1. 把仓库 `examples/admin-site/` 复制/上传为 `sites/tessera_admin/`（或任意合法站点 ID），将 `site.toml.example` 改名为 `site.toml`，修改 `base_url`、`[[domains]]` 以及 `[settings]` 中的 `admin_username`、`admin_password`、`session_secret`（使用长随机值）。
2. 在 `config.toml` 写入上面的授权片段（站点 ID 与目录名一致），并重启 `tessera`。
3. 访问 `https://<domain>/login` 登录后使用。修改示例的 `site.toml` 等服务端文件后，由现有 watcher 自动重载。

示例 `[settings]` 中的 `admin_username` / `admin_password` / `session_secret` 仅是该示例站点自己的登录凭据与会话签名密钥，不是 `sites` 能力授权；删掉或修改它们不会赋予任何站点 `sites` 能力。

### 访问控制说明

- 管理界面只是示例普通 JS 站点；示例自带登录页、签名会话 Cookie（`tessera_admin_session`，`HttpOnly`、`SameSite=Strict`、12 小时）和写操作 CSRF 校验（`X-Tessera-Admin: 1`），均由示例 JS 使用现有 `hash` / `crypto` / `url` 内置模块实现，**不是宿主内置认证**。
- 修改示例密码或 `session_secret` 会使旧会话失效；API 响应带 `Cache-Control: no-store`，日志不记录密码、Cookie、令牌或配置内容。
- 生产使用前应审查或替换示例访问控制，并启用 HTTPS；示例仅在请求头 `X-Forwarded-Proto` 精确等于 `https`（如经反向代理终止 TLS）时给会话 Cookie 追加 `Secure`，直连 TLS 时不会自动追加，部署时需确保该头正确或自行调整示例；也可在示例前增加反向代理认证。Tessera 不提供内置认证兜底。

### 权限边界与可写范围

- 所有操作先校验目标站点在授权范围内；`sites` 能力只可写授权目标站点 `sites_root/<id>/` 下的白名单路径：`index.js`、`index.wasm`、`lib/**/*.js`、`templates/*.html`、`public/**`、`frontend/**/*.js`、`frontend/index.css`。
- `site.toml` 只能经配置 API 修改（可视化草稿或原始 TOML，带 revision 校验）；源码文件 API 拒绝读写 `site.toml`。授权站点自身与 `config.toml` 不可由管理界面修改。示例管理台创建站点支持多域名与 `settings`；站点配置页提供基础字段、域名、证书/TLS、数据库、WASM 与 `settings` 可视化编辑器，并保留原始 TOML、revision 冲突校验与危险操作页签；源码管理支持目录树、多标签编辑、语法高亮、查找替换、文件上传/删除队列与中止上传。
- 域名配置项支持 `host` / `path` / `certificate`：读取草稿时保留 `domains[].path`（`sites_get` 返回规范化路径字符串，根路径为 `"/"`）；保存时非根 `path` 写回 `site.toml`，根路径 `/` 省略不写；跨站点域名冲突校验按 `(host, path)` 判断，允许同一 host 的不同 path 共存；证书域名声明与其他站点的证书目标冲突时也拒绝保存。示例管理台站点列表展示非根路径（如 `example.com/inkos`）。
- 路径校验拒绝绝对路径、`..`/`.` 段、反斜杠、NUL/控制字符、隐藏段、Windows 保留设备名与符号链接，并经由 `cap-std` 目录句柄操作；`sites_root` 之外永不可写。
- 每次写入/删除/创建/上传提交前先构建完整快照并校验（配置、入口互斥、模板、JS/Wasm、跨站点 `(host, path)`/default 冲突与跨站点证书域名冲突）；校验失败不修改真实站点文件。成功提交由现有 watcher 触发热重载；事务失败自动回滚。

### 配额与内部目录

| 限制 | 值 |
| --- | --- |
| 单文件 | 8 MiB |
| 文本编辑读写 | 512 KiB |
| 站点文件数 | 512 个文件 |
| 站点总大小（允许路径快照之和） | 64 MiB |
| 单个上传会话声明总量 | 32 MiB |
| 单个上传分块（解码后） | 512 KiB |
| 上传会话暂存过期 | 1 小时（新上传会话开始时清理；过期会话在访问时拒绝并清理） |
| 示例登录会话有效期 | 12 小时 |

- `<data_dir>/admin/uploads/`：上传暂存，仅宿主工作区访问；提交/中止时删除，过期会话在新上传会话开始时清理、在访问时拒绝并清理。
- `<data_dir>/admin/transactions/`：事务备份与临时文件，提交或回滚后清理。
- `<sites_root>/.tessera-admin/trash/`：删除站点时的同文件系统移入位置（`<时间戳>-<唯一令牌>-<site_id>/`），**不自动清理**，需要时由运维手动清理；以 `.` 开头的顶层隐藏目录不会被站点扫描和 watcher 处理。
- 二进制文件只能通过分块上传会话（JSON + 标准 Base64，512 KiB 分块）写入；文本文件可直接通过文件 API 保存（≤512 KiB）。

### 安全建议

- 包含密钥的 `site.toml` 与 `config.toml` 建议设为 `0600`。
- 示例只作 demo，生产环境请更换默认凭据与长随机 `session_secret`、启用 HTTPS，并按需增加更强访问控制或反向代理认证。

## Wasm 站点运行时

站点入口 `index.wasm` 必须是 WebAssembly Component，并实现 WASI 0.3 异步 HTTP 服务世界 `wasi:http/service@0.3.0`（导出异步接口 `wasi:http/handler@0.3.0` 的 `handle: async func`）；核心模块、旧同步 `wasi:http/incoming-handler@0.2.x` 组件或缺少该导出的组件会被拒绝。组件在站点 worker 实例中运行（默认 1 个 worker，可配置多个并行 HTTP worker，见下），同一实例请求间状态保留；trap、失败、超时只销毁并重建对应实例，热重载后由新实例替换。

Wasm 站点的 `site.toml` 可额外配置：

```toml
[wasm]
workers = 4                     # 可选；HTTP worker 实例数，默认 1，范围 1–32（每个实例独立 max_memory_bytes）
max_memory_bytes = 67108864     # 默认 64 MiB（按实例计算）
fuel = 50000000                 # 可选；未设置时不设 fuel 上限（仍受 runtime_timeout 约束）
schedule_interval = "60s"       # 可选；定时调用组件导出的 scheduler tick，默认关闭；范围 100ms–1h

[wasm.env]                      # 显式注入，不继承宿主环境变量
APP_ENV = "production"

[wasm.fs]
mounts = [
  # 相对站点目录；强制只读，writable = true 会报错；路径必须存在且不得越界
  { guest = "/public", path = "site:public", writable = false },
  # 相对 <data_dir>/sites/<id>/；目录自动创建；默认只读，writable = true 时可写
  { guest = "/data", path = "data:cache", writable = true },
]

[wasm.shared_kv]                # 可选；省略时无容量/TTL/大小限制
max_entries = 10000             # 可选；条目数上限
max_bytes = 16777216            # 可选；总权重上限（key 字节 + value 估算字节）
eviction = "lru"                # 可选；lru | tiny-lfu（默认 tiny-lfu）
default_ttl = "5m"              # 可选；未显式指定 TTL 的写入使用的默认 TTL
max_key_bytes = 256             # 可选；单 key UTF-8 字节上限
max_value_bytes = 1048576       # 可选；单 value 估算字节上限
```

Worker 与并发（`[wasm] workers`）：

- `workers = 1`（默认）：单个站点 worker 线程/实例串行处理 HTTP 请求与 `tick`，行为与之前一致；`stop_background` 停止 tick，`shutdown` 排空已排队请求后退出。
- `workers > 1`：启动 N 个独立 HTTP worker 线程，每个持有独立 Wasm Store/Component 实例与线程本地状态，HTTP 请求按轮询（round-robin）分发并行处理；所有实例共享同一份已编译 `Component`、挂载配置、站点级 `DatabaseManager`（一个数据库执行运行时/连接池；站点级 64 个在途数据库操作上限不变，各 worker 的数据库资源表与内存状态仍独立）以及站点级共享 KV 命名空间（`tessera:shared-kv`）。
- `workers > 1` 且配置 `schedule_interval` 时，额外启动 1 个独立调度 worker（独立线程/实例，线程名 `tessera-wasm-sched-<site>`）只执行 `tick`，HTTP worker 不再执行 tick；未配置 `schedule_interval` 时不创建调度 worker。
- 每个实例的线性内存分别受 `max_memory_bytes` 限制，总内存上界约为 `(workers + 有独立调度 worker 时 1) × max_memory_bytes`；`fuel` 与 `runtime_timeout` 对每个请求/tick 单独生效。
- 故障隔离：某个 HTTP worker 内 trap、超时、失败或宿主侧 panic 只销毁并重建该 worker 的实例（panic 被捕获，不终止 worker 线程），不影响其他 worker；调度实例 trap/超时/panic 只重建调度实例，不阻塞 HTTP 请求。
- 生命周期：热重载/下线时 `stop_background` 停止旧调度 tick，`shutdown` 停止全部旧 worker 与调度 worker；初始化阶段任意 worker 失败会停止并回收已启动线程后返回错误。

WASI 0.3 异步能力（Wasmtime engine 启用 Component Model async，组件通过 `async func` / `stream<T>` / `future<T>` 执行）：

- **`wasi:http`**：组件导出异步 `wasi:http/handler@0.3.0` 处理入站请求（请求/响应体为 `stream<u8>`，trailers/结果为 `future<T>`）；通过异步 `wasi:http/client@0.3.0` 访问任意 `http`/`https` 目标（含本地/内网），强制 TLS 证书校验。请求体由宿主完整读入内存后分发（上限 1 MiB，超出返回 413），Wasm 响应体也在返回前完整收集到内存（上限 16 MiB，超出返回 500）。
- **`wasi:sockets`（默认开放、无限制）**：异步 TCP 连接/监听/接受、UDP 收发与 DNS 解析均可用；不设目标、地址或端口白名单，不拦截回环/私有/链路本地地址；仅保留资源上限与超时保护，不提供原始 IP 包/ICMP。
- **`wasi:filesystem`（默认不挂载）**：只允许通过 `[wasm.fs].mounts` 显式挂载。`site:<相对路径>` 只读（`writable = true` 报配置错误）；`data:<相对路径>` 映射到 `<data_dir>/sites/<id>/`（目录自动创建），默认只读，仅当显式 `writable = true` 时授予读写权限；`guest` 路径必须以 `/` 开头，禁止 `..`、绝对宿主路径和重复挂载，规范化后必须位于对应根目录内。
- **`wasi:config/store`（只读）**：绑定 `wasi:config/store@0.2.0-rc.1`，将扁平 `[settings]` 暴露给组件，仅提供 `get` / `get-all` 读取接口。嵌套表用 `.` 连接键名（如 `database.host`），布尔值为 `true`/`false`，数字为十进制文本，数组与叶表值使用紧凑 JSON 字符串；未配置 `[settings]` 时为空 store，修改后热重载的新实例读取新值。
- **`wasi:keyvalue`（`0.2.0-draft`）**：链接 `store` / `atomics` / `batch`，保持每个 Wasm 站点实例独立的内存 keyvalue 上下文（仅 bucket 标识 `""` 有效，其他标识返回 `no-such-store`）；guest 需在实例存活期间只 `open("")` 一次并复用返回的 `bucket` 资源，后续请求即可跨请求读写同一份数据；实例因 trap、超时、热重载或进程重启重建后数据清空，不支持跨站点 bucket 共享或持久化；`wasi:keyvalue/watch` 未提供。需要跨 worker/调度任务共享的站点级数据请使用下方 `tessera:shared-kv@0.1.0`。
- **暂不支持的 WASI 接口**：`wasi:crypto`（WASI 0.2 WIT 仍不稳定，Wasmtime 52 没有组件级 host crate，仅存在旧 preview1 witx 适配）、`wasi:url`（上游尚无标准 WIT 接口定义）、`wasi:threads`（preview1 核心线程 ABI，`wasmtime-wasi-threads` 最新仅到 Wasmtime 46 且官方明确声明不适合多租户嵌入，组件模型线程能力尚未上游稳定）。
- **环境变量**：仅注入 `[wasm.env]`，不读取或透传宿主进程环境变量。
- **其他**：`wasi:cli`、`wasi:clocks`、`wasi:random` 的 WASI 0.3 异步/流接口已链接（同时保留 WASI 0.2 标准接口以兼容 `config`/`keyvalue` 与 Rust `wasm32-wasip2` 标准库）；无启动参数，stdin 为空，stdout/stderr 捕获到日志（单请求 ≤64 KiB，超出截断并标记）；`wasi:cli/terminal-*` 接口已链接，但捕获的 stdout/stderr 报告为非终端，因此 `get-terminal-*` 返回 none（不提供交互终端）。
- **资源限制**：线性内存按实例受 `max_memory_bytes` 限制；`fuel` 可选，设置时实例化与每个请求前重置为该预算并在耗尽时 trap，未设置时不设 fuel 上限（仍受 `runtime_timeout` 约束）；实例化/初始化与请求处理受 `runtime_timeout` 限制（epoch 中断）。请求处理超时返回 504，实例化/初始化或重建失败/超时返回 503，trap、显式 fuel 耗尽或响应超限返回 500；失败后该 worker 的实例被销毁并在下一次请求重建，错误不会污染其他 worker、后续请求或其他站点。

### Wasm 定时任务（`tessera:scheduler@0.1.0`）

Wasm 站点可通过站点配置 `[wasm] schedule_interval = "60s"`（`100ms`–`1h`，默认关闭）启用周期性后台回调，用于健康检查、清理等无需外部触发的任务：

```wit
package tessera:scheduler@0.1.0;

interface handler {
  tick: async func(now-ms: u64);
}
```

- 组件导出接口名 `tessera:scheduler/handler@0.1.0`，`now-ms` 为 Unix 纪元毫秒时间戳。
- 导出是可选的：未配置 `schedule_interval` 时，不导出 scheduler 的组件照常加载，即使导出了 `tick` 也不会被调用；配置了 `schedule_interval` 时，组件必须导出正确签名的 `tick(now-ms: u64)`，否则站点加载失败；组件若导出了该接口但签名不符，即使未配置 `schedule_interval` 也会被拒绝。`tessera check --site` 会在配置了 `schedule_interval` 时校验该导出。
- 调度执行位置取决于 `workers`：`workers = 1` 时在站点 worker 的事件循环中执行，首次 tick 在一个 `schedule_interval` 之后触发，tick 与 HTTP 请求串行、不并发，每轮先检查 tick 是否到期因此持续请求不会饿死 tick；`workers > 1` 时由独立调度 worker 线程/实例执行（HTTP worker 不执行 tick），同样首次在一个周期后触发、单实例串行执行 tick、错过的周期不补跑且下一次从本次完成后重新计时，调度不阻塞 HTTP worker 请求，也不会因多 HTTP worker 重复执行。
- 每次 tick 受 `runtime_timeout`、fuel 与 epoch 中断约束；tick 内 trap、超时或失败时记录含 `site` 与错误类别的日志（不记录 guest 错误详情），销毁对应实例并在下一次 tick（`workers = 1` 时也包含下一次请求）前重建；`workers > 1` 时调度实例故障不影响 HTTP worker。热重载/下线时 `stop_background`/`shutdown` 停止旧调度 tick，新 worker/调度实例使用新的 `schedule_interval` 重新开始。
- 最小 guest 导出示例（`wit-bindgen`）：

```rust
wit_bindgen::generate!({ path: "wit", world: "my-world", generate_all });

struct Component;

impl exports::tessera::scheduler::handler::Guest for Component {
    async fn tick(now_ms: u64) {
        // 在 worker 中串行执行；可异步调用 tessera:database、tessera:shared-kv、wasi:http 等已链接接口
        let _ = now_ms;
    }
}

export!(Component);
```

### 站点共享 KV（`tessera:shared-kv@0.1.0`）

`tessera:shared-kv` 为 Wasm 站点提供进程内、按站点隔离的共享 KV：同一站点的所有 HTTP worker 与调度 worker 共享同一份命名空间，不同站点之间完全隔离。宿主进程内由一个 `SharedKvHost` 管理各站点独立的 `SiteKv`（不是带 key 前缀的全局大 map）。数据只存在于当前 Tessera 进程内存，不持久化，也不跨 Tessera 进程共享。

配置来自上方 `[wasm.shared_kv]`（整个表可选）：

- `max_entries` / `max_bytes`：可选的条目数上限与总权重上限，底层基于 `moka` 淘汰；同时配置时以权重容量保守地同时满足两个上限。权重估算规则：`key` 为 UTF-8 字节数，`value` 为 `null` 0、`bool` 1、`integer`/`float` 8、`text`/`bytes` 原始字节数、`list` 各元素之和、`map` 各 key 字节数加元素之和；每个条目权重至少为 1。未配置时不限制容量。
- `eviction`：`lru` 或 `tiny-lfu`（默认），仅在配置了 `max_entries` 或 `max_bytes` 时生效。
- `default_ttl`：可选默认 TTL（大于 0 且不超过 10 年，支持 `ms`/`s`/`m`/`h` 单位）；未显式指定 TTL 的写入使用该默认值。未配置时没有默认过期。
- `max_key_bytes` / `max_value_bytes`：可选的单 key（UTF-8 字节数）与单 value（估算字节数）上限；超限分别返回 `key-too-large`、`value-too-large`，单个条目超过 `max_bytes` 返回 `entry-too-large`。
- 资源限制与 `default_ttl` 在站点命名空间首次创建时生效；热重载复用同一命名空间和数据，若配置变化会记录 WARN 并保留原限制，直到站点被移除后重新加入或进程重启。站点目录/配置移除时清理命名空间；进程重启后为空。

WIT 接口（规范文件位于 `crates/tessera-wasm/wit/deps/tessera-shared-kv/store.wit`）：

```wit
package tessera:shared-kv@0.1.0;

interface store {
  variant scalar {
    null,
    boolean(bool),
    integer(s64),
    float(f64),
    text(string),
    bytes(list<u8>),
  }

  variant value {
    null,
    boolean(bool),
    integer(s64),
    float(f64),
    text(string),
    bytes(list<u8>),
    %list(list<scalar>),
    %map(list<tuple<string, scalar>>),
  }

  record write-options {
    ttl-ms: option<u64>,
    nx: bool,
    xx: bool,
    keep-ttl: bool,
  }

  variant ttl-status {
    missing,
    persistent,
    expiring(u64),
  }

  variant error {
    invalid-argument,
    key-too-large,
    value-too-large,
    entry-too-large,
    wrong-type,
    overflow,
  }

  get: async func(key: string) -> option<value>;
  set: async func(key: string, value: value, options: option<write-options>) -> result<bool, error>;
  delete: async func(key: string) -> bool;
  exists: async func(key: string) -> bool;
  expire: async func(key: string, ttl-ms: u64) -> result<bool, error>;
  persist: async func(key: string) -> bool;
  ttl: async func(key: string) -> ttl-status;
  increment: async func(key: string, delta: s64) -> result<s64, error>;
  compare-and-swap: async func(
    key: string,
    expected: option<value>,
    new-value: value,
    options: option<write-options>,
  ) -> result<bool, error>;
  keys: async func() -> list<string>;
}
```

语义与操作：

- 值类型覆盖 `null`、`boolean`、`integer`（`s64`）、`float`（有限 `f64`；非有限值返回 `invalid-argument`）、`text`、`bytes`、`%list`、`%map`。由于 WIT 类型不支持递归定义，`%list`/`%map` 的元素统一为 `scalar`（支持上述标量类型，不支持嵌套容器）；`list` 保持顺序，`map` 用 `list<tuple<string, scalar>>` 表示并保持输入顺序与重复 key。
- 所有修改与条件判断在 `moka` 的同 key 串行计算中完成，因此同站点多 worker 并发执行 `nx`/`xx`/`increment`/`compare-and-swap` 时按 key 原子生效。
- `set(key, value, options)`：返回是否实际写入；`nx` 仅 key 不存在时写入，`xx` 仅 key 存在时写入；`nx` 与 `xx` 同时为真、同时指定 `ttl-ms` 与 `keep-ttl = true`、`ttl-ms = 0` 或超过 10 年返回 `invalid-argument`。未指定 `ttl-ms`/`keep-ttl` 时写入会清除旧 TTL（若配置了 `default_ttl` 则使用默认 TTL）；`keep-ttl` 保留已有 key 的过期时间（key 不存在时使用 `default_ttl`）。
- `get` 读取未过期值，缺失或过期返回 `none`；`delete` 返回是否存在并删除；`exists` 返回当前是否存在未过期 key；`keys` 返回排序后的未过期 key 列表。
- `expire(key, ttl-ms)` 设置或替换过期时间，key 不存在返回 `false`；`persist(key)` 移除过期时间，仅在 key 存在且原本有过期时间时返回 `true`；`ttl(key)` 返回 `missing`、`persistent` 或剩余毫秒数 `expiring(u64)`。
- `increment(key, delta)` 原子执行有符号 64 位整数加法：key 不存在时从 0 开始（并应用 `default_ttl`），已有 key 必须是 `integer`（否则 `wrong-type`），溢出返回 `overflow` 且不修改原值；已有 key 的 TTL 保持不变。
- `compare-and-swap(key, expected, new-value, options)`：`expected = none` 要求 key 不存在，`some(v)` 要求 key 存在且值深度相等；满足条件时按 `new-value` 与写选项写入（写选项语义同 `set`）并返回 `true`，否则返回 `false` 且不修改；`expected` 校验失败与 `new-value` 校验失败同样返回对应错误。
- `error` 为固定枚举，不包含 key/value 内容；`invalid-argument`、`key-too-large`、`value-too-large`、`entry-too-large`、`wrong-type`、`overflow`。

最小 guest 示例（`wit-bindgen`）：

```wit
world shared-kv-demo {
  import tessera:shared-kv/store@0.1.0;
}
```

```rust
use shared_kv::tessera::shared_kv::store::{self, Value, WriteOptions};

store::set(
    "greeting".into(),
    Value::Text("hello".into()),
    Some(WriteOptions {
        ttl_ms: Some(60_000),
        nx: true,
        xx: false,
        keep_ttl: false,
    }),
).await?;
let value = store::get("greeting".into()).await;
```

与 `wasi:keyvalue` 的区别：`wasi:keyvalue` 保持每实例独立上下文，实例重建即清空；`tessera:shared-kv` 是站点级命名空间，跨 HTTP worker、调度 worker、实例重建与热重载保留，但不同站点隔离且进程重启清空。

### Wasm 站点数据库（`tessera:database@0.1.0`）

Wasm 站点复用站点现有的 `[databases.<name>]` 配置（`sqlite` / `mysql` / `postgres`），与 JS 站点共享公共 `tessera-db` 运行时的驱动、连接池、读写分离、事务和限制；DSN 只存在于宿主配置中，不进入 Wasm 内存、`wasi:config/store`、错误或日志。Wasm 侧不提供 JS 的链式 `table` 查询构建器，接口为 SQL + 事务级：

- `open(name: option<string>, mode: mode) async -> result<connection, error>`：`name = none` 打开默认连接，`some("x")` 打开命名连接；`mode` 为 `auto` / `read` / `write`。未配置默认连接返回 `no-default-connection`，名称不存在返回 `not-found`。
- `connection.query(sql, params) async -> result<stream<row>, error>`：读路径；`auto` 模式优先轮询 `read_dsns` 读副本，失败回退主库；`write` 强制主库；`read` 模式在只读连接/只读会话上执行，任何写语句（包括通过 `query` 提交的 DML）返回 `read-only-connection`；结果行通过异步 `stream<row>` 返回。`connection.exec(sql, params) async -> result<u64, error>`：写/DDL 路径，返回受影响行数；`read` 模式返回 `read-only-connection`。
- `connection.begin-transaction() async -> result<transaction, error>`：每个连接资源同时最多一个活动事务，重复开启返回 `nested-transaction`，`read` 模式返回 `read-only-transaction`。`transaction` 提供异步 `query`（`stream<row>`）/ `exec` / `commit` / `rollback`，事务内固定走主库；`commit`/`rollback` 后继续操作返回 `transaction-closed`；事务资源被 drop 或实例销毁时自动回滚。
- 强类型值：参数支持 `null`、`boolean`、`integer`（s64）、`float`（有限值）、`text`；`json` 或非有限浮点参数返回 `unsupported-value`。结果沿用 JS 转换规则：安全整数为 `integer`，超出安全范围的整数、decimal、日期时间、BLOB（UTF-8 lossy）为 `text`，JSON/JSONB 数组或对象为 `json`（紧凑 JSON 文本）。
- 限制：每站点最多 64 个在途数据库操作（`too-many-requests`，不排队），单次查询结果不超过 16 MiB（`result-too-large`）；错误只返回固定 `error` variant，不含 DSN、SQL、参数、行内容或驱动原始文本。
- 生命周期与取消：每个 Wasm 站点持有站点级共享的数据库执行运行时与 `DatabaseManager`（`workers > 1` 时所有 HTTP worker 与调度 worker 共用同一连接池和 64 个在途操作上限），连接池在组件实例因 trap/超时/失败重建后复用；请求受 `runtime_timeout` 约束，超时/失败/实例销毁会取消进行中的操作（SQLite 通过进度回调中断慢查询）并回滚未提交事务。连接资源可跨请求复用，但每个实例的资源表独立且实例重建后清空，guest 需重新 `open`。
- 测试边界：SQLite 使用真实文件集成测试；MySQL/PostgreSQL 由共享 `tessera-db` 驱动编译与单元测试覆盖，真实外部数据库联调不在本轮范围。

最小 guest 示例（`wit-bindgen`）：

```wit
world app-db {
  import tessera:database/database@0.1.0;
}
```

```rust
use database_imports::tessera::database::database::{self, Mode, Value};

let conn = database::open(None, Mode::Auto).await?;
conn.exec(
    "CREATE TABLE IF NOT EXISTS items (id TEXT PRIMARY KEY, name TEXT)".into(),
    vec![],
)
.await?;
conn.exec(
    "INSERT INTO items (id, name) VALUES (?, ?)".into(),
    vec![Value::Text("a".into()), Value::Text("alpha".into())],
)
.await?;
let mut rows = conn
    .query(
        "SELECT id, name FROM items WHERE id = ?".into(),
        vec![Value::Text("a".into())],
    )
    .await?;
while let Some(row) = rows.next().await {
    let _ = row;
}
```

## 安全与限制

- HTTPS 有两种模式：配置 `server.https_listen` 时由 tessera 自己用 local 部署证书对外提供 HTTPS（支持 HTTP/1.1、HTTP/2、SNI 精确/通配符匹配与证书自动刷新）；不配置时仍由前置 ALB/Nginx 承担。HTTP-01 验证要求公网 80 端口的 `http://<domain>/.well-known/acme-challenge/<token>` 能到达 tessera（自托管模式可设 `listen = "0.0.0.0:80"`，或由 ALB HTTP 80 监听/Nginx 反代转发）；TLS-ALPN-01 要求公网 TCP 443 直达 `server.https_listen`（前置代理需 TLS 透传，不能做 TLS 终止）；宿主自身的 HTTPS 重定向不会拦截 HTTP-01 路径。通配符证书必须使用 DNS-01。
- 配置不使用环境变量；日志与内置模块错误不记录请求体/响应体、查询串、userinfo、Authorization/Cookie、完整 Header、密钥、PEM/TLS 私钥、JWT token、DSN 或 SQL 参数；证书私钥、ACME 账户密钥、AK/SK（`access_key_secret`/`secret_key`）等凭据不会写入日志。
- 宿主拒绝路径穿越、百分号编码逃逸与符号链接逃逸；服务端文件永不静态暴露。
- 挂载路径独占：宿主先按外部路径选站并剥离挂载前缀，再交给子站点 runtime/proxy/static；根路径站点不得截获其他挂载前缀下的请求；`/prefix` 无尾斜杠返回 `308` 到 `/prefix/`（保留 query）。挂载路径仅支持精确段前缀，不支持路径通配符、正则或 URL 重写规则；挂载路径与请求原始 URL 路径按字节匹配，不做百分号解码/规范化，非 ASCII 段请使用百分号编码的 ASCII 形式。
- 站点内 `app.static("/static", ...)`、`app.proxy`、JS 路由与 `app.notFound` 都只看到剥离前缀后的内部路径，因此多个站点可以同时挂载 `/static/...` 而互不冲突；但宿主不自动重写响应 HTML/JS 中的 URL、`Location` 或 `Set-Cookie`：页面与脚本中的资源/API 链接必须使用 `base_url`（已包含挂载路径）或相对路径，写死的根绝对路径（如 `/static/app.css`）会命中根路径站点（或 404），Cookie `Path` 需站点自行按挂载路径设置。浏览器 `localStorage` 等存储按 origin 共享，同域名不同挂载路径站点之间不隔离。
- `/api/healthz` 与 ACME 验证路径（`/.well-known/acme-challenge/`）由宿主优先处理（先于 HTTPS 重定向与站点路由），不进入任何路径站点；HTTP→HTTPS 重定向优先使用全局 `https://` 的 `server.base_url`，未配置时使用命中站点 `base_url` 的 origin 加原始外部路径与查询串，不重复拼接挂载前缀。
- JS 内置模块 `http` / `hash` / `crypto` / `jwt` / `url` 已提供；JS 站点的完整 `app.db` 数据库运行时（SQLite/Turso、MySQL/PostgreSQL sqlx、连接池、查询构建器、`raw`/`exec`、事务、命名连接与读写分离）已提供。SQLite 通过真实本地集成测试；MySQL/PostgreSQL 本轮仅覆盖编译与单元测试，真实数据库联调待后续安排。
- 服务端 JS 不是 Node.js 运行时，不提供 npm 生态、`fs`、`process.env`、`setTimeout` 或上述 5 个模块之外的 Node 内置模块。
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

仓库内 `sites/inkos/` 为示例站点；原 `guizhouxinfu` 官网已拆分至独立私有仓库 `daemtri/guizhouxinfu`，部署时复制为 `sites/guizhouxinfu/` 即可，仍可直接用 `tessera check --site` 校验。

## 开发

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --locked
```

技术栈：Rust（edition 2024）、Tokio、Axum/Hyper、Boa、Wasmtime + wasmtime-wasi/-http/-config/-keyvalue、moka（站点共享 KV 容量/TTL 淘汰）、tessera-db（共用的 SQLite/Turso、MySQL/PostgreSQL sqlx 运行时）、MiniJinja、TOML/serde、clap、notify、tracing。
