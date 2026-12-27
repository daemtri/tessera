# 常驻站点 JS 运行时与根目录入口设计

日期：2026-12-27
状态：已确认设计，待编写实现计划

## 背景与取代关系

本设计取代 `docs/superpowers/specs/2026-12-27-static-multisite-goja-design.md` 中与站点服务端 JS 相关的部分（尤其是第 7、8 节及目录布局中的 `server/` 目录）：

- **保留**：静态生成器、多站点 Host 路由、静态文件安全/缓存/安全头/gzip/HTTPS 重定向、`/api/healthz`、自动 SSL 多证书/通配符能力、`config.toml` 的 `[sites]`/`[acme]`/`[alb]`/`[[certificates]]`、联系表单校验规则与不落盘要求。
- **替换**：原“每请求新建 goja runtime、按 `server/<path>.js` 映射接口”的模型，改为“每站点一个常驻 goja runtime，启动时执行站点根目录 `index.js`，由 JS 注册路由、定时任务与静态文件目录”。
- 当前线上运行的 v1.2.0（旧模型）在新实现完成并验证前保持不变。

## 目标

- 服务端 JS 入口固定为站点根目录的 `index.js`，不再使用 `server/` 目录。
- 宿主启动时加载全部站点，每站点一个独立常驻 runtime，`index.js` 只在加载/重载时执行一次。
- JS 顶层执行期间通过全局 `app` 注册 HTTP 路由、定时任务和静态文件目录；状态与模块缓存跨请求保留。
- 支持站点内相对 `require` 模块。
- 已有站点 JS 文件变化自动热重载该站点 runtime；未知 Host 触发站点目录重扫以发现新增站点。
- 保持联系表单不落盘，并修正联系页中“已记录/会联系”等与不落盘矛盾的文案。

## 1. 站点源与生成产物布局

### 1.1 站点源 `sites/<id>/`

```text
sites/<id>/
├── site.toml                  # 站点元数据、顶层数据、[[pages]]
├── index.js                   # 必需：服务端 JS 唯一入口（站点根目录）
├── <other>.js / lib/*.js      # 可选：被 require 的服务端模块（站点根目录及子目录）
├── templates/                 # 页面模板（构建期）
└── static/                    # 静态源（生成到 public/static）
```

### 1.2 生成产物 `<out>/<id>/`

```text
<out>/<id>/
├── site.json                  # 运行时元数据：id / hosts / default
├── index.js                   # 服务端入口
├── <server modules>.js        # 其他服务端模块，保持相对路径
└── public/
    ├── index.html
    ├── <path>/index.html
    ├── 404.html
    ├── sitemap.xml
    ├── robots.txt
    └── static/**
```

### 1.3 生成器规则

- 生成器要求站点根目录存在普通文件 `index.js`，否则返回错误并非零退出。
- 服务端 JS 模块复制规则：复制 `siteDir` 下除 `templates/`、`static/` 外的所有 `.js` 文件到输出根目录，保持相对路径；入口 `index.js` 必须位于根目录。
- 产物中**不再有 `server/` 目录**；源站点的 `server/` 目录不再是特殊目录，迁移后的馨抚站点会删除该目录。
- 模板渲染、静态资源复制、`sitemap.xml`/`robots.txt`/`site.json` 生成规则保持现有行为；`/404` 不进入 sitemap。
- 输出目录根权限必须为 `0755`（临时目录模式不能保留为 `0700`），确保生成用户与运行用户不同时站点可通过目录访问。
- 保留现有输出前校验：输出目录不能与站点源目录相同或互为父子目录；生成失败不留下半成品目录，原子替换失败时保留或恢复旧输出目录。
- 模板扩展名必须为 `.html`；`[[pages]]` 的 `path` 不允许 `/api` 或 `/api/*` 前缀（这些路径保留给宿主与 JS 路由）。

## 2. 常驻运行时模型

### 2.1 隔离与执行

- 每个站点拥有一个独立的 goja runtime 和一个专属事件循环 goroutine；站点间的全局状态、模块缓存、定时任务完全隔离，可并行运行。
- 站点加载时执行一次 `index.js`（以及其 `require` 的模块）；执行完成后保存：
  - 路由表（方法 + 精确路径 → JS 处理器函数）
  - 静态目录挂载表（URL 前缀 → 站点内目录绝对路径）
  - 定时任务表（`every` / `cron`）
- 所有对该 runtime 的 JS 执行（HTTP 处理器、定时任务回调、启动/重载脚本）都在该站点的事件循环中串行进行；同一个 runtime 不允许并发执行。HTTP 请求由宿主 Go handler 接收后投递到站点事件循环并等待结果。
- 全局变量、模块级变量、模块缓存跨请求/跨定时任务保留；这是常驻 runtime 的必要语义。
- 站点启动/重载脚本执行失败时记录错误，不使整个进程退出；详见第 5 节。

### 2.2 JS 全局环境

每个站点 runtime 暴露：

- 全局 `app` 注册对象（第 3 节）。
- 全局 `console`：`console.log/info/warn/error` 映射到宿主 `slog`，带 `site` 字段，以及 `phase`（`load`/`request`/`timer`）和 `route`/`task` 等上下文；不记录请求体/响应体。
- `require(specifier)`：仅支持站点内相对 `.js` 模块（第 2.3 节）。
- 标准 JS 内置对象（`Object`、`Array`、`JSON`、`Math`、`Date`、正则等）由 goja 提供。

不暴露：`process`、`Buffer`、Node 内置模块、`fs`、网络 API、持久化 API、`setTimeout`/`setInterval`（定时任务统一用 `app.every`/`app.cron`）、`__filename`/`__dirname` 等文件系统路径信息。
`app` 注册方法与 `require` 仅在加载阶段（`index.js` 及其模块顶层执行期间）可调用；加载完成后在处理器或定时任务中再次调用注册方法或 `require` 会抛出错误，避免运行中修改路由/任务表或读取文件。

### 2.3 `require` 模块规则

- 仅接受相对路径说明符：以 `./` 或 `../` 开头；拒绝裸模块名、绝对路径、URL、Node 内置模块名。
- 解析基准为当前模块所在目录（入口 `index.js` 的基准为站点根目录）。
- 解析顺序：
  1. 说明符精确指向的文件（必须为 `.js` 文件）；
  2. `<路径>.js`；
  3. 若 `<路径>` 是目录，则 `<路径>/index.js`。
- 所有路径必须解析后仍位于站点根目录内（包含对符号链接真实路径的检查）；越界、NUL、不存在或非普通文件均抛出错误。
- CommonJS 约定：包装为 `(function(module, exports, require){ ... })`；支持 `module.exports = ...` 与 `exports.foo = ...`；每个 runtime 内按绝对路径缓存模块，模块顶层只执行一次；循环引用返回已缓存的部分 `exports` 对象。
- 模块加载仅在站点加载/重载时发生；运行期处理请求与定时任务中不能调用 `require`（调用时抛出错误），运行期不会触发新的文件读取。

## 3. 注册 API

### 3.1 静态目录：`app.static(prefix, dir)`

- `prefix`：必须以 `/` 开头，不允许 `?`、`#`、`\`、NUL、`..` 段或连续 `/`；末尾 `/` 会被规范化移除（`/` 保持为 `/`）。例如 `app.static("/", "public")`、`app.static("/assets", "public/assets")`。
- `dir`：相对站点根目录的目录路径；拒绝空串、绝对路径、NUL、反斜杠、`..` 越界；必须存在且为目录，解析后（含符号链接）必须位于站点根目录内。校验失败在加载阶段抛出错误。
- 允许注册多个前缀；同一前缀重复注册视为加载错误（后注册失败，热重载时保留旧 runtime）。
- 请求匹配使用最长前缀优先；前缀必须按路径边界匹配（`/assets` 匹配 `/assets` 与 `/assets/...`，不匹配 `/assets2`）。一旦命中某个最长前缀，只在该目录内解析，不回退到更短前缀。
- 静态目录映射仅由 JS 注册决定；宿主不再隐式自动挂载 `public/`。馨抚站点的 `index.js` 必须显式调用 `app.static("/", "public")`。

### 3.2 HTTP 路由

- 注册方法：`app.get(path, handler)`、`app.post`、`app.put`、`app.patch`、`app.delete`、`app.head`、`app.options`、`app.any(path, handler)`。
- `path` 必须以 `/` 开头，不允许 `?`、`#`、NUL、`..` 段；只支持**精确路径匹配**，不支持 `:param`、通配符或正则。
- `/api/healthz` 为宿主保留路径，JS 注册该路径视为加载错误。
- 同一方法 + 同一路径重复注册视为加载错误；`any` 作为该路径所有方法的兜底，可与具体方法同时存在（具体方法优先）。
- `handler` 必须是函数，否则注册时抛出错误。
- 路由优先级：宿主 `/api/healthz` > 精确方法处理器 > `any` 处理器 > 静态目录 > 404。
- 方法分发与 `Allow`：
  - 请求方法按大写注册；路由表存在该路径时，无匹配方法且无 `any` 返回 405 JSON，`Allow` 列出该路径已注册方法（若存在 `GET` 则同时包含 `HEAD`）。
  - `HEAD` 优先用 `head` 处理器；无 `head` 但有 `get` 时复用 `get` 处理器并在响应发送时抑制 body；两者都无则看 `any`。
  - `any` 允许所有方法，不返回 405。
- 处理器调用：`handler(ctx)`，沿用现有 `ctx` 字段：
  - `method`（大写）、`path`、`host`（规范化 Host）、`headers`（小写键 → 字符串，多值以 `, ` 连接）、`query`（键 → 首个值）
  - `body`：仅当 `Content-Type` 媒体类型为 `application/json` 时解析；空体/非 JSON/解析失败为 `null`
  - `bodyText`、`bodyError`
  - `ctx.json(status, value[, headers])`：JSON 响应，默认 `Content-Type: application/json; charset=utf-8`、`Cache-Control: no-store`；可序列化失败时返回 500 错误响应
  - `ctx.text(status, text[, headers])`：文本响应，默认 `Content-Type: text/plain; charset=utf-8`、`Cache-Control: no-store`
  - `headers` 为可选 JS 对象，键值转字符串，补充/覆盖响应头（按 HTTP header 规范大小写不敏感覆盖）
- 返回值：
  - `ctx.json`/`ctx.text` 响应对象 → 按该响应发送；
  - 普通 JS 值（对象/数组/字符串/数字/布尔）→ 200 JSON；
  - `undefined`/`null` → 204 No Content。
- 状态码只允许 `200..599`；越界状态码视为处理器错误，返回 500 错误响应（不发送 1xx 中间响应）。
- 请求体上限：宿主统一 64KB；超出返回 413 JSON `{"ok":false,"error":"请求内容过大"}`，处理器不会执行。
- 单次处理器执行超时：2 秒（`vm.Interrupt` 中断）；超时返回 504 JSON `{"ok":false,"error":"接口处理超时"}`；中断后清理中断状态，事件循环继续运行。
- 未捕获异常、panic、返回值序列化失败：记录 ERROR（站点、路由、错误信息，不含请求体/响应体），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。
- 所有 JS 路由响应默认 `Cache-Control: no-store`（响应头可覆盖）。

### 3.3 定时任务

- `app.every(ms, handler)`：
  - `ms` 必须为有限整数且 `>= 1`（NaN、非数字、0、负数在注册时抛错）；
  - `handler` 必须是函数；
  - 注册后经过 `ms` 毫秒首次执行，之后每隔 `ms` 毫秒执行一次；同一任务的执行不会重叠（站点事件循环串行）。
- `app.cron(expr, handler)`：
  - `expr` 为 5 段空白分隔的 cron 表达式：`分 时 日 月 周`，范围分别为 `0-59`、`0-23`、`1-31`、`1-12`、`0-7`（`0` 与 `7` 均表示周日）；
  - 支持 `*`、逗号列表（`a,b,c`）、范围（`a-b`）、步长（`*/n`、`a-b/n`）；
  - `日`（day-of-month）与 `周`（day-of-week）均被限制（非 `*`）时，满足任一即触发（Vixie cron 语义）；否则同时满足；
  - 按宿主本地时区计算下一次触发时间（分钟粒度）；非法表达式在注册时抛出错误；
  - `handler` 必须是函数。
- 定时任务回调调用 `handler()`（无参数；需要时间可在 JS 中使用 `new Date()`）；返回值忽略。
- 回调在所属站点事件循环中执行，与请求处理器串行；单次执行同样受 2 秒超时限制：超时或异常记录 ERROR（带站点、任务类型/表达式或间隔），中断并继续后续调度。
- 站点热重载/停止时，旧 runtime 的全部 `every`/`cron` 定时器必须取消，结束后台等待；不允许旧定时器继续触发。

## 4. 请求处理、静态文件与错误

### 4.1 `/api` 与健康检查

- `GET/HEAD /api/healthz` 永远由宿主处理（即使站点 JS 存在对应路由也会被拒绝注册）；其他方法 405 且 `Allow: GET, HEAD`；返回 `{"ok":true,"service":"xinfu-site","version":"...","time":"..."}`；豁免 HTTPS 重定向。
- `/api` 与 `/api/*` 路径只允许 JS 路由；不进入静态文件回退。未匹配到路由时返回 404 JSON `{"ok":false,"error":"接口不存在"}`。

### 4.2 静态文件解析

- 非 `/api` 请求在路由未命中时，按最长前缀查找 JS 注册的静态目录；未注册任何静态目录或未找到文件则进入 404。
- 路径解析规则保持不变：
  - 拒绝反斜杠、NUL、任意 `..` 段；使用 `path.Clean` 后通过 Go 1.24 `os.OpenRoot` 在注册目录内安全打开/校验（阻止符号链接与 `..` 逃逸）；
  - `/` 与目录路径映射到 `index.html`；`/services` 与 `/services/` 均尝试 `services/index.html`；
  - 禁止目录列表；只允许 `GET`/`HEAD`，其他方法 405 `Allow: GET, HEAD`。
- 永不静态暴露：`site.json`、站点根 `index.js`、以及站点目录中 `public/` 之外的所有 `.js` 服务端模块文件；即使 JS 将站点根目录注册为静态目录，这些文件也必须被拒绝。
- 缓存与内容类型保持现有策略：HTML `no-cache`；CSS/JS 一年 immutable；`sitemap.xml`/`robots.txt` 一小时；图片/字体等 7 天；内容类型使用现有映射表。
- JS 注册的静态目录未设置 `404.html` 时回退纯文本 404。

### 4.3 404 响应

- `/api` 与 `/api/*`：始终 JSON 404 `{"ok":false,"error":"接口不存在"}`（宿主保留）。
- 其他未命中路由与静态文件的请求：
  - 若存在前缀为 `/` 的静态挂载且其目录下存在 `404.html`，返回该文件内容、HTTP 404、`Content-Type: text/html; charset=utf-8`、`Cache-Control: no-cache`（HEAD 不发送 body）；
  - 否则纯文本 404。
- 路由路径存在但方法不匹配（且无 `any`）返回 405 JSON（`Allow` 头），优先于静态回退与 404；响应体包含 `{"ok":false,"error":"不支持的请求方法"}`。
- 站点 runtime 加载失败/运行时不可用时，该 Host 的请求不回落默认站点：`/api` 与 `/api/*` 返回 500 JSON `{"ok":false,"error":"站点服务不可用"}`；其他路径返回 500 纯文本 `站点服务暂不可用`。

### 4.4 共享中间件

- 安全响应头（CSP 等）、gzip、HTTP→HTTPS 重定向（`/api/healthz` 豁免、GET/HEAD 301、其他方法 308）继续应用到全部响应。
- `-base-url` 去除首尾空白与末尾 `/`；非空且不以 `http://` 或 `https://` 开头时记录 ERROR 并退出（退出码 1），不再静默失效。

## 5. 加载、热重载与站点发现

### 5.1 启动加载

- 宿主启动时扫描 `<sites-root>/*/site.json`：
  - 解析 `site.json`（`id`、`hosts`、`default`），校验站点目录存在；无效站点记录 ERROR 并跳过。
  - 对有效站点创建 runtime 并执行根目录 `index.js`（含其顶层 `require`）。
  - 加载失败（缺少 `index.js`、语法/编译错误、脚本抛错、注册校验失败、启动脚本超时）记录 ERROR；该站点仍保留 Host/default 占位并标记为不可用，请求返回 500；不影响其他站点加载。
  - 重复 Host：先加载者生效，后者记录 ERROR 并忽略其 host 映射（站点仍可被其他未冲突 Host 使用）；多个 `default=true` 只保留第一个并记录 ERROR。
- 启动加载按站点顺序完成后再开始接受 HTTP？可接受“加载期间暂不监听”或“先监听后完成加载”：宿主必须在 ListenAndServe 前完成所有站点的首次加载，确保首个请求前路由/静态目录已就绪。

### 5.2 自动热重载（JS 文件变化）

- 每个站点后台监控（每 1 秒轮询一次，内部常量可调整）该站点的 `index.js` 及其加载/尝试加载过的依赖模块文件集合，比较文件存在性、`ModTime` 与 `Size`。
- 任一被监控文件变化后，在该站点上下文重建全新 runtime 并执行新的 `index.js`（编译与顶层执行同样受 2 秒超时限制）：
  - 成功：用新 runtime 的路由表、静态挂载表、定时任务替换旧 runtime；停止旧事件循环并取消旧定时任务；新请求与后续定时任务使用新 runtime，模块/全局状态重置为初始值。
  - 失败：记录 ERROR（含站点与错误信息），**保留旧 runtime、旧路由、旧静态挂载、旧定时任务和旧内存状态**；记录本次失败指纹，避免同一文件状态每秒重复报错，直到文件再次变化后重试。
- 重载期间（新脚本构建/执行中）旧 runtime 继续服务；替换只在新脚本成功完成后发生。
- 删除/重命名模块导致依赖解析失败也按失败处理并保留旧 runtime；文件恢复或修改后再次触发重载。
- 站点 runtime 初始加载失败的站点同样被监控：文件变化后尝试重新加载，成功后恢复服务。
- `site.json` 变化不自动热重载（需要重启或未知 Host 重扫）；静态文件（`public/**`）直接按文件读取，无需重载即生效。

### 5.3 未知 Host 重扫

- 启动后仅加载启动时已存在的站点目录；未知 Host 请求触发站点目录重扫（为避免任意 Host 放大磁盘扫描，重扫频率限制为最多每 1 秒一次，并发未知 Host 共享同一次扫描结果）。
- 重扫发现的新站点目录：按启动加载规则加载其 runtime；成功或失败都记录对应 Host 映射/错误状态；无需重启即可访问成功加载的新站点。
- 重扫时移除已删除的站点目录：停止对应 runtime 与定时任务并从 Host/default 映射移除；已存在且未删除的站点保留其当前 runtime/内存状态，不因重扫被重置。
- 重扫更新默认站点（保留唯一/先到规则）；未匹配 Host 在重扫后仍无默认站点则返回 404。

## 6. 迁移与文档

### 6.1 馨抚站点迁移

- 删除 `sites/guizhouxinfu/server/contact.js`；改为：
  - `sites/guizhouxinfu/index.js`：入口脚本，加载时注册 `app.static("/", "public")` 与 `app.post("/api/contact", contact.post)`；
  - `sites/guizhouxinfu/lib/contact.js`：联系表单处理模块，由 `index.js` 通过 `require("./lib/contact")` 加载。
- 联系表单接口契约保持不变：只允许 `POST`（其他方法由宿主返回 405 `Allow: POST`）；16KB 请求体逻辑上限，校验规则、字段错误键、文案、蜜罐、成功编号 `XF-YYYYMMDD-XXXXXX`、`422`/`400`/`413` 行为、不保存任何留言/不写磁盘。保留基于 UTF-8 字节的逻辑 16KB 上限（修正旧实现按 UTF-16 code units 计数与文档不一致的问题）。
- 同步修正 `sites/guizhouxinfu/templates/contact.html` 中与不落盘矛盾的文案：
  - 删除/改写“收到后会尽快与您联系”“已记录您的问题，会尽快……”“同意使用上述信息与我联系”“收到留言后尽快联系”等表述；
  - 明确说明表单内容仅用于提交时的即时校验并生成参考编号，不会保存；成功面板说明校验通过并显示编号，同时提示内容未被保存；
  - 引导用户通过办公地址/负责人等真实渠道联系；同意项改为确认已阅读隐私说明/知悉不会保存的表述。
- 迁移后重新生成 `dist/sites/guizhouxinfu/`（新产物根目录含 `index.js`、`lib/contact.js`、`public/`，不再有 `server/`）。

### 6.2 生成器与脚本

- `sitegen.go`：要求根 `index.js`，复制根/子目录服务端 `.js` 模块，移除 `server/` 复制逻辑，输出根目录 `0755`；补充 `.html` 模板与 `/api` 页面路径校验。
- `build.ps1`：保持构建三平台并生成 `dist/sites/<id>`；生成产物布局随生成器自动变化。
- `scripts/fetch-fonts.mjs`：保持扫描 `sites/guizhouxinfu/templates`、`static/js`、`site.toml`。
- `README.md`：更新为常驻 runtime、根 `index.js`、`require`、`app` 注册 API、热重载/重扫、静态目录安全、联系表单不落盘与联系页文案；删除所有 `server/*.js`/每请求 runtime 描述；更新版本与验证记录。

## 7. 错误处理与限制汇总

| 场景 | 行为 |
| --- | --- |
| 站点缺少 `index.js` / 编译失败 / 顶层抛错 / 加载超时 | 记录 ERROR；该站点 Host 请求返回 500（`/api/*` JSON，其他路径纯文本）；其他站点不受影响；文件变化后自动重试热重载 |
| 重复路由方法+路径、重复静态前缀、非法目录、越界 `require`、注册非函数、非法 cron/every、运行时注册 | 加载阶段抛出错误 → 本次加载/重载失败（启动时站点不可用；热重载保留旧 runtime） |
| 请求体 > 64KB | 413 JSON `请求内容过大`，处理器不执行 |
| 处理器/定时任务执行 > 2 秒 | `vm.Interrupt` 中断；路由 504 JSON `接口处理超时`；定时任务记录 ERROR 后继续后续调度 |
| 处理器未捕获异常/panic/序列化失败/非法状态码 | 记录 ERROR，返回 500 JSON `接口处理失败` |
| 方法不匹配（路由路径存在但无方法/any） | 405 JSON + `Allow` 头 |
| 未知 `/api/*` | 404 JSON `接口不存在` |
| 未知非 API 路径 | 自定义 404（ `/` 静态挂载的 `404.html` ）或纯文本 404 |
| 静态路径穿越/符号链接逃逸/目录列表/保留文件 | 404，不泄露文件内容 |
| 未知 Host | 重扫站点目录（节流），仍无匹配且有默认站点则用默认站点，否则 404 |

## 8. 测试与验收

### 8.1 生成器测试

- 缺少 `index.js` 报错且输出不变；`index.js` + 根/子目录模块复制到产物根目录；`server/` 不再被特殊复制；产物根目录权限为 `0755`（Unix 可断言）。
- 现有生成输出/模板/校验测试更新为 `index.js` 布局；`/api` 页面路径与 `.html` 模板校验。

### 8.2 运行时与路由测试

- 启动时 `index.js` 只执行一次；模块/全局状态跨请求保留（例如启动时初始化计数器，连续请求递增）；`console` 日志带站点上下文且不包含请求体。
- 路由注册：各方法、`any`、精确路径、重复注册报错、非法路径/非函数报错、运行时注册报错、`/api/healthz` 保留；`HEAD` 处理与 GET 回退；405 `Allow` 正确且无空 `Allow`；响应助手/普通返回/204/自定义头覆盖/状态码 200-599 边界。
- 请求体 64KB 上限/413、超时 504、异常/panic/编译失败 500；单站点串行执行不并发访问同一 runtime。
- `require`：相对路径、自动 `.js`、目录 `index.js`、`module.exports`/`exports.foo`、模块缓存、循环引用、根目录外/绝对路径/裸模块/非 `.js` 拒绝、`fs`/`process` 不存在。

### 8.3 静态与 404 测试

- 完全由 JS 注册静态目录；未注册任何目录时静态 404；多前缀最长匹配与边界；重复前缀报错。
- clean URL、目录 index、缓存头、内容类型、方法 405、HEAD。
- 拒绝 `..`、编码穿越、反斜杠、NUL；符号链接逃逸（含链接到站点其他目录文件）被拒绝；`site.json`、`index.js`、已加载服务端模块在任何注册方式下不可访问。
- `/api/*` 不落入静态回退；自定义 404 来自 `/` 静态挂载的 `404.html`（含 HEAD 无 body），否则纯文本 404。

### 8.4 定时任务与热重载/发现测试

- `app.every`：按间隔执行、修改 runtime 状态可见、任务异常/超时记录错误且后续继续、停止/重载后不再触发。
- `app.cron`：解析器单元测试（`*`、列表、范围、步长、DOM/DOW 语义、非法表达式）；使用可控时钟验证下一次触发时间；注册校验。
- 热重载：修改 `index.js`/被 require 模块后新 runtime 生效、旧状态/路由/定时任务被替换停止；新脚本语法错误/抛错时保留旧 runtime 与旧状态并记录 ERROR；修复后再次变化恢复；删除模块触发失败与恢复。
- 未知 Host 重扫：启动后新增站点目录，未知 Host 请求触发加载并可访问；删除站点后重扫停止 runtime/移除映射；重扫节流；新站点加载失败不影响其他站点且文件修复后热重载恢复。

### 8.5 联系表单与端到端

- 用馨抚真实 `index.js` + `lib/contact.js` 测试：合法 200 编号、8 个咨询方向、手机/邮箱单独提交、蜜罐、422 字段错误、未知字段/非法 JSON/类型错误 400、超过 16KB（含多字节 UTF-8 字节边界）413、非 POST 405 `Allow: POST`、请求前后站点目录与数据目录无新增文件/无 `leads.jsonl`。
- 生成式快照/产物检查：`dist/sites/guizhouxinfu` 含 `index.js`、`lib/contact.js`、`public/**`，不含 `server/`；联系页与隐私页文案不再承诺保存或回访。
- `go test ./... -count=1`、`go vet ./...`、`go fmt ./...`、`build.ps1 -Version 1.3.0` 通过；本地端到端冒烟与生产部署验证（v1.3.0）在新实现完成后更新 README。

## 9. 非目标

- 不支持 JS 动态路由参数/通配符/正则路由、中间件链、认证框架或 Express 兼容层。
- 不支持 `require` 非 `.js` 文件、npm 包、Node 内置模块、动态 `import()` 或文件系统访问。
- 不在 JS 中暴露任意定时器/线程/网络 API；定时任务仅限 `app.every`/`app.cron`。
- 不改变 `site.toml` 页面数据模型、自动 SSL 配置/行为、Host 默认匹配与 HTTPS 重定向策略。
