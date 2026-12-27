# 页面由站点 JS 渲染设计（v1.4.0）

日期：2026-12-28
状态：已确认，待实现

## 背景与取代关系

在 `docs/superpowers/specs/2026-12-27-persistent-site-js-runtime-design.md`（常驻站点 JS runtime）基础上，本设计进一步把**页面渲染从构建期 Go 模板生成迁移到站点 JS 处理器**：

- Go 不再默认读取 `[[pages]]` 或在构建期渲染页面 HTML，也不再构建期生成 `sitemap.xml`/`robots.txt`。
- 所有页面（如首页、服务、关于、隐私、404）由站点根目录 `index.js` 在加载阶段注册路由，请求到来时由处理器执行逻辑、调用 Go 提供的模板引擎方法渲染模板并返回响应。
- 站点可以是纯静态文件（`index.js` 只注册静态目录）或带动态代码（注册路由/定时任务）。
- 保留常驻 runtime、每站点单事件循环、相对 `require`、`app.static`、路由/定时任务、热重载、未知 Host 重扫、静态目录安全与自动 SSL 等既有能力。
- 同步修复 v1.3.0 独立审查的 Important 项及可低成本处理的 Minor 项；新版本号为 **1.4.0**。

## 1. 站点源与生成产物

### 1.1 站点源 `sites/<id>/`

```text
sites/<id>/
├── site.toml              # [site] + 顶层站点数据；不再有 [[pages]]
├── index.js               # 必需：服务端 JS 入口
├── lib/*.js               # 可选：相对 require 模块
├── templates/*.html       # 可选：Go html/template 模板（运行时渲染）
├── static/**              # 可选：前端静态资源（生成到 public/static/**）
└── public/**              # 可选：原样静态文件（生成到 public/**）
```

### 1.2 产物 `<out>/<id>/`

```text
<out>/<id>/
├── site.json              # id/hosts/default/base_url/asset_version/data
├── index.js               # 服务端入口
├── ...服务端 JS 模块      # 除 templates/static/public 外的 .js，保持相对路径
├── templates/**           # 原样复制的 .html 模板
└── public/
    ├── static/**          # 由站点源 static/** 复制（若存在）
    └── ...                # 由站点源 public/** 原样复制（若存在）
```

- 生成器不再写入页面 HTML、`sitemap.xml`、`robots.txt`；这些由站点 JS 路由或源 `public/` 静态文件提供。
- 必需站点根 `index.js`（普通文件）；服务端 JS 模块为站点源中除 `templates/`、`static/`、`public/` 外的所有 `.js`（保持相对路径，拒绝符号链接/特殊文件）。
- `templates/` 仅允许普通 `.html` 文件（可不存在/为空）；发现非 `.html`/符号链接/特殊文件报错；保留相对路径复制。
- `static/**` 复制到 `public/static/**`；可选 `public/**` 复制到 `public/**`；两者冲突（同一输出相对路径）报错；`static` 或 `public` 可不存在（纯动态或纯静态站点均可）。拒绝符号链接复制。
- `asset_version`：完成复制后对 `public/**` 全部文件按相对路径排序计算 SHA-256 前 10 位十六进制（无 `public/` 文件时为空内容哈希前 10 位），写入 `site.json`。
- `site.json` 字段：
  - `id`、`hosts`、`default`：同现有 `SiteRuntimeMeta`；
  - `base_url`：`[site].base_url`；
  - `asset_version`：上述 10 位哈希；
  - `data`：`site.toml` 顶层数据（除 `site` 外的 TOML 数据的 JSON 形式）。
- `site.toml` 仅允许 `[site]`（`id/hosts/base_url/default`）与顶层数据键；出现 `[[pages]]`/顶层 `pages` 报错并提示改用 `index.js` 路由与模板渲染；未知 `[site]` 字段/非法 Host/非法 `base_url`/保留字段冲突仍报错。
- 生成失败/模板复制失败不产生半成品；输出根目录权限 `0755`；原子替换失败恢复旧输出（保留既有行为）。

## 2. 运行时模板引擎

- 站点加载时 Go 解析 `<siteDir>/templates/**/*.html`（`html/template`；模板名使用文件基本名，模板目录不存在/为空时模板集为空，纯静态站点正常加载）；模板解析失败使站点加载失败（与 JS 编译/执行失败同样处理：启动时站点不可用，热重载时保留旧 runtime）。
- 模板文件列表纳入站点 watcher 的依赖文件集合；模板修改/删除/新增触发站点 runtime 重建（成功替换、失败保留旧 runtime/旧模板）。
- JS 全局 `app` 增加只读信息：
  - `app.data`：`site.json.data` 的 JS 对象副本（站点数据，可供逻辑读取；JS 修改不回写 Go 模板数据）。
  - `app.baseURL`：`site.json.base_url` 字符串。
  - `app.assetVersion`：`site.json.asset_version` 字符串。
- Go 提供 `ctx.render(templateName, data[, status])`：
  - `templateName` 必须是非空字符串、`.html` 后缀、仅基本文件名（不含 `/`、`\`、NUL、`..`）；模板不存在时返回 500 错误响应并记录 ERROR（含站点、路由、模板名）。
  - `data` 可选 JS 对象（undefined/null 视为空对象；非对象返回 500 错误响应并记录 ERROR）。
  - `status` 可选，默认 200；提供时必须是 `200..599` 整数，否则返回 500 错误响应。
  - 模板数据合并顺序（后者覆盖前者）：
    1. `site.json.data` 站点顶层数据（Go 侧保存的原始副本）；
    2. 自动基础变量：`BaseURL`=`site.json.base_url`；`AssetVersion`=`site.json.asset_version`；`Year`=服务器本地当前年份；`Path`=请求 `ctx.path`；`Canonical`=`BaseURL + Path`（`BaseURL` 为空时为 `Path`）；`OGImage`=`BaseURL + "/static/img/og-cover.png"`（`BaseURL` 为空时为 `/static/img/og-cover.png`）；
    3. JS 传入 `data`。
  - `JSONLD` 字段特殊处理：若存在且非 null，若为字符串则转为 `template.JS` 原样注入，否则 JSON 序列化后转为 `template.JS`；其他字段保持 `html/template` 自动转义。
  - 成功返回 `runtimeResponse`：默认状态 200（或指定状态）、`Content-Type: text/html; charset=utf-8`、`Cache-Control: no-cache`；
  - 模板执行错误（如执行期类型错误）记录 ERROR（站点、路由、模板名、错误信息），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`；`ctx.render` 仅在请求处理器（含 `notFound` 处理器）上下文有效。
- 仅允许站点模板目录内的文件参与解析/渲染（不暴露文件内容或文件系统 API）。

## 3. `app.notFound(handler)`

- 新增加载阶段注册 API：`app.notFound(handler)`；`handler` 必须为函数；同一站点重复注册报错；加载完成后调用抛错；热重载时随新 runtime 重新注册（失败保留旧 runtime/旧 notFound）。
- 触发条件：非 `/api` 路径的 `GET`/`HEAD` 请求，在精确路由与静态目录都未命中时调用 notFound 处理器；处理器遵循与其他路由相同的 `ctx`、响应助手、状态码、超时（2s）与错误处理语义；默认状态由处理器返回值/`ctx.render(..., status)` 决定（通常传 404）。
- 未注册 notFound 时保持现有回退：根静态挂载 `404.html` → 纯文本 404。
- `/api`、`/api/*` 未命中仍返回 JSON 404 `接口不存在`，不调用 notFound；非 GET/HEAD 的非 API 未匹配请求保持 405 `Allow: GET, HEAD`；已知路由路径但方法不匹配仍 405 `Allow`。
- 处理器内可调用 `ctx.render("404.html", data, 404)` 渲染模板。

## 4. 站点数据、Xinfu 站点迁移

- `sites/guizhouxinfu/site.toml`：删除全部 `[[pages]]`；保留 `[site]` 与顶层 `Company/Services/Steps/Principles/Values/BrandChars/ScopeGroups/Licensed/ScopeRaw/GeneralCount/LicensedCount/Interests/MapURL` 等数据。
- 新增 `sites/guizhouxinfu/lib/pages.js`：页面元数据（Title/Desc/BodyClass/JSONLD 等）与处理器：
  - `/`→`home.html`、`/services`→`services.html`、`/about`→`about.html`、`/scope`→`scope.html`、`/contact`→`contact.html`、`/privacy`→`privacy.html`，处理器调用 `ctx.render(template, data)`；
  - `sitemap`：`GET /sitemap.xml` 返回 XML（含 `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy`，不含 `/404`、`/api`），`Content-Type: application/xml; charset=utf-8`；
  - `robots`：`GET /robots.txt` 返回 `User-agent: * / Allow: / / Disallow: /api/ / Sitemap: <base>/sitemap.xml`；
  - `notFound`：调用 `ctx.render("404.html", 页面数据含 Path="/404"/Canonical="", 404)`。
- `sites/guizhouxinfu/index.js`：
  ```js
  var contact = require("./lib/contact");
  var pages = require("./lib/pages");
  app.static("/static", "public/static");
  app.get("/", pages.home);
  app.get("/services", pages.services);
  app.get("/about", pages.about);
  app.get("/scope", pages.scope);
  app.get("/contact", pages.contact);
  app.get("/privacy", pages.privacy);
  app.get("/sitemap.xml", pages.sitemap);
  app.get("/robots.txt", pages.robots);
  app.post("/api/contact", contact.post);
  app.notFound(pages.notFound);
  ```
- 迁移模板页面元数据到 `lib/pages.js`：原 `site.toml` 的 7 个 `[[pages]]` 的 `title/description/body_class/jsonld`（含 home 的 Organization JSON-LD）迁入 JS 页面数据；404 JSONLD 为空。
- 页面渲染依赖自动合并的站点数据与基础变量；模板文件保持现有字段（`Title/Desc/Path/Canonical/BaseURL/AssetVersion/BodyClass/JSONLD/Year/OGImage` + 顶层数据键），无需改变页面设计。
- 隐私说明文案修正（与不落盘表单一致）：
  - 侧栏提示、`#rights`、`#minor`、`#contact-privacy` 不再引导通过 `/contact` 表单提交隐私/未成年人请求或承诺经表单处理；改为前往办公地址/联系负责人；删除“在线联系：提交项目咨询或隐私请求”表单引导；
  - 隐私页 metadata description 改为说明表单内容仅用于即时校验、不保存，不再宣称收集/使用/保护表单信息。
- 联系方式页面保持已修正的不保存文案。
- 生成产物 `dist/sites/guizhouxinfu/`：含 `site.json`、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/**`、`public/static/**`；不再包含 `public/*.html`、`public/sitemap.xml`、`public/robots.txt`。

## 5. v1.3.0 审查修复要求

### Important

1. **返回 JS getter/Proxy 异常安全**：`responseFromValue` 的 `Export()` 等转换必须处于 `runJS` 保护范围；getter/Proxy 抛错/panic 记录 ERROR（含站点、路由）并返回 500 JSON `接口处理失败`，不能返回 204。新增回归测试。
2. **超时中断握手**：`runJS` 的 deadline 回调与函数完成使用互斥/完成标记串行化：finish 后 deadline 不得再调用 `vm.Interrupt`，随后再 `ClearInterrupt`；避免边界完成请求污染下一次请求/定时任务。新增压力/回归测试。
3. **registry 不持写锁加载/停止**：站点扫描、读取 `site.json`、加载新 runtime、停止被删除 runtime 不在 `siteRegistry.mu` 写锁内；仅在替换 `byHost/sites/def` 时短暂持锁；未知 Host 重扫（scanMu 串行）不能阻塞已知 Host 请求。新增并发测试（加载慢/失败站点时已知站点快速响应）。
4. **重复 site id 与严格 metadata**：扫描时校验 `id`（非空、匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`）、`hosts`（非空、合法域名、不允许通配符）；重复 id 记录 ERROR 并跳过后续目录且不为被跳过目录创建 runtime；所有创建但未保留的 runtime 必须停止，不能泄漏定时器/句柄；`SiteServer.Stop()` 停止所有保留 runtime/watcher。
5. **隐私说明文案**：按第 4 节修正 `privacy.html` 与页面 metadata，更新 README 同步声明，并新增文案测试（隐私页不再含 `/contact` 表单引导/旧承诺）。

### Minor（本轮一并处理）

- cron：`DOM/DOW_STAR` 语义与 Vixie 对齐（字段以 `*` 开头，包括 `*/n`，视为不受限）；新增 `*/1 * 1` 等测试。
- 重载顺序：先停止旧 runtime/旧定时器，再启动新 runtime 定时器，避免短间隔任务短暂重叠。
- watcher 指纹：`StartWatcher` 使用成功加载时的文件指纹作为初值；watcher 重载后基于加载尝试快照比较，避免加载期间修改被吞；`Stop` 取消的 `Load` 不记录热重载失败日志。
- 静态请求生命周期：runtime 增加 in-flight 引用计数；旧 runtime 停止时等待在途请求完成后再关闭 `os.Root`（避免重载/停止瞬间合法静态资源偶发 404）。
- 失败扫描节流：`os.ReadDir(sitesRoot)` 失败时也更新 `lastScan`，避免每个未知 Host 重复扫描/刷日志。
- 停止取消排队任务：`runtimeInstance` job 携带 done/ran 状态，停止时未执行的任务立即唤醒调用方返回失败，不等待 `timeout+1s`。
- 测试补充：getter/Proxy 500、超时握手、并发重扫、重复 id/非法 metadata、cron `*/n`、隐私文案、模板渲染/热重载/notFound、模板变更。

## 6. 兼容性约束

- 保留 `/api/healthz`、`ctx.json`/`ctx.text`/普通返回值/204、ctx 字段与 bodyError、64KB/413、2s/504、安全头、gzip、HTTPS 重定向、静态目录安全（`os.Root`、保留文件）、require 规则、`app.every`/`app.cron`、热重载/未知 Host 重扫节流、自动 SSL 多证书/通配符配置与行为。
- `-base-url` 规范化/校验、`[sites] root`、`-generate` 不加载配置/凭证等保持。
- 纯静态站点仍需要根 `index.js`（只调用 `app.static`）；不调用模板引擎也能正常服务。

## 7. 测试与验收

- 生成器：新布局（templates/static/public 复制、无 HTML/sitemap/robots、site.json 扩展与 asset_version、data、0755、纯静态站点、`[[pages]]` 报错、模板非 html/符号链接报错、冲突输出报错、失败保留旧输出）。
- Runtime 模板：`ctx.render` 合并顺序/自动变量/JSONLD 转义/状态码/默认头/模板名安全/错误 500/日志、`app.data/app.baseURL/app.assetVersion`、模板热重载成功/失败保留旧、模板删除/新增恢复、`app.notFound` 触发/404/HEAD/`/api` 不触发/非 GET 行为/重复注册/热重载替换。
- Xinfu 集成：生成真实站点后经服务器验证 6 个页面动态渲染 200、内容/ICP/联系页/隐私页文案、404 自定义模板 404、sitemap/robots 内容与 Content-Type、静态资源、联系表单全部契约/字节上限/不落盘；模板/JS 热重载。
- 审查修复回归：getter/Proxy 500、超时握手压力、并发重扫不阻塞、重复 id/非法 metadata/无泄漏、cron `*/n`、模板/静态 in-flight、停止取消任务等。
- 全量 `go test ./... -count=1`、`go vet ./...`、`go fmt ./...`；`build.ps1 -Version 1.4.0`；本地端到端；部署 v1.4.0 到 ECS 并验证（页面动态渲染、404、sitemap/robots、静态安全、联系表单不落盘、自动 SSL 证书/ALB 不变、多站点临时目录/热重载），更新 README 验证记录。
