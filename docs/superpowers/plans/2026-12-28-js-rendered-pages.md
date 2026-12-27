# 页面由站点 JS 渲染 Implementation Plan（v1.4.0）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 移除 Go 构建期页面模板渲染与 `[[pages]]`，所有页面由站点根目录 `index.js` 注册路由并在请求时通过 Go 提供的模板引擎方法渲染；同时修复 v1.3.0 独立审查的 Important 与相关 Minor 项，完成后部署 v1.4.0。

**Architecture:** 生成器只复制/准备 `index.js`、JS 模块、`templates/**`、`public/static/**` 与可选 `public/**`，生成携带 `base_url`/`asset_version`/`data` 的 `site.json`；站点常驻 runtime 加载时解析模板，JS 通过 `ctx.render(templateName, data[, status])` 渲染 HTML，通过 `app.data` 读站点数据、`app.notFound(handler)` 渲染自定义 404；模板文件进入热重载监视。

**Tech Stack:** Go 1.24+、`github.com/dop251/goja v0.0.0-20250630131328-58d95d85e994`、Go `html/template`（运行时）、`os.OpenRoot`、`github.com/BurntSushi/toml v1.6.0`、`golang.org/x/crypto v0.48.0`。

**Spec:** `docs/superpowers/specs/2026-12-28-js-rendered-pages-design.md`（并沿用 `2026-12-27-persistent-site-js-runtime-design.md` 未被取代的约束）

## Global Constraints

- 生成器：`site.toml` 只允许 `[site]` 与顶层数据，出现 `[[pages]]`/`pages` 报错；源 `templates/**`（仅普通 `.html`）→ 产物 `templates/**`；`static/**` → `public/static/**`；可选 `public/**` → `public/**`（冲突报错）；JS 模块为除 `templates/static/public` 外的 `.js`；不再输出页面 HTML/`sitemap.xml`/`robots.txt`；`site.json` 含 `id/hosts/default/base_url/asset_version/data`；`asset_version` 为 `public/**` 内容哈希前 10 hex；输出根 `0755`，失败保留旧输出/无半成品。
- 运行时模板：`templates/**/*.html` 用 `html/template` 加载（模板名基本名），目录可不存在；解析失败使加载失败（热重载保留旧 runtime）；模板文件变更/新增/删除触发站点热重载。
- 全局 `app` 增加 `app.data`（`site.json.data` 的 JS 副本，JS 改动不回写 Go 模板数据）、`app.baseURL`、`app.assetVersion`。
- `ctx.render(templateName, data[, status])`：模板名为 `.html` 基本文件名（禁 `/`、`\`、NUL、`..`）；`data` 可选对象（undefined/null 为空，非对象 500）；`status` 默认 200，仅允许 200–599；合并顺序 `site.json.data` → 自动变量（`BaseURL`、`AssetVersion`、`Year`、`Path=ctx.path`、`Canonical=BaseURL+Path`、`OGImage=BaseURL+"/static/img/og-cover.png"`）→ 传入 `data`；`JSONLD` 字符串或对象/数组转 `template.JS`，其余 HTML 自动转义；成功响应 `text/html; charset=utf-8` + `Cache-Control: no-cache`；模板不存在/渲染错误记录 ERROR（站点/路由/模板）并返回 500 JSON `接口处理失败`。
- `app.notFound(handler)`：仅加载阶段注册唯一函数；非 `/api` GET/HEAD 在路由与静态目录均未命中时调用（同 ctx/响应/超时/错误语义）；未注册回退根静态 `404.html`/纯文本 404；`/api/*` 未命中固定 JSON 404；非 GET/HEAD 未命中保持 405 `Allow: GET, HEAD`；已知路径方法不匹配仍 405 `Allow`。
- 纯静态站点仍需根 `index.js`，只调用 `app.static`；Xinfu 站点 `index.js` 注册 `/static` 静态目录、6 个页面 GET 路由（`ctx.render`）、`/sitemap.xml`、`/robots.txt`、`POST /api/contact`、`app.notFound`；`sitemap` 含 `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy`，不含 `/404`/`/api`，Content-Type `application/xml; charset=utf-8`；`robots.txt` 含 `Disallow: /api/` 与 `Sitemap: <base>/sitemap.xml`；404 渲染 `404.html` 状态 404。
- 隐私说明页/元数据：不再引导通过 `/contact` 表单提交隐私/未成年人请求或承诺经表单处理，改为办公地址/负责人；README 同步；联系页/隐私说明与表单不落盘一致。
- v1.3.0 审查 Important 修复：
  - `responseFromValue`/`Export()` 在 `runJS` 保护内，getter/Proxy 抛错 → 500 JSON + 路由 ERROR 日志，不得返回 204；
  - `runJS` 超时回调与完成互斥握手：完成后 deadline 不再调用 `vm.Interrupt`，再 `ClearInterrupt`，避免污染下一请求/任务；
  - `siteRegistry` 不持写锁扫描/加载/停止，仅切换映射时短暂持锁；未知 Host 重扫不阻塞已知 Host；
  - 严格校验 `site.json`：`id` 匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`、`hosts` 非空且合法且无通配符；重复 id 记 ERROR 跳过后续目录，不创建/保留泄漏 runtime；未保留 runtime 全部 Stop；`SiteServer.Stop` 停止全部 watcher/runtime；
  - 隐私说明文案与测试。
- Minor：cron `*` 开头字段（含 `*/n`）设 `star`（Vixie DOM/DOW 语义）；`Load` 先停旧 runtime/定时器再启动新定时器；`StartWatcher` 使用加载成功时的文件指纹，重载后基于加载快照比较，`Stop` 取消的 `Load` 不记失败日志；runtime in-flight 请求引用计数，停止时等待在途请求结束后关闭 `os.Root`；`os.ReadDir` 失败也更新 `lastScan`；`runtimeJob` 携带 done/ran，停止取消排队任务立即返回失败不等待 `timeout+1s`。
- 保留 `/api/healthz`、ctx/响应助手/64KB/413/2s/504/500、require 规则、热重载/重扫、静态安全、`app.every`/`app.cron`、自动 SSL、`-base-url` 校验、`[sites] root`；新版本 `1.4.0`；不打印 AK/SK。

## Review Focus

- 生成器新布局与纯静态/纯动态/混合站点：templates/static/public/JS 模块复制、`site.json` 数据与 asset_version、`[[pages]]` 拒绝、输出冲突/符号链接/失败保护。
- 运行时模板渲染：合并顺序/自动变量/JSONLD/状态码/模板名与数据校验/错误 500/日志，模板热重载成功替换与失败保留旧。
- `app.notFound` 与 404：触发条件、HEAD、`/api` 不触发、非 GET 405、未注册回退、热重载替换。
- v1.3.0 审查回归：getter/Proxy 500、超时握手、并发重扫不阻塞、重复 id/非法 metadata 无泄漏、隐私文案、cron `*/n`、旧 timer 停止、in-flight 静态、扫描失败节流、停止取消任务。
- Xinfu 真实站点端到端：6 页面动态渲染、404 模板、sitemap/robots、静态目录、联系表单不落盘、文案一致，生成产物与 dist/sites 一致。

---

### Task 1: Runtime 模板引擎、app.data/notFound 与运行时审查修复

**Files:**
- Create: `templates.go`, `templates_test.go`
- Modify: `runtime.go`, `jsrequire.go`, `jsscheduler.go`, `runtime_test.go`, `jsscheduler_test.go`
- Test: 运行时/模板/任务测试

**Interfaces:**
```go
type runtimeConfig struct {
    SiteID        string
    SiteDir       string
    Logger        *slog.Logger
    Timeout       time.Duration
    MaxBody       int64
    WatchInterval time.Duration
    BaseURL       string
    AssetVersion  string
    SiteData      map[string]any
}

func listTemplateFiles(siteDir string) []string // 返回 templates/**/*.html 绝对路径（含缺失也不 panic；目录不存在返回空）
func loadSiteTemplates(siteDir string) (*template.Template, []string, error) // 无模板目录/文件返回 (nil, files, nil)
func renderSiteTemplate(tpl *template.Template, name string, data map[string]any) ([]byte, error)

type runtimeJob struct { fn func(); done chan struct{}; ran atomic.Bool } // runtimeInstance.jobs chan *runtimeJob
```
- `siteRuntime` 增加字段保存加载成功时的 watcher 指纹；`Load()` 将模板文件路径并入 watched 集合（失败也合并），成功替换 active 后**先 old.stop() 再 inst.startTimers()**，并记录加载快照指纹。
- `siteRuntime.ServeHTTP` 增加 in-flight 引用计数（获取 active 时在同把读锁内 acquire；`runtimeInstance.stop` 先通过事件循环/停止信号结束执行，再等待 refs 归零后关闭 roots；`acquire` 在关闭后返回 false → 500）。
- `runtimeInstance` 增 `tpl *template.Template`、`baseURL`、`assetVersion`、`siteData`、`notFound goja.Callable`；`installRuntimeApp` 设置 `app.data`（Go 数据 JSON 深拷贝转 JS）、`app.baseURL`、`app.assetVersion`、`app.notFound(handler)`；`buildContext` 设置 `ctx.render`。
- `executeHandler` 的 `responseFromValue` 转换移入 `runJS` 闭包；`runJS` 使用互斥+finished 标记的 deadline 握手（互斥锁内设置 interrupted 并调用 `vm.Interrupt`，完成后同锁标记 finished/Stop，再 `ClearInterrupt`）。
- `call` 使用 `runtimeJob`，run 在停止分支关闭未执行 job 的 done 而不执行 fn，`call` 依据 ran 返回成功/失败；`watchLoop` 在 `rt.stopped` 时不记录热重载失败日志。
- `parseCronField`：字段以 `*` 开头时将 `star` 置 true（含 `*/n`）。

- [ ] **Step 1: 写失败测试**

`templates_test.go`（可经 `newSiteRuntime`/`ServeHTTP` 验证，或直接测 `renderSiteTemplate`）：
- `TestRenderTemplateMergeAndAutoVars`：站点 templates/home.html 使用 `{{.Company.Name}}|{{.Title}}|{{.BaseURL}}|{{.AssetVersion}}|{{.Year}}|{{.Path}}|{{.Canonical}}|{{.OGImage}}|{{.Desc}}|{{if .JSONLD}}{{.JSONLD}}{{end}}`；runtimeConfig `BaseURL:"https://example.com"`, `AssetVersion:"abc1234567"`, `SiteData: map[string]any{"Company": map[string]any{"Name":"测试公司"}}`；index.js `app.get("/", function(ctx){ return ctx.render("home.html", { Title:"首页", Desc:"<desc>", JSONLD:{"@type":"Organization","name":"X"} }); })`（同时验证 `app.data.Company.Name` 页面数据来自主体）；断言 HTML 含站点数据、自动变量（Canonical `https://example.com/`、OGImage `https://example.com/static/img/og-cover.png`、Path `/`、当前年份）、Desc 被转义（`&lt;desc&gt;`）、JSONLD 原样含 `"@type":"Organization"` 未被 HTML 转义、状态 200、Content-Type html、Cache-Control no-cache；再注册 `/override` 传入 `{Title:"覆盖", Canonical:""}` 断言传入 data 覆盖站点/自动变量；`/api/data` 返回 `{name: app.data.Company.Name, base: app.baseURL, asset: app.assetVersion}` 验证 app.data/baseURL/assetVersion。
- `TestRenderTemplateErrorsAndValidation`：模板不存在、模板名含 `/`/`..`、非对象 data（如 `ctx.render("home.html","x")`）、非法 status（99/600）均返回 500 JSON `接口处理失败`；模板执行错误（如 `{{.Missing.Call}}`）返回 500 JSON；缺 templates 目录的纯静态/仅 API 站点可正常加载，调用 render 返回 500；用缓冲 slog 断言模板错误日志含 site/route/template 且无请求体；`ctx.render("home.html", {Title:"x"}, 404)` 返回状态 404 与 HTML。
- `TestRenderTemplateHotReload`：runtime 含 templates/home.html 初始输出 `v1`，watcher 20ms；修改模板 mtime/内容为 `v2` 后轮询输出变为 `v2`；把模板改为语法错误，等日志出现热重载失败后仍返回 `v2`；恢复合法 `v3` 后输出 `v3`；新增模板文件（原 index.js 中已注册但加载失败后创建）可恢复（如需要）。
- `TestNotFoundHandler`：index.js `app.notFound(function(ctx){ return ctx.render("404.html", {Title:"未找到"}, 404); })` + `app.static("/", "public")`（public/index.html 存在、public/missing 不存在）：
  - GET/HEAD `/missing` → 404 HTML 输出模板内容（HEAD 无 body），Content-Type html、Cache-Control no-cache；
  - `/api/unknown` → 404 JSON `接口不存在`（不调用 notFound；可在 notFound 中 console.log 或用响应标记验证未触发）；
  - POST `/missing` → 405 `Allow: GET, HEAD`（不调用 notFound）；
  - 已知路由路径方法不匹配仍 405 `Allow`；`app.notFound` 注册非函数/重复注册/处理器内再次注册均报错/500；
  - 未注册 notFound 的站点仍回退根静态 `404.html` / 纯文本 404；notFound 热重载时被新处理器替换。
- `TestRuntimeGetterProxyErrorReturns500`：`app.get("/api/getter", function(){ return { get x() { throw new Error("boom"); } }; })` 与 `ctx.json(200, obj)` 两种情况均返回 500 JSON `接口处理失败`，日志含 `route=/api/getter`，不得 204。
- `TestRuntimeTimeoutHandshake`：`Timeout: 30ms`；脚本注册 `/api/busy` 用 `var t=Date.now(); while(Date.now()-t < 25); return {ok:true};` 或等价的近超时返回 + `/api/loop` 无限循环 + `/api/ok`；连续发送多次 `/api/busy`/`/api/loop`/`/api/ok`，断言无限循环返回 504、之后普通请求仍稳定 200（无被污染 504），`Run` 总时间合理。
- `TestRuntimeStopCancelsQueuedJob` / in-flight：通过 `Stop()` 停止后不阻塞等待；静态请求在 reload/Stop 期间不因 root 关闭偶发 404（可用并发请求 + hot reload 测试验证结果均为 200）。
- `TestRuntimeTimersStopBeforeNewStart`：热重载测试中旧 `app.every(1)` 日志停止后再观察新 runtime；更新/补充现有 `TestRuntimeWatcherHotReload` 断言顺序（旧 tick 不增长）。
- `jsscheduler_test.go` 追加：`0 0 */1 * 1` 从周二 `2026-12-29 00:00 UTC` → 下周一 `2027-01-04 00:00`；`*/2` 与受限 DOW 的星号语义，`*,5` 等至少一例；原有用例保持。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestRenderTemplate|TestNotFoundHandler|TestRuntimeGetter|TestRuntimeTimeoutHandshake|TestRuntimeWatcher|TestRuntimeStop|TestParseCron|TestCronScheduleNext' -v`
Expected: FAIL（新类型/函数/行为未实现）。

- [ ] **Step 3: 实现 `templates.go` 与 `runtime.go`/`jsrequire.go`/`jsscheduler.go` 修改**

实现要点：
- `templates.go`：`listTemplateFiles` 递归收集 `templates/**` 下 `.html` 普通文件（跳过缺失目录；返回绝对路径排序）；`loadSiteTemplates` 校验仅普通 `.html`（非 html/符号链接返回 error 并尽量返回已发现文件），无模板返回 nil；`ParseFiles` 解析；`renderSiteTemplate` 校验模板名（`.html`、基本名、无 `..`/`\`/NUL），`ExecuteTemplate` 到 bytes.Buffer。
- `runtime.go` 新增字段与构造配置；`newRuntimeInstance` 解析模板（错误返回 error）；模板文件路径加入 `siteRuntime` watched；`ctx.render` 实现合并/自动变量/JSONLD 转换/错误日志/响应；`app.data` 深拷贝（JSON roundtrip）+ `app.baseURL`/`app.assetVersion`；`app.notFound` 注册与校验；`serveHTTP` 未命中非 API GET/HEAD 时优先调用 notFound（通过统一 handleRoute），否则静态 404 回退；`app` 注册方法仍仅 loading 阶段。
- 审查修复：`responseFromValue` 移入 runJS 保护；`runJS` timeout handshake；`runtimeJob` 取消唤醒；`runtimeInstance` in-flight refcount（ServeHTTP acquire/release，stop 等待释放后关闭 roots）；`siteRuntime.Load` 先停旧再启新定时器并保存加载指纹；`StartWatcher` 用加载指纹初值；`watchLoop` 停止时不记失败日志；`jsrequire`/模板文件集合进入 watched；`parseCronField` star 规则。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w templates.go templates_test.go runtime.go jsrequire.go jsscheduler.go runtime_test.go jsscheduler_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add templates.go templates_test.go runtime.go jsrequire.go jsscheduler.go runtime_test.go jsscheduler_test.go
git commit -m "feat: render site templates from JS runtime and fix runtime review issues"
```

---

### Task 2: 生成器移除页面渲染、新布局与 Xinfu 站点迁移

**Files:**
- Modify: `sitegen.go`, `sitegen_test.go`, `sites/guizhouxinfu/site.toml`, `sites/guizhouxinfu/index.js`, `sites/guizhouxinfu/templates/privacy.html`, `contact_test.go`, `server_test.go`（或新增 `xinfu_test.go`）
- Create: `sites/guizhouxinfu/lib/pages.js`
- Test: 生成器与 Xinfu 集成测试

**Interfaces:**
- `SiteSource` 移除 `Pages`；`loadSiteSource` 拒绝 `pages` 键（`[[pages]]`）并保留 `[site]`/顶层数据/保留字段冲突校验；无 `SitePage`。
- `SiteRuntimeMeta` 增加：
```go
BaseURL      string         `json:"base_url,omitempty"`
AssetVersion string         `json:"asset_version,omitempty"`
Data         map[string]any `json:"data,omitempty"`
```
- `generateSite` 输出：`site.json`（含新字段）、JS 模块、`templates/**`、`public/static/**`（若源 static 存在）、`public/**`（若源 public 存在）；不生成 HTML/sitemap/robots；`asset_version` = 复制后 `public/**` 文件内容哈希前 10 hex；输出冲突/非 html 模板/符号链接报错。
- `sites/guizhouxinfu/index.js` 注册顺序如 spec 第 4 节；`lib/pages.js` 导出 `home/services/about/scope/contact/privacy/sitemap/robots/notFound` 处理器，页面元数据迁入 JS；`sitemap`/`robots` 用 `ctx.text` + Content-Type 覆盖；`notFound` 用 `ctx.render("404.html", data, 404)`。

- [ ] **Step 1: 写失败测试**

`sitegen_test.go` 重写/调整：
- `TestGenerateSiteOutputs`：临时站点含 `site.toml`（仅 `[site]` + 数据，无 pages）、`index.js`、`lib/helper.js`、`templates/home.html`、`static/css/site.css`、`public/robots.txt`、`public/extra.txt` → 断言产物 `index.js`、`lib/helper.js`、`templates/home.html`、`public/static/css/site.css`、`public/robots.txt`、`public/extra.txt`、`site.json`；不存在 `public/index.html`/`public/sitemap.xml`/`server/`；`site.json` `base_url`、`asset_version`（10 hex）、`data` 与站点头数据一致；再次生成清理旧输出。
- `TestGenerateSiteStaticOnly`：无 templates/static，仅 site.toml + index.js + public/index.html → 成功，`public/index.html` 存在、`templates` 不存在、`site.json` 有效。
- `TestGenerateSiteNoPublic`：无 static/public，仅 site.toml + index.js + templates/home.html → 成功，`asset_version` 为哈希值且 `public/` 不存在/为空不影响。
- `TestGenerateSiteAssetVersionChanges`：修改 static/public 文件后重新生成，`asset_version` 变化。
- `TestGenerateSiteInvalid` 调整：删除 pages 相关旧用例；保留非法 id/hosts/base_url/syntax/未知字段/保留字段；新增 `pages-rejected`（原 `[[pages]]` 报错）、模板非 `.html` 报错、`templates` 符号链接/特殊文件报错（如平台可）、static 与 public 同输出路径冲突报错、缺少 index.js、失败保留旧输出、输出根权限 0755（非 Windows）。
- `TestGenerateXinfuSite`：生成真实站点，断言 `site.json`（id/hosts/default/base_url/asset_version/data.Company.Name）、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/*.html`（7 个模板）、`public/static/css/site.css` 存在；不存在 `public/index.html`、`public/services/index.html`、`public/sitemap.xml`、`public/robots.txt`、`server/`。
- `TestXinfuPrivacyCopy`（可读源/产物模板）：`templates/privacy.html` 不包含 `href="/contact"`、`提交项目咨询或隐私请求`、`欢迎通过<a href="/contact">`、`通过本网站<a href="/contact">`；包含 `办公地址`/`负责人`；`lib/pages.js` 中 privacy 页面描述不含 `如何收集、使用和保护`，改为不保存表述；`templates/contact.html` 保持无不保存矛盾文案。
- Xinfu 集成测试（`xinfu_test.go` 或 `server_test.go`）：`generateSite(sites/guizhouxinfu, tempOut)` 生成临时站点，`newTestServer` 提供服务，Host `guizhouxinfu.com`：
  - `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200，HTML 含对应模板内容/ICP/站点数据；`/contact` 无旧承诺含“不会保存”；`/privacy` 无 `/contact` 表单引导；
  - `/nope` 404 且为 `404.html` 模板渲染内容（含“页面未找到”），HEAD 无 body；
  - `/sitemap.xml` 200、Content-Type `application/xml`、含 6 个 URL 且不含 `/404`/`/api`；`/robots.txt` 200 含 `Disallow: /api/` 与 `Sitemap: https://guizhouxinfu.com/sitemap.xml`；
  - `/static/css/site.css` 200 immutable；`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/site.json` 404；
  - 联系表单测试改用生成真实站点（`contactTestSite` 可调用 `generateSite` 后改 test meta 或保留 hosts 调整）；全部既有断言保持。
- `contact_test.go`：`contactTestSite` 用 `generateSite("sites/guizhouxinfu", siteDir)` 生成站点，保留既有 API 测试（按需重写 site.json hosts 或请求 Host 与新 meta 一致）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestGenerate|TestXinfu|TestContactJSHandler' -v`
Expected: FAIL（旧生成器仍渲染页面/拒绝 pages 未实现/新布局未实现）。

- [ ] **Step 3: 实现生成器与站点迁移**

- `sitegen.go`：移除 `SitePage`/pages 解析/模板构建期渲染/`writeSitemapAndRobots`/HTML 输出；`loadSiteSource` 遇到 raw["pages"] 报错；校验 `[site]`/顶层数据/保留字段冲突；新增可选目录复制：`copyTemplateDir`（递归仅普通 `.html`，拒绝非 html/符号链接/特殊文件，保留相对路径）、`copyPublicDir`（static→public/static，public→public，拒绝符号链接，目标已存在报错），可选缺失跳过；`hashPublicDir(stage/public)` 计算 asset_version（排序路径+字节）；`SiteRuntimeMeta` 写入 `BaseURL/AssetVersion/Data`；保留 stage/chmod 0755/备份替换逻辑；移除不再用的 imports（xml/time/html/template 等）。
- `sites/guizhouxinfu/site.toml`：删除 `[[pages]]` 块（保留顶部数据到文件末尾的数据；确保 TOML 合法）。
- `sites/guizhouxinfu/lib/pages.js`：新建 CommonJS 模块（ES5 风格），从原 site.toml pages 迁移 title/description/body_class/jsonld 到页面数据对象，导出 handler 函数；sitemap/robots 生成；404 数据；使用全局 `app.baseURL`（sitemap/robots）与 `ctx.render`。
- `sites/guizhouxinfu/index.js`：按第 4 节注册。
- `sites/guizhouxinfu/templates/privacy.html`：按第 4 节修正四处文案。
- 更新 `contact_test.go` / `server_test.go` 中依赖旧生成布局的测试；新增 Xinfu 集成测试。
- 注意旧 `TestGenerateXinfuContactCopy`/`TestGenerateSiteOutputMode` 调整覆盖。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w sitegen.go sitegen_test.go contact_test.go server_test.go xinfu_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add sitegen.go sitegen_test.go contact_test.go server_test.go xinfu_test.go sites/guizhouxinfu
git commit -m "feat: render pages from JS routes with Go template engine"
```

---

### Task 3: Registry 并发/严格校验与剩余审查修复

**Files:**
- Modify: `server.go`, `server_test.go`, `runtime.go`, `runtime_test.go`（如需补 watcher/in-flight 测试与修正）
- Test: 并发/重复 id/非法 metadata/扫描失败节流/模板 watcher 测试

**Interfaces:**
- `ServerConfig` 增加未导出测试钩子 `runtimeTimeout time.Duration`（0 默认 2s，传给 `runtimeConfig.Timeout`）。
- `siteRegistry`：
  - `reload()` 入口用 `scanMu` 串行（`rescanIfStale` 持 scanMu 调 `reloadLocked`；`reload()` 自取 scanMu 调 `reloadLocked`）；
  - `reloadLocked()` 在 `r.mu` 外扫描目录/读 `site.json`/校验 metadata/加载新 runtime/准备新映射；仅替换 `byHost/sites/def/lastScan` 时短暂 `r.mu.Lock`；释放锁后停止未保留 runtime 并 `StartWatcher` 新站点；
  - 读取现有 `r.sites` 快照复用同 id+同目录 runtime；严格校验：`id` 匹配 `siteIDRe`，`hosts` 非空且每项为合法非通配符域名，非法记录 ERROR 跳过整站（不创建 runtime）；重复 `id`（按目录扫描次序先到）记录 ERROR 跳过后续目录且不创建 runtime；重复 host/多个 default 行为保持；
  - 所有被创建但未进入新映射的 runtime 必须 Stop；已存在但未保留 runtime Stop；`SiteServer.Stop` 停止全部；
  - `ReadDir` 失败时也更新 `lastScan` 并记录 ERROR；rescan 节流用注入 `now`。
- `runtime.go` 如 Task 1 未覆盖的 watcher 指纹/模板文件监视/in-flight 修复补齐并测试。

- [ ] **Step 1: 写失败测试**

`server_test.go` 追加：
- `TestSiteRegistryDuplicateIDAndInvalidMeta`：
  - 根目录创建 `a`、`b` 两个目录均 `site.json` id `dup`（hosts 不同），b 的 index.js 注册 `app.every`/console 或明显路由；启动后只有先扫描目录（按 ReadDir 排序 a）生效，b host 无映射/默认回退；日志含重复 id ERROR；等待后 b 的定时日志不出现；`srv.Stop()` 后临时目录可清理（无泄漏句柄/定时器）；
  - 非法 metadata 站点：空 hosts、wildcard host `*.example.com`、非法 id `Bad ID` 分别不创建 runtime、请求该 host 走默认/404 或 500?（按无效跳过处理，不建立映射）；日志 ERROR；
  - 合法站点仍正常。
- `TestSiteRegistryConcurrentRescanDoesNotBlockKnownHost`：站点 a 快速 API；`ServerConfig.runtimeTimeout=50ms`；新建站点 slow：index.js `while(true){}`；通过可控 `now` 触发未知 Host 重扫（在 goroutine 中请求 unknown）；同时在 rescan 加载慢站点期间（短延迟）并发请求 a.com API，断言快速返回 200（例如 <500ms）且不被写锁阻塞；重扫完成后 slow host 返回 500；不泄漏。
- `TestSiteRegistryScanFailureThrottled`：`sitesRoot` 指向不存在目录或临时移除权限（Windows 用不存在目录后创建？）调用多次未知 Host 请求，断言只扫描/记录有限次（可用注入 now：第一次失败后 lastScan 更新，同一时间不发散；之后前进时间允许重试）或通过 `registry.now`/自定义 logger 计数；至少验证 `lastScan` 非零且失败后立即二次请求不重复调用 ReadDir（可移除根目录并配置日志缓冲计数）。
- `TestXinfuTemplateHotReloadThroughServer`（可放 `xinfu_test.go`）：生成真实站点到临时目录，启动服务（watchInterval 20ms），请求 `/` 得到模板内容；修改临时站点 `templates/home.html` 内容（Chtimes 变化）后轮询 `/` 输出新内容；写坏模板语法后仍保留旧输出且日志含热重载失败；修复后恢复。
- 若 Task 1 未完成，则在此补齐 in-flight 静态请求竞争测试、getter/Proxy 500、超时握手等对应测试并确保实现；不得留到最终审查。
- 更新 `newTestServer` 辅助如需支持 `runtimeTimeout`/`scanInterval` 配置（已支持 modify func）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestSiteRegistryDuplicate|TestSiteRegistryConcurrent|TestSiteRegistryScanFailure|TestXinfuTemplateHotReload' -v`
Expected: FAIL。

- [ ] **Step 3: 实现 registry 重构与遗留修复**

按 Interfaces 重写 `siteRegistry.reload/reloadLocked/rescanIfStale/stop`；严格 metadata 校验；重复 id 处理；锁外加载/停止；`ServerConfig.runtimeTimeout` 传递；`ReadDir` 失败更新 lastScan；按需补齐 runtime watcher 指纹/模板/引用计数等修复与日志抑制；保持现有行为测试通过。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w server.go server_test.go runtime.go runtime_test.go xinfu_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add server.go server_test.go runtime.go runtime_test.go xinfu_test.go
git commit -m "fix: harden site registry loading and runtime lifecycle"
```

---

### Task 4: 构建、README 与本地端到端（v1.4.0）

**Files:**
- Modify: `build.ps1`（默认版本 1.4.0）、`README.md`、`docs`（如需状态记录）
- Regenerate: `dist/sites/guizhouxinfu/**`, `dist/xinfu-site-*`

**Interfaces:**
- `build.ps1` 默认 `Version = "1.4.0"`；生成新布局站点。

- [ ] **Step 1: 重写 README 相关章节**

更新 README：生成器不再渲染页面/不生成 sitemap/robots、新站点源/产物布局（templates/static/public、site.json 字段）、运行时模板渲染 `ctx.render` 合并/自动变量/JSONLD/状态码/错误、`app.data/app.baseURL/app.assetVersion`、`app.notFound`、Xinfu `lib/pages.js` 路由/动态 sitemap/robots/404、隐私说明文案、审查修复行为（并发重扫/重复 id/模板热重载/超时握手等）、版本 1.4.0；删除旧“构建期渲染页面/生成 sitemap/robots/静态 404.html”等过时描述；验证记录先写本地 v1.4.0 结果、标注线上待 v1.4.0 部署验证（Task 5 更新）。

- [ ] **Step 2: 全量测试与构建**

Run: `go fmt ./... && go vet ./... && go test ./... -count=1 && .\build.ps1 -Version 1.4.0`
Expected: 全部 PASS；`dist/sites/guizhouxinfu/` 含 `site.json`、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/*.html`、`public/static/**`，不含页面 HTML/sitemap/robots/`server/`。

- [ ] **Step 3: 本地端到端冒烟**

启动 `dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir dist\sites -base-url https://guizhouxinfu.com`，验证：
- `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200 动态渲染；`/` 含 ICP；`/contact` 无旧承诺含“不会保存”；`/privacy` 无 `/contact` 表单引导；
- `/nope` 404 且为 `404.html` 模板渲染内容（含“页面未找到”），HEAD 无 body；
- `/sitemap.xml` 200 XML 6 URL 无 `/404`；`/robots.txt` 200 含 `Disallow: /api/` 与 sitemap 行；
- `/static/css/site.css` 200 immutable；`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/site.json`、`/static/` 404；
- `/api/healthz` version 1.4.0；`POST /api/contact` 合法 200 编号/非法 422 fields/GET 405 `Allow: POST`/`/api/unknown` 404 JSON；
- 启动日志仅正常信息。

- [ ] **Step 4: 提交**

```bash
git add build.ps1 README.md dist/sites dist/xinfu-site-*
git commit -m "feat: build and document JS-rendered pages (v1.4.0)"
```

---

### Task 5: 部署 v1.4.0 到馨抚 ECS 并验证

**Files:**
- 远端：`/mnt/app/website/xinfu-site`、`/mnt/app/website/sites/guizhouxinfu/**`、`/mnt/app/website/config.toml`
- 本地：`README.md` 验证记录

**Interfaces:**
- 使用 remote-ops 已保存 SSH 连接（先 `remote_list_connections` 匹配“贵州馨抚”）；不打印 AK/SK；写操作可能触发人工确认。

- [ ] **Step 1: 打包上传**

- 本地确认 `dist/sites/guizhouxinfu` 含新布局（无页面 HTML）；打包 `dist/sites/guizhouxinfu.tar.gz`（顶层 `guizhouxinfu/`）；记录二进制与站点包 SHA256。
- `ssh_upload` 上传 `dist/xinfu-site-linux-amd64` → `/mnt/app/website/xinfu-site.new`；上传 tar → `/tmp/guizhouxinfu.tar.gz`。

- [ ] **Step 2: 切换并重启**

- 校验远端上传 SHA256；停服务 → 替换 `/mnt/app/website/sites/guizhouxinfu/`（新布局，权限 755/644）→ 删除临时 tar → 替换二进制 → 启动；等待 3 秒确认 active、版本 1.4.0、日志无配置/站点/SSL/JS/模板错误、`data/` 仅 SSL 文件无 `leads.jsonl`。

- [ ] **Step 3: 线上验证**

- 页面：`https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200；`/` 含 ICP；`/contact` 无旧承诺含“不会保存”；`/privacy` 无 `/contact` 表单引导；`www` 200；HTTP 根 301 到 HTTPS。
- 404：`/nope` 404 且内容为模板渲染的“页面未找到”页面（HEAD 无 body）。
- sitemap/robots：`/sitemap.xml` 200 XML 含 6 页面 URL 不含 `/404`；`/robots.txt` 200 含 `Disallow: /api/` 与 sitemap 行。
- 静态安全：`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/site.json`、`/server/contact.js`、`/static/` 404；`/static/css/site.css` 200 immutable；HTML no-cache。
- 接口：`POST /api/contact` 合法 200 `XF-...`、非法 422 fields、GET 405 `Allow: POST`、`/api/unknown` 404 JSON；请求前后 `data/` 无新增/`leads.jsonl`。
- 自动 SSL：ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 仍为 `29367949-cn-hangzhou`（Associated/IsDefault）；`openssl s_client` 验证 `guizhouxinfu.com`/`www.guizhouxinfu.com` 返回泛域名 SAN 证书；`journalctl -u xinfu-site -p warning` 无新增告警。
- 多站点/热重载（本机回环）：临时创建 `/mnt/app/website/sites/tmp-test/`（`site.json` host `tmp-test.local` default false、`index.js` `app.static("/", "public")` + `app.get("/api/hi", ...)`、可选 templates 渲染测试），未知 Host 重扫发现后返回测试内容；修改 index.js 后约 2 秒热重载生效；删除临时目录并触发重扫后仅剩 `guizhouxinfu`，无警告。

- [ ] **Step 4: 更新 README 验证记录并提交**

- README 验证章节记录 v1.4.0 实际部署结果与 SHA256/页面/404/sitemap/robots/接口/不落盘/SSL/多站点热重载；删除“v1.4.0 线上待验证”。
- `git add README.md && git commit -m "docs: record JS-rendered pages v1.4.0 deployment verification"`；之后按仓库收尾流程完成最终审查、合并 `main` 并推送。

---

## Self-Review 记录

- **Spec coverage:** 生成器新布局/数据/asset_version（Task 2）、模板引擎/app.data/ctx.render/notFound/模板热重载（Task 1）、Xinfu 迁移/隐私文案（Task 2）、审查 Important/Minor（Task 1/2/3）、构建/README/本地 E2E（Task 4）、生产部署验证（Task 5）。
- **Step scan:** 每步可执行并带断言；关键 API 名称/合并顺序/状态码/文案值固定；无占位步骤。
- **Type consistency:** `runtimeConfig`/`siteRuntime`/`siteTemplates`/`ctx.render`/`app.notFound`/`SiteRuntimeMeta`/`siteRegistry` 在 Task 1–3 间一致。
- **Review Focus:** 5 条均有对应任务测试覆盖；上一轮审查 Important 全部映射到 Task 1/2/3。
- **Proportion:** 计划聚焦接口、断言与关键值，不粘贴完整实现体。
