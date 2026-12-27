# 常驻站点 JS 运行时 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把站点服务端 JS 改为每站点一个常驻 goja runtime：入口固定在站点根目录 `index.js`，启动时执行一次并注册路由、定时任务与静态目录；支持相对 `require`、JS 文件自动热重载和未知 Host 重扫，联系表单继续不落盘。

**Architecture:** 生成器把站点根目录 `index.js` 与服务端 JS 模块复制到产物根目录（不再有 `server/`）；宿主为每个站点维护独立事件循环与 runtime，加载阶段执行 `index.js` 并收集路由/静态挂载/定时器，请求由事件循环串行执行 JS 处理器，静态文件按 JS 注册目录安全读取；后台轮询依赖文件热重载站点 runtime。

**Tech Stack:** Go 1.24+、`github.com/dop251/goja v0.0.0-20250630131328-58d95d85e994`、`github.com/BurntSushi/toml v1.6.0`、`golang.org/x/crypto v0.48.0`、Go 1.24 `os.OpenRoot`、`html/template`（仅构建期）。

**Spec:** `docs/superpowers/specs/2026-12-27-persistent-site-js-runtime-design.md`

## Global Constraints

- 站点源 `sites/<id>/`：`site.toml`、`index.js`（必需，根目录入口）、站点根/子目录任意相对 `.js` 服务端模块、`templates/`、`static/`；产物 `<out>/<id>/{site.json,index.js,...模块,public/}`，不再有 `server/` 目录。
- 生成器要求根 `index.js` 存在；复制除 `templates/`、`static/` 外所有 `.js` 保持相对路径；输出根目录权限 `0755`；模板必须 `.html`；`[[pages]]` 不允许 `/api` 或 `/api/*` 路径；失败/替换失败保留旧输出且不留半成品。
- 每站点独立 goja runtime + 单事件循环；`index.js` 仅在加载/重载时执行一次；全局变量、模块缓存、内存状态跨请求保留；站点间隔离；启动脚本与重载脚本同样受 2 秒超时。
- 全局 `app` 注册 API 仅在加载阶段可用：`app.static(prefix, dir)`、`app.get/post/put/patch/delete/head/options/any(path, handler)`、`app.every(ms, handler)`、`app.cron("分 时 日 月 周", handler)`；加载完成后调用注册方法或 `require` 抛错。
- `require` 仅支持 `./`/`../` 相对 `.js` 模块（自动 `.js` 或目录 `index.js`），解析后必须位于站点根目录内（含符号链接真实路径）；支持 `module.exports`/`exports.foo`、每 runtime 模块缓存与循环引用；不暴露 `process`/`fs`/网络/持久化/Node 内置模块。
- 静态目录完全由 JS 注册，不再隐式挂载 `public/`；静态目录须为站点内目录且真实路径不越界；最长前缀匹配、路径边界匹配；`site.json`、根 `index.js`、`public/` 之外的所有 `.js` 服务端文件永不静态暴露；只允许 `GET`/`HEAD`（否则 405 `Allow: GET, HEAD`）；拒绝 `..`、编码穿越、反斜杠、NUL、目录列表与符号链接逃逸。
- `/api/healthz` 宿主保留（JS 注册该路径报错）；`/api`、`/api/*` 不进入静态回退；路由精确匹配、具体方法优先于 `any`、HEAD 无处理器时回退 GET（抑制 body）；405 `Allow` 列出已注册方法（有 GET 时含 HEAD）；未注册方法的已知路径返回 405 JSON。
- `ctx` 字段沿用 `method/path/host/headers/query/body/bodyText/bodyError`；`ctx.json`/`ctx.text` 默认 `Cache-Control: no-store`，headers 可覆盖；普通返回值 200 JSON，`undefined`/`null` 204；状态码仅允许 `200..599`，越界返回 500；请求体上限 64KB（413 JSON `请求内容过大`）；处理器/任务超时 2 秒（路由 504 JSON `接口处理超时`）；异常/panic/序列化失败 500 JSON `接口处理失败`；`console` 写 `slog` 不记请求体/响应体。
- 定时任务：`every` 的 ms 为有限整数且 ≥1，首次在 ms 后执行，之后间隔执行；`cron` 5 段本地时间，支持 `*`/列表/范围/步长，DOM 与 DOW 均非 `*` 时任一满足即触发；回调无参数；与请求在同一事件循环串行；异常/超时记 ERROR 后继续后续调度；重载/停止取消旧定时器。
- 热重载：每站点按 `WatchInterval`（默认 1 秒）轮询 `index.js` 与加载/尝试加载过的模块文件存在性/`ModTime`/`Size`；变化时构建全新 runtime 执行 `index.js`，成功才替换并停旧定时器；失败记录 ERROR、保留旧 runtime 与旧状态，同一文件指纹不重复报错；缺失模块出现后再次触发。
- 站点发现：启动时加载全部站点（ListenAndServe 前）；未知 Host 触发重扫（默认最多每 1 秒一次，注入 now 便于测试）；新站点加载成功/失败均加载映射；删除站点停止 runtime/定时任务并移除映射；已存在站点保留其 runtime 与内存状态；无效 `site.json` 记录 ERROR 跳过；重复 Host/多个 default 先到生效并记 ERROR；加载失败站点请求返回 500（`/api/*` JSON `站点服务不可用`，其他路径纯文本 `站点服务暂不可用`），不回落默认站点。
- 联系表单：`sites/guizhouxinfu/index.js` 通过 `require("./lib/contact")` 注册 `POST /api/contact`，`app.static("/", "public")`；校验规则/字段键/文案/蜜罐/编号格式/400/413/422 不变，16KB 为 UTF-8 字节上限，不保存留言/不写磁盘；修正 `contact.html` 与 `site.toml` 的联系页/描述中“会尽快联系/已记录/同意联系/留言回复”等与不落盘矛盾文案。
- 保持自动 SSL 配置（`[sites]`/`[acme]`/`[alb]`/`[[certificates]]`）、多证书/通配符、安全头、gzip、HTTPS 重定向、`/api/healthz`、静态缓存/内容类型策略；`-base-url` 去空白与末尾 `/`，非空非 `http(s)://` 记录 ERROR 并以退出码 1 失败。
- 新版本号 `1.3.0`；部署后更新 README 验证记录；不打印 AK/SK。

## Review Focus

- 常驻 runtime 的跨请求状态保持、站点隔离、超时中断后仍能继续服务，且重载失败保留旧 runtime 与旧状态。
- 静态注册路径安全：最长前缀/路径边界、保留文件（`site.json`/`index.js`/`public/` 外 `.js`）、符号链接与编码路径穿越、`/api/*` 不落入静态回退。
- `require` 边界：仅加载阶段、相对 `.js`、缓存/循环引用、越界与内置模块拒绝；落盘/持久化 API 不可用。
- 热重载与重扫：模块修改/缺失文件出现可恢复、旧定时器停止、站点删除停止、未知 Host 重扫保留已有 runtime 状态。
- 联系表单字节上限、所有字段错误键/文案、蜜罐、绝不落盘，以及联系页/元数据/隐私说明文案一致；生成目录权限与替换失败保护。

---

### Task 1: 生成器新布局、馨抚站点根入口与联系页文案

**Files:**
- Modify: `sitegen.go`, `sitegen_test.go`
- Create: `sites/guizhouxinfu/index.js`, `sites/guizhouxinfu/lib/contact.js`
- Delete: `sites/guizhouxinfu/server/contact.js`
- Modify: `sites/guizhouxinfu/templates/contact.html`, `sites/guizhouxinfu/site.toml`, `jsapi_test.go`
- Test: `sitegen_test.go`（及旧 `TestContactJSHandler` 路径/UTF-8 用例）

**Interfaces:**
- Consumes: 现有 `loadSiteSource(siteDir)`、`generateSite(siteDir, outDir)`。
- Produces: 新产物布局 `<out>/{site.json,index.js,...modules,public/}`；`sites/guizhouxinfu/index.js` 调用 `require("./lib/contact")`、`app.static("/", "public")`、`app.post("/api/contact", contact.post)`；`lib/contact.js` 导出 `{post(ctx)}` 并按 UTF-8 字节计算 16KB 上限。

- [ ] **Step 1: 写失败测试（`sitegen_test.go` 调整/追加）**

`validTestSiteFiles` 改为根 `index.js` + `lib/helper.js`，去掉 `server/contact.js`；`TestGenerateSiteOutputs` 断言存在 `index.js`、`lib/helper.js`，不存在 `server/contact.js`。新增/调整用例：
- `TestGenerateSiteOutputs`：`public/`、`index.js`、`lib/helper.js`、`site.json` 存在；`server/contact.js` 不存在。
- `TestGenerateXinfuSite`：断言 `index.js`、`lib/contact.js`、`public/index.html` 等存在，`server/contact.js` 不存在。
- `TestGenerateSiteInvalid` 增加：缺少根 `index.js`、`template` 非 `.html`（如 `home.txt`）、`[[pages]].path` 为 `/api` 或 `/api/foo`；生成失败后旧输出目录内容保持不变。
- `TestGenerateXinfuContactCopy`：读取生成后的 `public/contact/index.html`，断言不包含 `会尽快与您联系`、`已记录`、`同意贵司使用上述信息与我联系`、`收到留言后尽快联系`、`欢迎直接提交留言`，包含 `不会保存`；断言 `site.toml` 的 `/contact` description 不含 `尽快与您联系`。
- `TestGenerateSiteOutputMode`：`runtime.GOOS != "windows"` 时断言生成输出根目录权限 `0755`。
- 在 `jsapi_test.go` 的 `TestContactJSHandler` 将读取路径改为 `sites/guizhouxinfu/lib/contact.js`（仍复制到临时站 `server/contact.js` 供旧 runtime 测试），并追加多字节 UTF-8 超大请求用例：`strings.Repeat("字", 6000)` 组成的 JSON（>16KB 字节但 <16K JS code units）→ 413。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestGenerateSite|TestGenerateXinfuSite|TestContactJSHandler' -v`
Expected: FAIL（缺少 `index.js`/新布局断言/`lib/contact.js` 路径与字节上限失败）。

- [ ] **Step 3: 实现生成器与站点源迁移**

`sitegen.go`：
- `loadSiteSource`：`templateName` 必须以 `.html` 结尾；`validatePagePath` 拒绝 `p == "/api" || strings.HasPrefix(p, "/api/")`。
- `generateSite`：验证 `filepath.Join(absSite, "index.js")` 存在且为普通文件；渲染前 `os.MkdirTemp` 后 `os.Chmod(stage, 0o755)`；移除 `copyServerDir`；新增复制站点根/子目录 `.js`（跳过顶层 `templates/`、`static/`，保持相对路径，拒绝符号链接/非普通文件）到 `stage` 对应位置；替换输出时先将原 `absOut` 重命名为备份，再 `os.Rename(stage, absOut)`，失败恢复备份，成功后删除备份；输出根保持 `0755`。
- `sites/guizhouxinfu/index.js`：
  ```js
  var contact = require("./lib/contact");
  app.static("/", "public");
  app.post("/api/contact", contact.post);
  ```
- `sites/guizhouxinfu/lib/contact.js`：由 `server/contact.js` 迁移为普通 CommonJS 模块（去掉外层 IIFE，保留 `module.exports = { post: ... }`），将长度检查改为 `utf8Length(ctx.bodyText) > 16 * 1024`（ES5 手写 UTF-8 字节计数：<0x80→1，<0x800→2，代理对→4，其余→3，代理对跳过低位）。
- 删除 `sites/guizhouxinfu/server/contact.js`。
- `sites/guizhouxinfu/templates/contact.html` 改写所有承诺保存/回访的文案：
  - chips：`即时校验`、`不保存留言`、`到访请提前联系`；
  - 咨询方式：说明右侧表单仅做即时格式校验、不保存留言，联系请前往办公地址或联系负责人；
  - 到访提示：说明表单不保存预约信息；
  - 表单说明：填写信息仅用于即时校验并获取参考编号，不会保存；同意项改为“已阅读《隐私说明》，知悉表单内容仅用于即时校验，不会保存或用于其他用途”；表单下方说明改为“表单内容仅用于提交时的即时校验处理，不会保存或用于其他用途。”；
  - 成功面板：`VALIDATION PASSED / 校验通过`、`表单校验通过`、说明内容未保存并提示通过办公地址/负责人进一步联系、按钮改“再填写一次”；FAQ 说明/问答改为不保存、不通过填写联系方式回访，引导到办公地址/负责人。
- `sites/guizhouxinfu/site.toml` 的 `/contact` description 改为不承诺回访的表述（如“在线表单仅用于即时校验，不保存留言”）。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w sitegen.go sitegen_test.go jsapi_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add sitegen.go sitegen_test.go jsapi_test.go sites/guizhouxinfu
git commit -m "feat: migrate site generator and Xinfu source to root index.js"
```

---

### Task 2: 常驻 JS runtime 核心（require、app 注册、路由、静态目录、定时任务）

**Files:**
- Create: `jsscheduler.go`, `jsrequire.go`, `runtime.go`, `jsscheduler_test.go`, `jsrequire_test.go`, `runtime_test.go`
- Modify: 无（保留旧 `jsapi.go` 到 Task 3 删除，避免与旧测试冲突；新类型使用独立名称）

**Interfaces:**
```go
type runtimeConfig struct {
    SiteID         string
    SiteDir        string
    Logger         *slog.Logger // nil -> slog.Default()
    Timeout        time.Duration // 0 -> 2s
    MaxBody        int64         // 0 -> 64<<10
    WatchInterval  time.Duration // 0 -> 1s；Task 4 使用
}

type siteRuntime struct { /* active runtimeInstance swap、watcher 状态 */ }

func newSiteRuntime(cfg runtimeConfig) *siteRuntime
func (rt *siteRuntime) Load() error // 执行 <SiteDir>/index.js，成功才替换 active 并启动新定时器、停止旧实例
func (rt *siteRuntime) ServeHTTP(w http.ResponseWriter, r *http.Request)
func (rt *siteRuntime) Stop()

type runtimeResponse struct {
    Status      int
    Header      map[string]string
    Body        []byte
    ContentType string
}

type cronSchedule struct { /* 5 个字段匹配集合 */ }
func parseCron(expr string) (cronSchedule, error)
func (s cronSchedule) Next(after time.Time) time.Time // 严格晚于 after，分钟粒度，沿用 after.Location()
```
- `siteRuntime.Load()`：无 active 时加载失败返回 error；已有 active 时失败保留旧 active/旧状态并返回 error；成功替换 active 并停止旧 runtime 与定时器；加载/编译/顶层执行/注册校验异常均返回 error。
- `ServeHTTP`：无 active 时 `/api`/`/api/*` 返回 500 JSON `站点服务不可用`，其他返回 500 纯文本 `站点服务暂不可用`；否则按 Global Constraints 执行路由/静态/404。
- `jsscheduler.go`：实现 `parseCron`/`Next` 与事件循环定时调度（`every`/`cron` 均在站点事件循环执行，回调超时/异常记 ERROR 不停止后续）。
- `jsrequire.go`：`moduleLoader` 加载 `<SiteDir>/index.js` 与相对 `require` 模块，记录尝试/加载过的文件路径供 Task 4 watcher 使用。
- `runtime.go`：`siteRuntime` 生命周期、`runtimeInstance` 事件循环与 `ServeHTTP`、`app` 注册（仅 `loading` 阶段允许）、`ctx`/响应、静态目录安全解析（`os.OpenRoot`）、保留路径/404、console、超时中断（`vm.Interrupt` + 清理中断状态）。

- [ ] **Step 1: 写失败测试**

`jsscheduler_test.go`：
- `TestParseCronInvalid`：字段数不对、越界（`60 * * * *`、`* 24 * * *`、`* * 0 * *`、`* * * 13 *`、`* * * * 8`）、坏步长/范围均返回 error。
- `TestCronScheduleNext`：固定时间断言（使用 `time.Date(..., time.Local)` 或 UTC location）：
  - `*/15 * * * *` 从 `2026-12-27 10:07:30` → `10:15:00`；
  - `0 9 * * 1-5` 从周五 10:00 → 下周一 09:00；
  - `0 0 13 * 5` 从 `2026-01-01 00:00`（周五）→ 同时满足任一即触发（验证 `2026-01-02 00:00` 周五先到，DOM/DOW OR 语义）；
  - `0 0 * * 7` 与 `0 0 * * 0` 周日等价；`0 0 31 2 *` 无匹配返回零值/不 panic（实现选择零值或 error，测试固定为返回零值 `time.Time{}`）。

`jsrequire_test.go`（通过 `newSiteRuntime` + `Load` + `ServeHTTP` 验证）：
- `TestRequireRelativeModules`：入口 require `./lib/counter`、`./lib/counter.js` 得到同一缓存实例；`module.exports = ...` 与 `exports.foo = ...` 均生效；两模块循环 require 返回已缓存对象；确认模块顶层只执行一次（计数器跨两次请求递增且 `starts==1`）。
- `TestRequireRejectsEscapeAndBuiltins`：`require("../outside")`、`require("/abs")`、`require("fs")`、`require("process")`、`require("./nope")`、`require("./bad.txt")` 使 `Load` 返回 error；站点外文件不可读；`process`/`fs` 全局不存在（脚本引用时报错）。
- `TestRequireOnlyDuringLoad`：处理器中调用 `require("./lib/counter")` 抛错 → 路由返回 500；加载阶段可用。

`runtime_test.go`：
- `TestRuntimeStatePersistsAcrossRequests`：index 顶层 `var starts=0; starts++; var hits=0;` 路由返回 `{starts, hits}`；连续两次请求 `starts=1, hits=1/2`；站点 A/B 相同脚本状态互相隔离。
- `TestRuntimeRoutesAndMethods`：注册 get/post/put/patch/delete/head/options/any；精确路径匹配（`/api/a` 不匹配 `/api/a/b`）；具体方法优先 `any`；HEAD 优先 head/回退 get 且响应体为空；405 返回 JSON 且 `Allow` 为逗号分隔已注册方法（get+head 时包含 `GET, HEAD`）；未知 `/api/x` 返回 404 JSON `接口不存在`；已知非 API 路径方法不匹配返回 405 JSON `不支持的请求方法`；重复方法与路径、注册非函数、非法路径、注册 `/api/healthz` 使 `Load` 返回 error。
- `TestRuntimeResponseHelpersAndCtx`：`ctx.json(201,{...},{"X-Test":"1"})` 状态/Content-Type/Cache-Control no-store/自定义头；`ctx.text(202,"hi")`；普通对象 200 JSON；无返回/`null` 204；自定义头覆盖 `Cache-Control`/`Content-Type`；`ctx.status` 越界（如 99 或 600）返回 500 JSON；请求 JSON/非法 JSON（`bodyError`）/非 JSON/空体的 `body`、`bodyText`、`bodyError`；query 首值、headers 小写、host 规范化；自定义 header 大小写不敏感覆盖。
- `TestRuntimeErrorsLimitsAndTimeout`：处理器 `throw new Error("boom")` → 500 JSON `接口处理失败`；无限循环（`Timeout: 50*time.Millisecond`）→ 504 JSON `接口处理超时` 且在 1 秒内返回，随后普通请求仍成功（runtime 可继续）；请求体 >64KB → 413 JSON `请求内容过大` 且处理器未执行（计数器不变）；恰好 64KB 通过；循环对象返回值/`ctx.json` 序列化失败 → 500；语法错误/顶层抛错使 `Load` 返回 error，`ServeHTTP` 返回 500。
- `TestRuntimeRegistrationOnlyDuringLoad`：处理器里调用 `app.get`/`app.static`/`app.every` 抛错 → 500。
- `TestRuntimeConsoleLogging`：用 `slog.New(slog.NewTextHandler(&buf,...))`，脚本 `console.log("hello", 1)`，断言日志包含站点 id/消息/route 或 phase，且不自动包含请求 body。
- `TestRuntimeTimersEvery`：`app.every(20, handler)` 递增内存计数；路由读取计数，轮询到 ≥2；任务抛错后继续递增（用计数/console 日志断言）；`app.every(0,...)`、负数、NaN、非函数使 `Load` 报错；`app.cron("bad",...)` 报错，合法 cron 注册成功。
- `TestRuntimeStaticMounts`：index 注册 `app.static("/", "public")` 与 `app.static("/assets", "extra")`：
  - `/`、`/services`、`/services/` → `index.html`；`/assets/a.css` 来自 extra（最长前缀），`/assets2/x` 不匹配 `/assets` 而走 `/`；`app.static` 未注册时 `/` 404；
  - 缓存头/Content-Type 与现有策略一致；HEAD 无 body；POST 静态路径 405 `Allow: GET, HEAD`；
  - 穿越：`/../site.json`、`/%2e%2e/site.json`、`/..%5Csite.json`、反斜杠、NUL 返回 404 且不泄露；符号链接（非 Windows 测试创建链接到站点其他目录/外部）逃逸返回 404；
  - 永不暴露：`/site.json`、`/index.js`、`/lib/contact.js`（或临时模块）即便注册 `app.static("/", ".")` 也必须 404；`/api` 下静态文件不服务，未知 `/api/x` 返回 JSON 404；
  - 404：根挂载存在 `404.html` 时返回其内容/404/no-cache（HEAD 无 body）；无 404.html 时纯文本 404；
  - 目录越界/绝对路径/不存在/非目录/重复前缀使 `Load` 报错。
- `TestRuntimeLoadFailureKeepsOld`：先加载脚本 A（计数 1）；再 `Load()` 一个语法错误脚本（修改 index.js）返回 error，旧 handler/旧计数仍可用；改回有效脚本后 `Load()` 成功且状态重置（新脚本 starts=1）；`Stop()` 可重复调用不 panic。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestParseCron|TestCronScheduleNext|TestRequire|TestRuntime' -v`
Expected: FAIL（新类型/函数未定义）。

- [ ] **Step 3: 实现 `jsscheduler.go`、`jsrequire.go`、`runtime.go`**

实现要点：
- `runtimeInstance`：一个 goroutine 事件循环 + job 通道；所有 goja 调用（load、handler、timer callback）在该循环执行；`Load` 在新 instance 执行 `index.js` 成功后才替换 `siteRuntime.active`；旧 instance `Stop` 取消全部定时器、关闭循环并等待退出；失败的新 instance 也停止清理。
- 超时：每次 JS 调用启动 `time.AfterFunc(timeout, func(){ interrupted.Store(true); vm.Interrupt("timeout") })`，结束后停止计时器并 `vm.ClearInterrupt()`；`errors.As(*goja.InterruptedError)` 或 interrupted 标记归类为 `errRuntimeTimeout`；加载超时同样使 `Load` 失败。
- JS native 函数参数校验失败/`require` 错误通过抛 JS Error（如 `panic(vm.NewGoError(err))` 或 goja 等价机制）传播，由 Load 捕获返回 error；处理器异常返回 500。
- 静态挂载在注册时 `os.OpenRoot(dir)` 并保存 `*os.Root`、规范化前缀、绝对目录；`instance.Stop` 关闭所有 root；解析使用 `root.Open/Stat`，最长前缀、边界匹配、禁止 `..`/反斜杠/NUL；保留路径判断 `site.json`、根 `index.js`、以及不在 `public/` 内的 `.js`。
- 响应发送：状态码限制 `200..599`（越界生成 500 JSON）；默认 `Cache-Control: no-store`；HEAD 不写 body；gzip/安全头由外层 `SiteServer` 包裹（runtime 直接测试不包含）。
- 调度器：每个 timer spec 单独 `time.AfterFunc`；回调投递到事件循环，完成后才计算/安排下一次；`Stop` 取消所有 timer 且已排队回调不再执行 JS；cron 使用 `Next(time.Now())`（依赖 `after.Location()`）。
- `console` 日志含 `site`、`phase`（load/request/timer）、`route`/`task` 与消息；不记录请求/响应 body。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w jsscheduler.go jsrequire.go runtime.go jsscheduler_test.go jsrequire_test.go runtime_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS（旧 `jsapi_test` 与 `server_test` 仍通过）。

- [ ] **Step 5: 提交**

```bash
git add jsscheduler.go jsrequire.go runtime.go jsscheduler_test.go jsrequire_test.go runtime_test.go
git commit -m "feat: add persistent per-site goja runtime"
```

---

### Task 3: 多站点服务器切换到常驻 runtime

**Files:**
- Modify: `server.go`, `server_test.go`
- Delete: `jsapi.go`, `jsapi_test.go`

**Interfaces:**
- Consumes: Task 2 `siteRuntime`/`newSiteRuntime`/`Load`/`ServeHTTP`/`Stop`、`runtimeConfig`。
- Produces:
```go
type staticSite struct {
    meta SiteRuntimeMeta
    dir  string
    rt   *siteRuntime
}
type ServerConfig struct {
    BaseURL    string
    TrustProxy bool
    Version    string
    SitesRoot  string
    Logger     *slog.Logger
    watchInterval time.Duration // 未导出测试钩子；0 -> 默认 1s
    scanInterval  time.Duration // 未导出测试钩子；0 -> 默认 1s
}
func normalizeRequestHost(hostport string) string // 保留
func isWithinDir(dir, file string) bool           // 保留
```
- `siteRegistry.reload()` 保留已有站点（按 id + 目录）：已存在且目录未变时复用原 `*staticSite`/`*siteRuntime`（保留内存状态），新站点创建 runtime 并 `Load()`（错误记录 ERROR，但保留 Host 映射，请求由 runtime 返回 500），缺失站点移除并 `Stop()`；重复 Host/多 default 规则保持。
- `SiteServer.route`：`/api/healthz` 宿主优先；匹配 Host；`site == nil` 时 `/api` 路径 404 JSON、其他纯文本 404；有站点则 `site.rt.ServeHTTP(w,r)`。

- [ ] **Step 1: 写失败测试（重写 `server_test.go`）**

辅助 `writeSite` 若 `files` 未提供 `index.js` 则自动写入 `app.static("/", "public");`；测试统一使用新站点布局。保留/改写：
- `TestNormalizeRequestHost` 保留表驱动用例。
- `TestSiteServerHostRouting`：a/b 站点 `public/index.html`，Host a/`WWW.A.COM:8080`/b/unknown default；无 default 时 unknown 404；新增 c 站点目录后未知 Host 触发重扫返回 C-home。
- `TestSiteServerStaticCleanURLsAnd404`：`/`、`/services`、`/services/`、css 缓存/类型、sitemap 缓存、自定义 404（含 HEAD 无 body）；无 `404.html` 站点纯文本 404；HTML no-cache；POST `/` 405 `Allow: GET, HEAD`。
- `TestSiteServerBlocksServerAndTraversal`：`/site.json`、`/index.js`、`site` 中 `lib/contact.js`、`/server/contact.js`、`/../site.json`、`/%2e%2e/site.json`、`/..%5Csite.json`、`/static/` 全部 404，body 不包含 `module.exports`/`"hosts"`/`<svg/>`。
- `TestSiteServerSecurityGzipRedirectHealthz`：gzip、安全头、GET→301、POST→308、healthz 豁免/版本/405、`SiteServer` 的 healthz 优先。
- `TestSiteServerAPIRouting`：站点 `index.js` 注册 `/api/hello` get/post/any；`GET/POST` 正常工作、`PUT` 405 `Allow: GET, POST`、未知 `/api/x` 与 `/api` 404 JSON、`/api/healthz` 仍宿主。
- `TestSiteServerPreservesRuntimeStateOnRescan`：a 站点路由计数递增到 2；新增 c 目录并用未知 Host 触发重扫；再请求 a 计数变为 3（未被重载重置）。
- `TestSiteServerMissingIndexReturns500`：站点目录有 `site.json`/`public` 但无 `index.js`：启动不崩溃；`GET /` 500 纯文本，`GET /api/x` 500 JSON `站点服务不可用`。
- 删除旧 `TestResolveStaticFile`（静态解析已移到 runtime 测试）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestSiteServer|TestNormalizeRequestHost' -v`
Expected: FAIL（旧 server 仍按 per-request/server 目录或缺少新行为）。

- [ ] **Step 3: 实现 server.go 切换并删除旧运行时**

- 重写 `server.go`：`staticSite` 只保留 `meta,dir,rt`；`reload` 构造/复用 runtime（`runtimeConfig{SiteID, SiteDir, Logger, WatchInterval: cfg.watchInterval}`），加载失败记录 ERROR 但保留站点映射；移除旧 static 文件解析/服务函数与 `js` 字段；保留 `staticCacheControl`、`staticContentTypes`（`staticContentTypes` 在 `middleware.go`）、`normalizeRequestHost`、`isWithinDir`、`writeAPIError`、`/api/healthz` handler。
- 删除 `jsapi.go`、`jsapi_test.go`；检查无残留 `jsServer`/`jsHTTPResponse`/`server` 目录引用。
- `ServerConfig` 增加未导出测试钩子 `watchInterval`/`scanInterval`；`NewSiteServer` 传给 registry/runtime（`scanInterval` Task 4 使用，先保存）。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w server.go server_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add server.go server_test.go jsapi.go jsapi_test.go
git commit -m "feat: serve sites through persistent JS runtimes"
```

---

### Task 4: JS 自动热重载、失败保留与未知 Host 重扫节流

**Files:**
- Modify: `runtime.go`, `server.go`, `runtime_test.go`, `server_test.go`
- Test: 新增 watcher/hot reload/rescan 用例（可放 `runtime_test.go`、`server_test.go`）

**Interfaces:**
- `siteRuntime` 新增：
```go
func (rt *siteRuntime) StartWatcher() // 启动后台轮询 goroutine；interval 来自 runtimeConfig.WatchInterval（默认 1s）
```
- `siteRuntime` 记录当前 active 与最近一次加载/失败加载尝试涉及的文件路径（`index.js` + 每个解析到/尝试解析的模块候选路径）；轮询比较存在性、`ModTime`、`Size`；变化时调用 `Load()`；成功后继续监控新依赖集合，失败后合并保留新尝试路径并记录指纹避免重复报错。
- `siteRegistry` 字段 `scanInterval time.Duration`（默认 1s）与 `now func() time.Time`（默认 `time.Now`）；未知 Host 匹配失败时仅当 `now().Sub(lastScan) >= scanInterval` 才 `reload()`；NewSiteServer 对每个站点（含首次加载失败）调用 `StartWatcher()`；删除站点时 `Stop()` runtime。

- [ ] **Step 1: 写失败测试**

`runtime_test.go` 追加：
- `TestRuntimeWatcherHotReload`：`WatchInterval: 20*time.Millisecond`、`StartWatcher()`、初始 index 返回 `{version:"v1", starts:1,...}` 并注册 `app.every(10, ...)` 记录 `console.log("old-tick")`；断言请求返回 v1；改写 index.js（不同内容和 mtime）为返回 v2 且不再注册定时任务；`waitFor`（2s 超时）请求返回 v2 且 `starts==1`；等待一个间隔后断言日志中 `old-tick` 数量不再增加（旧定时器停止）。
- `TestRuntimeWatcherModuleChangeAndFailureRetainsOld`：index require `./lib/msg` 返回 `msg`，初始 "one"；修改 `lib/msg.js` 为 "two" 等重载后返回 "two"；将 `index.js` 改为语法错误或抛错，等日志出现 ERROR 后请求仍返回旧 handler/旧状态；修正后再改 mtime，重载成功；验证删除被 require 模块后加载失败保留旧 runtime，恢复后成功。
- `TestRuntimeWatcherMissingModuleAppears`：index 改为 `require("./lib/newmod")` 时 `Load` 失败保留旧 runtime；创建 `lib/newmod.js`（此前只存在于失败尝试的 watched 集合）后 watcher 触发重载成功，新 handler 返回新内容。
- `TestRuntimeStopStopsWatcherAndTimers`：启动 watcher 与 `app.every` console 日志；`Stop()` 后修改 index.js 并等待，日志无新增 tick/重载错误，不 panic。

`server_test.go` 追加/调整：
- `TestSiteServerHotReloadThroughServer`：通过 `newTestServer` 启动站点（`ServerConfig.watchInterval=20ms`），修改 `index.js` 后轮询 HTTP 请求看到新响应；启动时 `index.js` 语法错误的站点请求 500，修复文件后自动恢复 200。
- `TestSiteRegistryRescanThrottleAndRemoval`：`ServerConfig.scanInterval = time.Hour` / 可控 `now` 字段：启动后新增站点 c 目录，未知 Host 立即请求不会发现（命中默认站或 404）；推进 `now` 超过阈值后再次请求触发重扫发现 c；创建带 `app.every` 日志的站点 d，发现后删除 d 目录并触发重扫，断言 d Host 不再匹配且等待后 d 的定时日志不再增长（runtime 已停止）；已有站点 a 内存计数在重扫后保持不变。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestRuntimeWatcher|TestRuntimeStopStopsWatcher|TestSiteServerHotReload|TestSiteRegistryRescan' -v`
Expected: FAIL（`StartWatcher`/`scanInterval`/重扫行为未实现）。

- [ ] **Step 3: 实现 watcher 与重扫节流**

- `runtime.go`：`siteRuntime` 保存 watcher cancel/stop 与 watched/指纹状态（互斥保护）；`Load()` 每次尝试后更新 watched 路径集合（成功替换为 active 文件集；失败合并失败尝试路径与旧 active 文件集）；`StartWatcher()` 幂等启动 goroutine，按 `WatchInterval` ticker 轮询，发现指纹变化调用 `Load()`；失败时记录 ERROR（含站点 id/错误）并在成功/失败后更新已记录指纹，避免同一文件状态重复报错；`Stop()` 停止 watcher、等待 goroutine 退出并停止 active。
- `jsrequire.go`：确保每次 `Load` 尝试记录所有解析候选/缺失文件路径，供 watcher 使用。
- `server.go`：registry 记录 `scanInterval`/`now`/`lastScan`，`match` 在未命中时遵守间隔，扫描时保留已有站点 runtime，停止并移除被删除站点，给新站点启动 watcher；`NewSiteServer` 初始化 `now=time.Now` 并在 reload 后对每个站点调用 `StartWatcher()`（含 Load 失败的站点）。
- 轮询测试使用 `waitFor(t, timeout, cond)` 辅助，避免固定 sleep 造成不稳定。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w runtime.go jsrequire.go server.go runtime_test.go server_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add runtime.go jsrequire.go server.go runtime_test.go server_test.go
git commit -m "feat: hot reload site JS runtimes and rescan sites"
```

---

### Task 5: 配置/主程序收尾、构建、README 与本地端到端

**Files:**
- Modify: `main.go`, `middleware.go`（或 `server.go`）, `app_test.go`/`config_test.go`, `build.ps1`, `README.md`
- Regenerate: `dist/sites/guizhouxinfu/**`

**Interfaces:**
- 新增 `func normalizeBaseURL(raw string) (string, error)`（放在 `middleware.go`）：`TrimSpace` + 去末尾 `/`；空串返回 `""`；非空且不是 `http://`/`https://` 开头返回 error。`main` 校验失败记录 ERROR 并 `os.Exit(1)`；`NewSiteServer` 使用规范化后的 `*baseURL`（或内部规范化并把 `ServerConfig.BaseURL` 文档化）。
- `build.ps1` 默认 `Version = "1.3.0"`；构建三平台并生成所有 `sites/*` 到 `dist/sites/<id>`（沿用现有遍历逻辑，产物会自动变为新布局）。

- [ ] **Step 1: 写失败测试**

- `TestNormalizeBaseURL`：`" https://guizhouxinfu.com/ "` → `"https://guizhouxinfu.com"`；`"http://a.com//"` → `"http://a.com"`；`""` → `""`；`"ftp://a.com"`/`"guizhouxinfu.com"` → error。
- `sitegen_test.go` 若尚未覆盖：`TestGenerateSiteOutputMode` 已在 Task 1；确保 `TestGenerateXinfuContactCopy` 检查生成的联系页与 site.toml 元数据。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestNormalizeBaseURL|TestGenerateXinfuContactCopy' -v`
Expected: FAIL（`normalizeBaseURL` 未定义）。

- [ ] **Step 3: 实现并重写 README / 重新生成产物**

- `middleware.go` 添加 `normalizeBaseURL`；`main.go` 在启动前规范化/校验 `-base-url`，非法时 `logger.Error(...)` 后 `os.Exit(1)`；`build.ps1` 默认版本改 `1.3.0`。
- README 全面改为新架构：
  - 根目录 `index.js` 入口、`require` 相对模块、移除 `server/` 目录布局与产物目录结构；
  - `app` API（`static`/各 HTTP 方法/`every`/`cron`、注册仅加载阶段、`ctx`/响应/状态码/`require` 限制）；
  - 每站点常驻 runtime 与单事件循环、状态保留/隔离、2 秒超时/64KB/错误语义；
  - 静态目录注册、最长前缀、安全保留文件、`/api` 保留、404；
  - 热重载/失败保留/未知 Host 重扫节流/站点删除；生成器规则（根 `index.js`、模块复制、`0755`、`/api` 路径限制、原子替换）；
  - 联系表单不落盘、UTF-8 字节 16KB 上限、联系页/隐私说明文案；自动 SSL 配置与部署流程保持不变；版本 `1.3.0`；删除旧 `server/*.js`/每请求 runtime/旧 `leads.jsonl` 指引。
  - 验证记录先写本地 v1.3.0 结果，标注线上待 v1.3.0 部署验证（Task 6 更新）。
- 重新生成并构建：
  ```powershell
  .\build.ps1 -Version 1.3.0
  ```
  确认 `dist/sites/guizhouxinfu/` 含 `index.js`、`lib/contact.js`、`public/**`、`site.json`，不含 `server/`。

- [ ] **Step 4: 全量测试、构建与本地端到端冒烟**

Run: `go fmt ./... && go vet ./... && go test ./... -count=1 && .\build.ps1 -Version 1.3.0`
Expected: 全部 PASS，产物为新布局。

启动本地服务并验证（验证后停止进程）：
```powershell
.\dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir .\dist\sites -base-url https://guizhouxinfu.com
```
使用 curl/脚本检查：`/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200；`/` 含 ICP；`/privacy` 含不保存表述；`/contact` 不含“会尽快与您联系/已记录”；`/nope` 404 与 `public/404.html` 一致；`/static/css/site.css` 200 immutable；`/api/healthz` version `1.3.0`；`POST /api/contact` 合法 200 `XF-...`、非法 422 `fields`、GET 405 `Allow: POST`；`/api/unknown` 404 JSON；`/server/contact.js`、`/index.js`、`/lib/contact.js`、`/site.json`、`/static/` 均 404。

- [ ] **Step 5: 提交**

```bash
git add main.go middleware.go app_test.go config_test.go build.ps1 README.md dist/sites dist/xinfu-site-*
git commit -m "feat: finish persistent JS runtime, docs and v1.3.0 build"
```

---

### Task 6: 部署 v1.3.0 到馨抚 ECS 并验证

**Files:**
- 远端：`/mnt/app/website/xinfu-site`、`/mnt/app/website/sites/guizhouxinfu/**`、`/mnt/app/website/config.toml`（应已含 `[sites]`）、`/mnt/app/website/data/**`
- 本地：`README.md` 验证记录

**Interfaces:**
- 使用 remote-ops 已保存 SSH 连接（先 `remote_list_connections` 匹配“贵州馨抚”）；不打印 AK/SK。写命令可能触发人工确认，按结果继续。

- [ ] **Step 1: 打包并上传**

- 确认 `dist/sites/guizhouxinfu` 含 `site.json`、`index.js`、`lib/contact.js`、`public/**`，无 `server/`；打包 `tar -czf dist/sites/guizhouxinfu.tar.gz -C dist/sites guizhouxinfu`（顶层 `guizhouxinfu/` 目录）。
- `ssh_upload` 上传 `dist/xinfu-site-linux-amd64` → `/mnt/app/website/xinfu-site.new`；上传 `dist/sites/guizhouxinfu.tar.gz` → `/tmp/guizhouxinfu.tar.gz`。
- 记录本地二进制 SHA256 并与远端 `xinfu-site.new` 校验一致。

- [ ] **Step 2: 切换站点与二进制**

- ECS：确认 `/mnt/app/website/config.toml` 含 `[sites] root = "sites"` 且保留 `[acme]`/`[alb]`/`[[certificates]]`；删除旧 `/mnt/app/website/sites/guizhouxinfu`，解压到 `/mnt/app/website/sites/`；校验 `index.js`/`lib/contact.js`/`public/index.html`/`site.json`，删除临时 tar，权限目录 755/文件 644。
- `chmod 755 /mnt/app/website/xinfu-site.new && mv ... && systemctl restart xinfu-site`；等待 3 秒确认 active，日志无配置/站点/SSL/JS 错误（启动日志含 `version=1.3.0`、`sites_root=/mnt/app/website/sites`），`/mnt/app/website/xinfu-site -version` 为 1.3.0，`data/` 仅 `ssl-state.json`/`acme-account.key` 无 `leads.jsonl`。

- [ ] **Step 3: 端到端验证**

- 页面：`https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200；`/` 含 ICP；`/contact` 不含“会尽快与您联系/已记录”；`/privacy` 含不保存表述；`/nope` 404 且与 `public/404.html` 一致；`http://guizhouxinfu.com/` 301 到 HTTPS；`www` 200。
- 静态安全：`/server/contact.js`、`/index.js`、`/lib/contact.js`、`/site.json`、`/static/` 均 404；`/static/css/site.css` 200 且 immutable；HTML no-cache。
- 接口：`POST https://guizhouxinfu.com/api/contact` 合法 JSON → 200 编号匹配 `^XF-\d{8}-[0-9A-F]{6}$`；非法字段 → 422 含 `fields`；`GET /api/contact` → 405 `Allow: POST`；`GET /api/unknown` → 404 JSON；请求后 `data/` 无新增/`leads.jsonl`。
- 自动 SSL：ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 默认证书仍为 `29367949-cn-hangzhou`（`Status: Associated`/`IsDefault: true`）；本地 `openssl s_client` 验证 `guizhouxinfu.com` 与 `www.guizhouxinfu.com` 返回 SAN 含 `*.guizhouxinfu.com, guizhouxinfu.com` 的证书；`journalctl -u xinfu-site -p warning` 无新告警。
- 多站点/新布局本机回环：临时创建 `/mnt/app/website/sites/tmp-test/{site.json,index.js,public/index.html}`（`index.js` 调 `app.static("/", "public")`，host `tmp-test.local`、`default=false`），`curl -H 'Host: tmp-test.local' http://127.0.0.1:8080/` 返回测试内容；删除临时目录并触发重扫，确认 `sites/` 仅 `guizhouxinfu`。

- [ ] **Step 4: 更新 README 验证记录并提交**

- README 验证章节更新为 v1.3.0 实际结果（页面/静态安全/接口/不落盘/自动 SSL/多站点临时测试/热重载或重扫记录）；移除“v1.3.0 线上待验证”占位。
- `git add README.md && git commit -m "docs: record persistent JS runtime v1.3.0 deployment verification"`；之后按仓库收尾流程完成最终审查、合并 `main` 并推送。 

---

## Self-Review 记录

- **Spec coverage:** 生成布局/权限/文案（Task 1）、常驻 runtime/require/API/路由/静态/定时器（Task 2）、多站点服务器接入（Task 3）、热重载与重扫（Task 4）、配置/构建/README/本地端到端（Task 5）、生产部署验证（Task 6）。规格第 1–8 节均有对应任务与测试；非目标未混入。
- **Step scan:** 每个步骤均可直接执行并带可验证断言；接口与关键行为值写死在任务中，不包含无关的“处理边界情况”占位。
- **Type consistency:** `runtimeConfig`/`siteRuntime`/`Load`/`ServeHTTP`/`Stop`/`StartWatcher`、`parseCron`/`Next`、`staticSite`/`ServerConfig`/`siteRegistry` 在 Task 2–4 之间名称与签名一致。
- **Review Focus:** 5 条风险分别由 Task 2/3/4 的跨请求状态与隔离/超时、静态安全、require 边界、热重载/重扫、联系表单/文案与权限测试覆盖。
- **Proportion:** 计划聚焦接口、断言与关键常量，未粘贴完整实现体。
