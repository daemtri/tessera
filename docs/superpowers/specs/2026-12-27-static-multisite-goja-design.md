# 多站点全静态托管与 goja 服务端 JS 设计

日期：2026-12-27
状态：已确认（待实现）

## 1. 背景与目标

当前官网为 Go 单二进制：模板与静态资源通过 `go:embed` 内嵌，模板服务端渲染，联系表单由 Go 的 `/api/contact` 校验并保存到 `leads.jsonl`。

目标：

- 网站静态化：每个官网的 HTML、CSS、JS、字体、图片、sitemap、robots、404 全部是构建期生成的静态文件。
- 运行时 Go 程序支持**多个官网**：部署时把不同站点的静态文件与元数据上传到站点根目录下的不同子目录，Go 按请求 `Host` 选择站点。
- 每个站点分为**静态代码**（`public/`）和**服务端代码**（`server/`）；`server/*.js` 提供 HTTP 接口，由宿主内嵌的 **goja** 引擎执行。
- 联系表单改由站点 `server/contact.js` 接口处理，校验后返回成功编号，**不落盘**（不保存留言）。
- 仓库支持多个官网：每个站点有独立的模板、静态资源、内容配置与服务端 JS 目录；通过构建生成该站点的静态部署目录。
- 现有自动 SSL（Let's Encrypt ACME + 阿里云 DNS/CAS/ALB、多证书/通配符）配置继续有效。

## 2. 非目标

- 不提供多租户后台、热部署 API、远程代码上传或站点管理界面；站点文件由运维上传。
- 不向站点 JS 暴露文件系统、网络（fetch/HTTP 客户端）或持久化存储能力；接口不落盘。
- 不支持站点服务端 JS 之间共享运行时状态；每个请求使用全新运行时。
- 不自动创建 DNS/ALB；新增站点域名沿用已有流程配置解析与 `config.toml` 证书目标。
- 不实现运行时动态模板渲染；HTML 只在构建期生成。

## 3. 目录与部署结构

### 3.1 仓库源码（每站点独立）

```text
sites/
  guizhouxinfu/
    site.toml          # 站点元数据、模板数据、页面列表
    templates/*.html   # 该站点独立 Go html/template 模板
    static/**          # CSS/JS/字体/图片等静态资源
    server/            # 服务端 JS 接口（goja 执行）
      contact.js
```

- 每个站点完全独立，不共享模板/样式；新增官网只需增加 `sites/<id>/`。
- `server/` 可选；没有服务端 JS 的站点只提供静态页面。

### 3.2 生成并部署后的站点目录

```text
/mnt/app/website/sites/<id>/
├── site.json          # 运行时元数据（id、hosts、default）
├── public/            # 仅此目录作为静态 HTTP 根
│   ├── index.html
│   ├── services/index.html
│   ├── ...
│   ├── 404.html
│   ├── sitemap.xml
│   ├── robots.txt
│   └── static/**
└── server/            # goja 接口脚本，绝不作为静态文件暴露
    └── contact.js
```

- `/mnt/app/website/config.toml` 增加 `[sites] root = "sites"`（相对路径相对于 `config.toml` 所在目录；无配置文件时默认 `<可执行文件目录>/sites`）。
- 运行时扫描 `sites/*/site.json` 注册站点。

### 3.3 `site.json`

```json
{
  "id": "guizhouxinfu",
  "hosts": ["guizhouxinfu.com", "www.guizhouxinfu.com"],
  "default": true
}
```

- `hosts`：小写主机名，不带协议/端口/路径；同一 host 不得出现在多个站点。
- `default`：未匹配 Host 时的回退站点；最多一个站点为 `true`。
- `id`：站点标识（与 `[site].id` 一致，用于日志）。

## 4. 源站点配置 `site.toml`

示例：

```toml
[site]
id = "guizhouxinfu"
hosts = ["guizhouxinfu.com", "www.guizhouxinfu.com"]
base_url = "https://guizhouxinfu.com"
default = true

# 除 site/pages 外的顶层键作为模板数据，原样传给模板
[Company]
Name = "贵州馨抚网络科技有限公司贵阳第二分公司"
# ...
[[Services]]
Title = "软件定制与系统集成"
# ...

[[pages]]
path = "/"
template = "home.html"
title = "馨抚科技 · 让技术有温度，让增长有回响 | 贵阳企业数字化服务"
description = "……"
body_class = "page-home"
jsonld = '''{"@context":"https://schema.org", ...}'''

[[pages]]
path = "/services"
template = "services.html"
title = "服务矩阵 · 馨抚科技"
description = "……"
body_class = "page-services"

[[pages]]
path = "/404"
template = "404.html"
title = "页面未找到 · 馨抚科技"
description = "……"
body_class = "page-404"
```

字段规则：

- `[site].id` 必填（`^[a-z0-9][a-z0-9_-]{0,31}$`）；`hosts` 必填非空且合法主机名；`base_url` 必填 `http(s)://` 开头且无末尾 `/`；`default` 可选。
- `[[pages]]` 至少一个；`path` 唯一、以 `/` 开头；`template` 必须在 `templates/` 中存在；`title`、`description`、`body_class` 必填；`jsonld` 可选（原始 JSON 字符串）。
- 输出映射：
  - `path == "/"` → `public/index.html`
  - `path == "/404"` → `public/404.html`
  - 其它 `path` → `public/<path>/index.html`（如 `/services` → `public/services/index.html`）
- 除 `site`、`pages` 外的顶层 TOML 键组成模板数据；`site.toml` 中不得出现与生成器保留字冲突的顶层键（`Title`、`Desc`、`Path`、`Canonical`、`BaseURL`、`AssetVersion`、`BodyClass`、`JSONLD`、`Year`、`OGImage` 由生成器提供）。

生成器注入的页面字段：

| 字段 | 值 |
| --- | --- |
| `Title` | 页面 `title` |
| `Desc` | 页面 `description` |
| `Path` | 页面 `path` |
| `Canonical` | `base_url + path`（`/` 保持 `/`） |
| `BaseURL` | `[site].base_url` |
| `AssetVersion` | `static/` 全部文件内容的 SHA-256 前 10 位十六进制 |
| `BodyClass` | 页面 `body_class` |
| `JSONLD` | 页面 `jsonld`（以 `template.JS` 注入）；为空时省略 |
| `Year` | 构建时当前年份 |
| `OGImage` | `base_url + "/static/img/og-cover.png"` |

生成器同时：

- 复制 `static/**` → `public/static/**`；
- 生成 `public/sitemap.xml`（所有 `path != "/404"` 的页面）与 `public/robots.txt`（`User-agent: *`、`Allow: /`、`Disallow: /api/`、`Sitemap: <base_url>/sitemap.xml`）；
- 复制 `server/**` → 输出目录 `server/**`（原样，不执行/不内嵌）；
- 写入 `site.json`。

## 5. 静态生成命令

- 在 Go 二进制中增加生成模式：
  `xinfu-site -generate <siteSourceDir> -out <outputDir>`
  - 生成成功后退出码 0；模板/配置/文件错误打印错误并以非零退出。
  - 生成模式不加载 AK/SK、不启动 HTTP 服务、不访问网络。
- `build.ps1` 在构建二进制后遍历 `sites/*`，对每个站点调用 `dist/xinfu-site-windows-amd64.exe -generate sites\<id> -out dist\sites\<id>`。
- 现有 `sites/guizhouxinfu/` 由当前 `web/templates`、`web/static`、`content.go` 数据与 `app.go` 页面元数据迁移而来，保持所有页面路径、URL、设计、ICP 页脚不变。

## 6. 运行时多站点静态服务器

### 6.1 站点发现与 Host 匹配

- 启动时读取 `[sites].root` 下所有 `<dir>/site.json` 注册站点；目录/JSON 无效的站点记录 ERROR 并忽略。
- 请求 `Host` 规范化：去端口、转小写；按 `site.json.hosts` 匹配。
- 未匹配时使用 `default = true` 的站点；无默认站点时：静态请求返回站点无关 404 页面（或纯文本 404），`/api/*` 返回 404 JSON。
- 未知 Host 触发一次站点目录重新扫描后重试匹配（新增站点上传后无需重启即可发现）；已有站点的 `public/` 文件更新实时读取。
- 站点元数据（`site.json`）变更后重启服务生效；文档说明。

### 6.2 静态文件服务

- 仅从匹配站点的 `public/` 目录读取文件；`server/` 与 `site.json` 永不作为静态文件提供（路径 `/server/...`、`/site.json` 等返回 404）。
- 路径安全：清理路径并拒绝 `..`、反斜杠、空字节等穿越；不提供目录列表。
- Clean URL：
  1. 路径为 `/` → `public/index.html`；
  2. 若 `public/<path>` 为文件 → 直接返回（如 `/static/css/site.css`、`/favicon.ico`、`/sitemap.xml`）；
  3. 否则尝试 `public/<path>/index.html`（`/services` 与 `/services/` 均可用）；
  4. 未命中 → 返回该站点 `public/404.html`（若存在，状态 404）否则纯文本 404。
- 仅支持 GET/HEAD；其他方法返回 405（`Allow: GET, HEAD`）。
- 响应头沿用安全头（CSP、X-Content-Type-Options、X-Frame-Options、Referrer-Policy、Permissions-Policy）；文本响应支持 gzip；HTML 使用 `Cache-Control: no-cache`，静态资源非哈希文件 7 天，`/static/` 下 CSS/JS 长期缓存（模板通过 `?v=AssetVersion` 指纹）。
- `/api/healthz` 为宿主保留接口：返回原有 JSON（`ok/service/version/time`），不经过站点 JS。
- HTTP→HTTPS 重定向保留：`-base-url` 以 `https://` 开头且 `X-Forwarded-Proto: http` 时 301/308 跳转（`/api/healthz` 豁免）。

## 7. goja 服务端 JS 运行时

- 依赖：`github.com/dop251/goja`（选择兼容 Go 1.24 的版本）。
- 路由映射（按匹配站点的 `server/` 目录）：
  - 文件 `server/contact.js` → `/api/contact`
  - `server/foo/bar.js` → `/api/foo/bar`
  - `server/index.js` → `/api`；`server/foo/index.js` → `/api/foo`
  - 仅 `.js` 文件；按目录递归扫描；同一站点重复路由记录 ERROR 并跳过后续冲突文件。
- `/api/healthz` 优先由宿主处理；站点 `server/healthz.js` 不会覆盖它。
- 模块约定：CommonJS 风格
  ```js
  module.exports = {
    post: function (ctx) {
      var body = ctx.body || {};
      // ...
      return ctx.json(200, { ok: true, id: "..." });
    },
    get: function (ctx) { ... },
    any: function (ctx) { ... }
  };
  ```
  - 支持的方法键：`get`、`post`、`put`、`patch`、`delete`、`head`、`options` 或 `any`（小写；`any` 作为未匹配具体方法时的兜底）。
  - 未导出对应方法且无 `any` → 405 JSON，响应 `Allow` 头列出该模块导出的方法。
  - 路由不存在 → 404 JSON `{"ok":false,"error":"接口不存在"}`。
- `ctx` 对象：
  - `method`（大写字符串）、`path`（请求路径）、`host`（规范化 Host）、`headers`（小写键→字符串）、`query`（键→首个值字符串）
  - `body`：当 `Content-Type` 为 `application/json` 且解析成功时为解析后的 JS 值；无请求体或非 JSON 时为 `null`；解析失败时为 `null`
  - `bodyText`：原始请求体文本（最多 64KB）
  - `bodyError`：JSON 解析失败时的错误字符串，否则为空字符串
  - 响应助手：
    - `ctx.json(status, value[, headers])` → JSON 响应（自动序列化 `value`，默认 `Content-Type: application/json; charset=utf-8`，`Cache-Control: no-store`）
    - `ctx.text(status, text[, headers])` → 文本响应（默认 `text/plain; charset=utf-8`）
    - `headers` 为可选 JS 对象，键值均为字符串，补充/覆盖响应头
  - 处理器返回值：
    - 返回 `ctx.json`/`ctx.text` 响应对象 → 按该响应发送；
    - 返回普通 JS 对象/数组/字符串/数字/布尔 → 作为 200 JSON 发送；
    - 返回 `undefined` → 204 No Content。
- 执行与隔离：
  - 每个请求创建新的 `goja.Runtime`；脚本源码用 `goja.Compile` 编译并缓存（按站点、路由、文件修改时间/大小失效重编译），并发安全。
  - 脚本以 `(function(module, exports){ <源码> })` 包装执行，提供 `module`/`exports` 对象；不提供 `require`、`process`、文件系统、网络或持久化 API。
  - 提供 `console.log/info/warn/error` 映射到宿主 `slog`（带站点与路由字段，不记录请求体/响应体）。
  - 请求体上限 64KB，超限返回 413 JSON。
  - 单请求执行超时 2 秒：用 `goja.Interrupt` 中断并返回 504 JSON `{"ok":false,"error":"接口处理超时"}`。
  - 未捕获的 JS 异常/Go panic：记录 ERROR（含站点、路由、错误信息），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。
  - 响应大小不设硬限制（脚本为受信任的站点文件）。
- 站点 `server/` 目录变化（新增/修改 JS 文件）在下一次请求时自动重新扫描/重新编译，无需重启。

## 8. 联系表单迁移

- 前端 `site.js` 保持现有表单校验与 `fetch('/api/contact')` 交互流程（字段错误、成功编号展示）。
- `sites/guizhouxinfu/server/contact.js` 实现与旧 Go 版一致的接口契约（POST，最多 16KB 逻辑可沿用宿主 64KB 限制）：
  - 字段校验规则：称呼必填 ≤40 字；公司 ≤100 字；手机/固话格式；邮箱格式；手机与邮箱至少一项；`interest` 必须是六个服务方向之一；留言 10–2000 字；`consent` 必须为 `true`。
  - 蜜罐字段 `website` 非空时直接返回成功编号（不落盘）。
  - 成功：`200 {"ok":true,"id":"XF-YYYYMMDD-XXXXXX"}`（编号在 JS 中生成）。
  - 校验失败：`422 {"ok":false,"error":"请检查表单中标出的内容。","fields":{...}}`。
  - 请求体非法 JSON/未知字段/超大/错误方法等处理与前端预期兼容（非法 JSON 400、未知字段 400、超大 413、非 POST 405）。
  - **不保存任何留言，不写入磁盘**；不提供服务端限流（无状态）。
- 删除 Go 侧 `contact.go`、`/api/contact` 路由、留言 JSONL 存储、限流器及相关 README 描述；`data/` 目录仅保留 SSL 文件。
- 隐私说明页文案改为：表单内容仅用于提交时的即时校验处理，不会保存或用于其他用途。

## 9. 代码结构调整

- 新增 `sitegen.go`：`-generate` 模式、模板渲染、静态资源复制、`sitemap.xml`/`robots.txt`/`site.json` 生成。
- 新增/重写 `server.go`（或拆分 `sites.go`、`static.go`、`jsserver.go`）：多站点扫描、Host 路由、静态文件处理、goja 路由与执行、安全头/gzip/重定向。
- 保留/迁移 `app.go` 中的安全头、gzip、HTTP→HTTPS 重定向能力（适配静态服务器）；移除模板渲染、路由页面、contact 处理、embed 模板/资源。
- `config.go`：`config.toml` 增加 `[sites] root = "sites"`（默认 `sites`）；`[[certificates]]` 可为空（为空时自动 SSL 关闭）；未知字段校验保持不变。
- `main.go`：增加 `-generate`/`-out` 模式与 `-sites-dir`（可选覆盖站点根目录）；配置加载、SSL 启动逻辑保留；`webFS` 内嵌移除。
- 删除 `content.go`、`contact.go`、`web/` 旧目录（内容迁入 `sites/guizhouxinfu/`）。
- 更新 `build.ps1`：构建二进制后生成 `dist/sites/<id>/`。

## 10. 测试

- 静态生成器：
  - 渲染 Xinfu 站点或测试站点 → 输出 index/services/...、404、static、sitemap.xml、robots.txt、site.json、server 复制；
  - 页面字段/AssetVersion/Canonical/JSONLD/Year 正确；`/404` 不进 sitemap；模板错误/缺少模板/缺少字段报错。
- 静态服务器：
  - Host 匹配（大小写/端口）、默认站点、未知 Host 重新扫描、未知 Host 无默认时 404；
  - `/`、`/services`、`/services/`、静态资源、自定义 404、`/server/...` 与 `/site.json` 不可访问；
  - 路径穿越（`..`、编码 `%2e%2e`、反斜杠）拒绝；
  - 缓存头、安全头、gzip、HEAD/405、`/api/healthz`、HTTPS 重定向。
- goja 接口宿主：
  - 文件路由映射、方法分发（具体方法/any/405）、`ctx` 字段与 query/headers/body/bodyError、`ctx.json`/`ctx.text`/普通返回值/204；
  - 未捕获异常 500、超时中断 504、超大请求体 413、未知接口 404 JSON；
  - 脚本修改后重新编译、站点间隔离、每次请求独立运行时（无跨请求状态）；
  - 请求体/响应体不写日志、无文件系统/网络 API。
- 联系表单 JS：
  - 校验规则、蜜罐、成功编号格式、不落盘（`data/` 不产生文件）；
  - 通过宿主 HTTP 路径 `/api/contact` 端到端测试；`GET /api/contact` 405。
- 回归：`go vet ./...`、`go test ./...`、三平台构建、静态站点生成、现有页面内容/ICP 页脚/URL 一致。

## 11. 部署与迁移

- 生产升级 v1.2.0：
  - 构建并生成 `dist/sites/guizhouxinfu/`；
  - 上传二进制到 `/mnt/app/website/xinfu-site`，上传站点目录到 `/mnt/app/website/sites/guizhouxinfu/`（含 `public/`、`server/`、`site.json`）；
  - `config.toml` 增加 `[sites] root = "sites"`（保留 `[acme]`、`[alb]`、`[[certificates]]`）；
  - `data/` 中旧 `leads.jsonl` 如存在保留不动或注明不再写入；systemd 参数不变（如需要可加 `-sites-dir`）；重启服务。
- 验证：
  - `https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 返回 200，页面设计与 ICP 页脚正常；未知路径返回自定义 404；
  - `/api/healthz` 返回正常；`POST /api/contact` 经 `server/contact.js` 校验返回成功编号/422，不产生磁盘文件；
  - `/api/contact` 以外的 `/api/*` 返回 404 JSON；`/server/contact.js`、`/site.json` 静态访问 404；
  - 自动 SSL 默认泛域名证书与 ALB 状态不变；HTTP→HTTPS 301 正常；
  - 新增站点验证流程（可选临时测试站点）：上传第二个目录 + `site.json` → 未知 Host 重扫后按 Host 返回不同站点，验证后删除。

## 12. 交付物

- 代码与测试（生成器、多站点静态服务器、goja 宿主、联系表单 JS、迁移后的 `sites/guizhouxinfu/`）。
- 更新 `README.md` 与相关 docs（静态架构、站点源结构、`site.toml`、Go 与 server JS 接口约定、部署流程、联系表单不落盘说明）。
- 构建产物、ECS 部署验证结果、git 提交与推送。
