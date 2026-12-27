# 多站点全静态托管与 goja 服务端 JS Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把官网改为全静态生成 + Go 多站点静态服务器，并为每个站点提供 goja 执行的服务端 JS 接口（联系表单接口不落盘）。

**Architecture:** 新增静态生成器，把 `sites/<id>/`（`site.toml`、`templates/`、`static/`、`server/`）生成为 `public/` + `server/` + `site.json`；Go 运行时按 `Host` 从 `sites/` 选择站点，静态文件仅从 `public/` 提供，`/api/**` 映射到该站点 `server/**/*.js` 并由 goja 执行；原馨抚模板/样式/内容迁入 `sites/guizhouxinfu/`，联系表单改由 `server/contact.js` 处理且不保存留言。

**Tech Stack:** Go 1.24+、`github.com/BurntSushi/toml v1.6.0`、`golang.org/x/crypto/acme v0.48.0`、`github.com/dop251/goja`（兼容 Go 1.24 版本）、Go `html/template`（仅构建期）、阿里云自动 SSL 配置保持不变。

**Spec:** `docs/superpowers/specs/2026-12-27-static-multisite-goja-design.md`

## Global Constraints

- 站点运行目录：`/mnt/app/website/sites/<id>/{site.json,public/,server/}`；`config.toml` 增加 `[sites] root = "sites"`（相对路径相对于 `config.toml` 所在目录；无配置文件默认 `<exeDir>/sites`），不得把站点/配置文件放到 `/etc`。
- 站点静态文件只从 `public/` 提供；`server/` 与 `site.json` 永不作为静态文件暴露。
- 服务端 JS 全部由 goja 执行：`server/<path>.js` → `/api/<path>`（`index.js` 映射目录），CommonJS `module.exports = { get/post/put/patch/delete/head/options/any }`；不暴露文件系统、网络或持久化能力；每请求全新 runtime；单请求超时 2 秒；请求体上限 64KB；未捕获异常 500 JSON，超时 504 JSON，未导出方法 405 JSON 带 `Allow`，未知接口 404 JSON。
- 联系表单由 `sites/guizhouxinfu/server/contact.js` 处理，校验通过返回 `{ok:true,id:"XF-YYYYMMDD-XXXXXX"}`；**不保存任何留言、不写磁盘**；删除 Go 侧 `/api/contact`、`leads.jsonl`、限流与 `contact.go`。
- 生成器 `xinfu-site -generate <siteDir> -out <outDir>` 仅构建静态输出，不加载配置/凭证、不启动 HTTP、不访问网络；输出 `index.html`、`<path>/index.html`、`404.html`、`static/**`、`server/**`、`sitemap.xml`、`robots.txt`、`site.json`；`/404` 不进 sitemap。
- 站点源 `site.toml`：`[site] id/hosts/base_url/default` + 顶层数据键 + `[[pages]] path/template/title/description/body_class/jsonld`；非法/重复/缺失/保留字段冲突必须报错。
- 多站点：按请求 Host（小写、去端口）匹配 `site.json.hosts`；未匹配用 `default=true` 站点；没有默认站则 404；未知 Host 触发重扫；`/api/healthz` 与 HTTPS 重定向保持。
- 自动 SSL 配置（`[acme]`/`[alb]`/`[[certificates]]`）与既有证书/ALB 保持不变；`[[certificates]]` 可为空（自动 SSL 关闭）。
- 命令写操作（ssh、阿里云写接口）可能触发人工确认，按实际结果继续；不打印 AK/SK。

## Review Focus

- 生成器配置/模板异常（缺少模板、非法 Host/base_url、重复路径、路径穿越、保留字段冲突、模板执行失败）必须返回错误且不产生半成品；馨抚站点生成结果保持现有 URL/设计/ICP 页脚。
- 静态服务器 Host 匹配/默认站点/未知 Host 重扫、`/server/` 与 `/site.json` 阻断、编码路径穿越与目录列表防护、自定义 404 状态码。
- goja 接口契约：方法分发与 405 `Allow`、`ctx` 字段（含非法 JSON 的 `bodyError`）、`ctx.json`/`ctx.text`/普通返回/204、异常 500、超时中断 504、超大 413、每次请求全新 runtime 与脚本热重载。
- 联系表单接口：校验规则、蜜罐、成功编号、错误状态码、未知字段/非法 JSON/超大请求、绝不落盘；隐私说明文案同步且 `/api/contact` 的 Go 旧实现已移除。
- 配置/部署兼容：`[sites] root` 解析（`-sites-dir` > config > 默认）、配置错误不影响静态站点启动、`-generate` 模式不依赖凭证、`build.ps1` 生成所有站点、线上域名/HTTPS/自动 SSL 不变。

---

### Task 1: 静态站点生成器与馨抚站点源迁移

**Files:**
- Create: `sitegen.go`, `sitegen_test.go`, `sites/guizhouxinfu/site.toml`, `sites/guizhouxinfu/templates/**`, `sites/guizhouxinfu/static/**`（从 `web/` 迁移；旧 `web/` 暂时保留到 Task 4）
- Modify: `go.mod`/`go.sum` 仅如有新依赖（本任务仅用既有 `BurntSushi/toml`）

**Interfaces:**
```go
type SiteMeta struct {
    ID      string   `toml:"id"`
    Hosts   []string `toml:"hosts"`
    BaseURL string   `toml:"base_url"`
    Default bool     `toml:"default"`
}
type SitePage struct {
    Path        string `toml:"path"`
    Template    string `toml:"template"`
    Title       string `toml:"title"`
    Description string `toml:"description"`
    BodyClass   string `toml:"body_class"`
    JSONLD      string `toml:"jsonld"`
}
type SiteSource struct {
    Site  SiteMeta
    Pages []SitePage
    Data  map[string]any
}
type SiteRuntimeMeta struct {
    ID      string   `json:"id"`
    Hosts   []string `json:"hosts"`
    Default bool     `json:"default"`
}
func loadSiteSource(siteDir string) (*SiteSource, error)
func generateSite(siteDir, outDir string) error
```
- `loadSiteSource`：解析 `site.toml` 为原始 `map[string]any`；手动提取并校验 `site`/`pages`/顶层数据键（保留字段冲突报错）；Host 去空白/转小写/去末尾点并校验为主机名（拒绝协议/端口/路径/通配符），`base_url` 仅允许 `http://` 或 `https://` 且去掉末尾 `/`，`id` 匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`，`hosts` 非空且站内唯一；`pages` 至少 1 个、`path` 唯一、以 `/` 开头且不含 `..`/`\`/NUL；`template` 必须在 `templates/` 存在；`title`/`description`/`body_class` 非空；保留字段集合：`Title`、`Desc`、`Path`、`Canonical`、`BaseURL`、`AssetVersion`、`BodyClass`、`JSONLD`、`Year`、`OGImage`。
- `generateSite`：校验 `siteDir`/`outDir` 非空且不相同/不互为父子；`os.RemoveAll(outDir)` 后重新创建；`os.MkdirAll(outDir/public)`；解析 `templates/*.html`，复制 `static/` → `public/static/` 并计算 `AssetVersion`（相对路径+内容 SHA-256 前 10 位）；按页面渲染：
  - 上下文 = 顶层数据键的浅拷贝 + 计算字段（`Title`、`Desc`、`Path`、`Canonical=base_url+path`、`BaseURL`、`AssetVersion`、`BodyClass`、`JSONLD`(空则省略/空串否则 `template.JS`)、`Year=time.Now().Year()`、`OGImage=base_url+"/static/img/og-cover.png"`）
  - 输出映射：`/`→`public/index.html`；`/404`→`public/404.html`；其它 `/<p>`→`public/<p>/index.html`
  - 写 `public/sitemap.xml`（排除 `/404`）、`public/robots.txt`、`outDir/site.json`（`SiteRuntimeMeta`）；若 `server/` 存在复制所有文件到 `outDir/server/`。

- [ ] **Step 1: 迁移馨抚站点源文件**

- 复制 `web/templates` → `sites/guizhouxinfu/templates`，`web/static` → `sites/guizhouxinfu/static`。
- 用一次性 Go 辅助命令/测试读取现有 `content.go` 的常量/数据（`CompanyName` 等、`services`、`processSteps`、`principles`、`values`、`brandChars`、`buildScopeGroups()`、`licensedScope`、`ScopeRaw`、`interestOptions()`、`MapURL`）与 `app.go` 的页面元数据（路径、标题、描述、body class、home JSON-LD），生成 `sites/guizhouxinfu/site.toml`：
  - `[site]`：`id="guizhouxinfu"`、`hosts=["guizhouxinfu.com","www.guizhouxinfu.com"]`、`base_url="https://guizhouxinfu.com"`、`default=true`
  - 顶层数据键与现有模板引用一致：`Company`、`Services`、`Steps`、`Principles`、`Values`、`BrandChars`、`ScopeGroups`、`Licensed`、`ScopeRaw`、`GeneralCount`、`LicensedCount`、`Interests`、`MapURL`
  - `[[pages]]` 7 项：`/`→`home.html`、`/services`→`services.html`、`/about`→`about.html`、`/scope`→`scope.html`、`/contact`→`contact.html`、`/privacy`→`privacy.html`、`/404`→`404.html`；标题/描述/body_class 与 `app.go buildPage` 一致；home `jsonld` 为 `organizationJSONLD` 生成的 JSON 字符串。
- 一次性辅助代码不提交；迁移后核对 `sites/guizhouxinfu/site.toml` 无敏感信息且模板可解析。

- [ ] **Step 2: 写失败测试（`sitegen_test.go`）**

- `TestGenerateSiteOutputs`：临时站点（`site.toml`、`templates/layout.html`、`home.html`、`services.html`、`404.html`、`static/css/site.css`、`static/img/a.png`、`server/contact.js` 占位）→ 断言 `public/index.html`、`public/services/index.html`、`public/404.html`、`public/static/**`、`public/sitemap.xml`（含 base_url+`/services`、不含 `/404`）、`public/robots.txt`（含 `Sitemap: <base_url>/sitemap.xml`）、`site.json`（id/hosts/default）、`server/contact.js` 存在；HTML 中 `{{.Title}}`/`{{.Company.Name}}` 被替换、`?v=` 为 10 位 hex `AssetVersion`、`jsonld` 原样输出；再次生成会清理旧输出中的额外文件。
- `TestGenerateXinfuSite`：`generateSite("sites/guizhouxinfu", t.TempDir())` 成功；断言 7 个 HTML/404/sitemap/robots/site.json/static/css/site.css 存在；首页含 `黔ICP备2026025921号-1`、不含 `在登记范围内`、无残留 `{{`；`sitemap.xml` 含 `/scope` 不含 `/404`。
- `TestGenerateSiteInvalid` 表驱动（临时目录）：无 `site.toml`；非法 `id`；无 hosts；host 含协议/端口/大写带路径；`base_url` 非 http(s) 或带末尾 `/`；无 pages；重复 page path；`template` 不存在；缺 `title`/`description`/`body_class`；page path 含 `..`；顶层数据包含保留字段 `Title`；`site`/page 子表含未知字段；模板执行出错；`outDir` 为空/等于 siteDir → 均返回错误。

- [ ] **Step 3: 运行测试确认失败**

Run: `go test ./... -run 'TestGenerateSite|TestGenerateXinfuSite' -v`
Expected: FAIL（`generateSite` 等未定义）。

- [ ] **Step 4: 实现 `sitegen.go`**

按 Interfaces 实现；模板解析使用 `template.New("site").ParseFS`/`ParseFiles`；错误信息包含站点路径/页面 path/字段名。`map[string]any` 中 TOML 整数/数组可直接供现有模板使用；`JSONLD` 用 `template.JS`。

- [ ] **Step 5: 运行测试确认通过**

Run: `gofmt -w sitegen.go sitegen_test.go && go test ./... -run 'TestGenerateSite|TestGenerateXinfuSite' -v`
Expected: PASS（Xinfu 现有包内全部测试仍通过）。

- [ ] **Step 6: 提交**

```bash
git add sitegen.go sitegen_test.go sites/guizhouxinfu
git commit -m "feat: add static site generator and migrate Xinfu site source"
```

---

### Task 2: 多站点静态服务器（Host 路由、静态文件、安全/缓存/重定向）

**Files:**
- Create: `server.go`, `server_test.go`
- Modify: `app.go`（仅提取可复用中间件函数，旧 App 暂时保留到 Task 4）

**Interfaces:**
```go
type ServerConfig struct {
    BaseURL    string
    TrustProxy bool
    Version    string
    SitesRoot  string
    Logger     *slog.Logger
}
type SiteServer struct {
    cfg      ServerConfig
    log      *slog.Logger
    registry *siteRegistry
    js       *jsServer // Task 3 填充；本任务 API 返回 404 JSON 占位
}
type staticSite struct {
    meta   SiteRuntimeMeta
    dir    string // 站点绝对目录
    public string // <dir>/public
    server string // <dir>/server
}
func NewSiteServer(cfg ServerConfig) *SiteServer
func (s *SiteServer) Handler() http.Handler
func normalizeRequestHost(hostport string) string
func resolveStaticFile(publicDir, urlPath string) (string, bool)
```
- `NewSiteServer`：规范化 `SitesRoot`；`Logger` 默认 `slog.Default()`；初始化 registry（扫描失败只记录 ERROR，不 panic）。
- registry：启动扫描 `SitesRoot/*/site.json`；`site.json` 字段 `id/hosts/default`；Host 去端口/小写匹配；未知 Host 时加锁重扫一次后重试匹配，仍无匹配返回 `default=true` 站点，无默认返回 nil；重复 host 记录 ERROR 并忽略后者；无效 JSON/缺少 `public/` 目录的站点记录 ERROR 并忽略；`hosts` 规范化/校验（不接受协议/路径/端口）。
- 静态服务：
  - 仅 GET/HEAD，其它方法 405 + `Allow: GET, HEAD`。
  - 路径清理：拒绝 `\`、NUL、清理后含 `..` 段；只允许读取 `public/` 下 regular 文件；目录不列出。
  - 解析顺序：`/`→`public/index.html`；`public/<path>` 是文件→该文件；`public/<path>/index.html` 存在→该文件；否则站点 `public/404.html`（状态 404）或 `http.NotFound`。
  - 路径 `/server/...`、`/site.json` 因不在 `public/` 下自然 404；`/static/` 目录等不返回目录列表。
  - 响应头：沿用现有安全头/CSP；HTML `Cache-Control: no-cache`；`.css`/`.js` `public, max-age=31536000, immutable`；`.xml`/`.txt` `public, max-age=3600`；其它静态 `public, max-age=604800`；扩展名 Content-Type 补全 `.html`/`.txt` 等。
  - 复用 gzip/HTTPS 重定向/安全头：在 `app.go` 把现有逻辑提取为 `securityHeaders(next http.Handler) http.Handler`、`gzipHandler(next http.Handler) http.Handler`、`httpsRedirectHandler(next http.Handler, baseURL string) http.Handler`，旧 `(*App)` 方法改为调用它们，`(*SiteServer).Handler()` 返回 `securityHeaders(gzipHandler(httpsRedirectHandler(mux, cfg.BaseURL)))`。
  - `/api/healthz`：GET/HEAD 返回现有健康 JSON（version/time）；其它方法 405。其余 `/api`、`/api/*` 本任务返回 404 JSON `{"ok":false,"error":"接口不存在"}`（Task 3 替换为 goja 处理；`/api` 本身也按 API 处理）。

- [ ] **Step 1: 写失败测试（`server_test.go`）**

辅助 `writeSite(t, root, id, meta SiteRuntimeMeta, files map[string]string)` 创建 `<root>/<id>/site.json`、`public/**`、`server/**`。测试：
- `TestSiteServerHostRouting`：站点 A（`a.com`,`www.a.com`）、B（`b.com`, default=true）；Host `a.com`、`WWW.A.COM:8080` 返回 A，`b.com` 返回 B，未知 `x.com` 返回默认 B；无默认站点时未知 Host 返回 404；在 server 创建后新增站点 C（`c.com`）→ 请求 Host `c.com` 返回 C（未知 Host 重扫）。
- `TestSiteServerStaticCleanURLsAnd404`：`/`→index；`/services`、`/services/` 返回 services/index；`/static/css/site.css` 正确 Content-Type 与 immutable 缓存；`/sitemap.xml` 1h 缓存；缺失路径返回该站点 `404.html` 内容且状态 404；无 404.html 时 404。
- `TestSiteServerBlocksServerAndTraversal`：`/server/contact.js`、`/site.json`、`/../site.json`、`/%2e%2e/site.json`、`/static/`、`/..\\site.json` 不泄露内容（404），不返回目录列表。
- `TestSiteServerSecurityGzipRedirectHealthz`：响应含 CSP/X-Content-Type-Options/X-Frame-Options/Referrer-Policy/Permissions-Policy；`Accept-Encoding: gzip` 下 HTML 响应 gzip；`-base-url https://...` + `X-Forwarded-Proto: http` 对 `/services` 返回 301 到 https，POST 返回 308，`/api/healthz` 豁免；`/api/healthz` 返回 JSON 含 version；`POST /` 返回 405 与 Allow。
- `TestSiteServerAPIPlaceholder`：`/api/x`、`/api` 返回 404 JSON；`/api/healthz` 不被占位逻辑拦截。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestSiteServer|TestNormalizeRequestHost|TestResolveStaticFile' -v`
Expected: FAIL（类型/函数未定义）。

- [ ] **Step 3: 实现中间件提取与 `server.go`**

按 Interfaces 实现；registry 用 `sync.RWMutex`；文件读取使用 `http.ServeContent` 或手动 copy（注意 HEAD 不写 body、Range 可选）；`resolveStaticFile` 返回清理后的绝对路径并确认 `filepath.Rel(publicAbs, file)` 不以 `..` 开头。旧 `app.go` 的 `withSecurity`/`withGzip`/`withHTTPSRedirect` 改为调用共享函数，保持 `app_test.go` 通过。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w server.go server_test.go app.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS（含 Task 1 与旧测试）。

- [ ] **Step 5: 提交**

```bash
git add server.go server_test.go app.go
git commit -m "feat: add multi-site static server with host routing"
```

---

### Task 3: goja 服务端 JS 运行时与联系表单接口

**Files:**
- Create: `jsapi.go`, `jsapi_test.go`, `sites/guizhouxinfu/server/contact.js`
- Modify: `server.go`, `server_test.go`, `sites/guizhouxinfu/templates/privacy.html`, `go.mod`, `go.sum`

**Interfaces:**
```go
type jsServer struct {
    log     *slog.Logger
    mu      sync.Mutex
    cache   map[string]*jsProgram // 按绝对文件路径缓存
    timeout time.Duration         // 默认 2s（测试可改）
    maxBody int64                 // 默认 64<<10
}
type jsProgram struct {
    program *goja.Program
    modTime time.Time
    size    int64
}
type jsHTTPResponse struct {
    Status      int
    Header      map[string]string
    Body        []byte
    ContentType string
}
func newJSServer(log *slog.Logger) *jsServer
func (j *jsServer) ServeAPI(w http.ResponseWriter, r *http.Request, site *staticSite)
```
- 依赖：`go get github.com/dop251/goja@...`，选择兼容 Go 1.24 的版本并在 ledger 记录版本；`SiteServer` 增加 `js *jsServer`，`NewSiteServer` 初始化；`route` 中 `/api`、`/api/*`（除 `/api/healthz`）调用 `s.js.ServeAPI(w,r,site)`。
- 文件路由：`/api` → `server/index.js`；`/api/<rel>` → `server/<rel>.js`（优先）或 `server/<rel>/index.js`；同时存在时记录 ERROR 并使用 `.js`；路径清理后必须位于 `server/` 内；无匹配返回 404 JSON。
- 脚本包装与缓存：读取文件，包装为 `(function(module, exports){\n` + 源码 + `\n})`；`goja.Compile`；缓存按绝对路径+`ModTime`/`Size` 失效重编译；编译错误记录 ERROR 并返回 500 JSON。
- 每请求：读取请求体（`io.LimitReader` 最多 `maxBody+1`；超出返回 413 JSON `{"ok":false,"error":"请求内容过大"}`）；创建全新 `goja.Runtime`；`console.log/info/warn/error` 映射到 `slog`（带 `site`、`route`，不记录 body）；构建 `ctx` 对象：
  - `method`（大写）、`path`、`host`（规范化 Host）、`headers`（小写键→值，逗号连接）、`query`（键→首个值）
  - `body`：Content-Type 媒体类型为 `application/json` 时解析 JSON（空体→null；解析失败→null 且 `bodyError` 有错误文本）；非 JSON→null 且 `bodyError==""`
  - `bodyText`（原始字符串）、`bodyError`（字符串）
  - `ctx.json(status, value[, headers])` 返回 `*jsHTTPResponse`（`Content-Type: application/json; charset=utf-8`，默认 `Cache-Control: no-store`，JSON 序列化失败按 500）；`ctx.text(status, text[, headers])` 返回文本响应（`text/plain; charset=utf-8`）；`headers` 为可选 JS 对象覆盖/补充响应头。
- 执行：`vm.RunProgram` 得到工厂函数并调用 `(module, exports)`；取 `module.exports`（兼容直接给 `exports` 赋值属性）；请求方法小写查找导出函数，不存在则查 `any`；均不存在→405 JSON + `Allow` 头（列出导出方法的大写名）；调用 `fn(ctx)`，用 `time.AfterFunc(j.timeout, func(){ interrupted.Store(true); vm.Interrupt("timeout") })` 实现超时；异常且 interrupted→504 JSON `{"ok":false,"error":"接口处理超时"}`；其它异常/Go panic 恢复→记录 ERROR→500 JSON `{"ok":false,"error":"接口处理失败"}`。
- 返回值：`*jsHTTPResponse` 按字段发送；`undefined`/`null`→204；其它值 `json.Marshal(value.Export())` → 200 JSON。
- `sites/guizhouxinfu/server/contact.js`（ES5 语法，不依赖 Node API）：
  - 只导出 `post`；`ctx.method` 由宿主分发，GET 等自动 405。
  - 请求体检查：`ctx.bodyError` 非空或 `ctx.body` 不是对象/数组/null → 400 JSON `{ok:false,error:"请求格式有误，请刷新页面后重试。"}`；`ctx.bodyText` 长度 > 16*1024 → 413 JSON `{ok:false,error:"提交内容过长，请精简后重试。"}`；未知字段（仅允许 name/company/phone/email/interest/message/consent/website）→ 400 同上。
  - 蜜罐：`website` 非空 → 200 `{ok:true,id}`。
  - 校验规则与旧 `contact.go` 一致（称呼 1–40 字；公司≤100；手机/固话格式；邮箱格式；手机或邮箱至少一项；`interest` 属于 6 个服务标题；留言 10–2000 字；`consent===true`；错误字段键为 name/company/phone/email/contact/interest/message/consent，文案沿用旧实现）；失败 → 422 `{ok:false,error:"请检查表单中标出的内容。",fields:{...}}`。
  - 成功 → 200 `{ok:true,id:"XF-YYYYMMDD-XXXXXX"}`（XX 为 6 位大写十六进制，基于时间/随机数生成）；全程不写磁盘。
- 隐私说明模板 `sites/guizhouxinfu/templates/privacy.html`：把表单收集/存储/共享的表述改为“表单内容仅用于提交时的即时校验处理，不会保存或用于其他用途”。

- [ ] **Step 1: 写失败测试（`jsapi_test.go`）**

辅助 `newTestSiteServer(t, sitesRoot)`（用 `NewSiteServer` + `httptest` 请求）；站点文件通过 `writeSite` 创建。
- `TestJSAPIRoutingAndMethods`：临时站点 `server/hello.js` 导出 `get`/`post`、`server/any.js` 导出 `any`、`server/sub/item.js`、`server/index.js`；断言：
  - `GET /api/hello?q=x` → 200 JSON 含 method/path/q；`POST /api/hello` JSON body `{"a":1}` → 201 含 `got:{a:1}`；`PUT /api/hello` → 405 JSON + `Allow: GET, POST`；
  - `GET /api/any`、`GET /api/sub/item`、`GET /api` 路由生效；`GET /api/unknown` → 404 JSON `{ok:false,error:"接口不存在"}`；
  - 站点 `server/healthz.js` 存在时 `GET /api/healthz` 仍返回宿主健康 JSON（非脚本内容）。
- `TestJSAPICtxAndResponseHelpers`：脚本返回 `ctx.json(201,{...}, {"X-Test":"1"})`、`ctx.text(202,"hi")`、普通对象 `{a:1}`、无返回值；断言状态/Content-Type/Cache-Control/自定义头/body；脚本返回 `{body:ctx.body, bodyText:ctx.bodyText, bodyError:ctx.bodyError, headers:ctx.headers["x-test"], query:ctx.query, host:ctx.host}`，分别用合法 JSON、非法 JSON、`text/plain` 发送，断言 `body`/`bodyError`/`bodyText` 正确。
- `TestJSAPIErrorsAndLimits`：脚本 `throw new Error("boom")` → 500 JSON；无限循环 `while(true){}` 且 `js.timeout=50ms` → 504 JSON（在 2s 内返回）；请求体 > 64KB → 413 JSON；语法错误脚本 → 500 JSON；未知/异常路径不 panic。
- `TestJSAPIHotReloadAndIsolation`：写 `server/state.js` 使用 `var counter=0; module.exports={get:function(ctx){counter++; return ctx.json(200,{n:counter});}}` → 连续两次 GET 均返回 `n:1`（每请求全新 runtime）；改写文件为返回 `{n:2}`（修改 mtime/内容）→ 下一次 GET 返回 `n:2`（热重编译）。
- `TestContactJSHandler`：把 `sites/guizhouxinfu/server/contact.js` 复制到临时站点 `server/contact.js`；请求测试：
  - 合法 POST JSON（含 `interest` 为有效服务标题）→ 200 `{ok:true,id}`，id 匹配 `^XF-\d{8}-[0-9A-F]{6}$`；
  - 蜜罐 `website:"x"` → 200 `{ok:true,id}`；
  - 缺字段/错误手机/错误邮箱/过短留言/未同意 → 422 且 `fields` 含对应键；无效 `interest` → 422 `fields.interest`；手机与邮箱均空 → `fields.contact`；
  - 未知字段 → 400；非法 JSON → 400；`GET /api/contact` → 405 + `Allow: POST`；
  - 数据目录不产生 `leads.jsonl`（测试只创建 sites root，断言无新文件/无 data 写入）。

- [ ] **Step 2: 运行测试确认失败**

Run: `go get github.com/dop251/goja@... && go test ./... -run 'TestJSAPI|TestContactJSHandler' -v`
Expected: FAIL（jsServer/Parse 等未定义）。

- [ ] **Step 3: 实现 `jsapi.go`、接入 `server.go`、编写 `contact.js` 与隐私说明**

按 Interfaces 与契约实现；处理 goja 导出值类型（`map[string]any`/`[]any`/基础类型）与 `*jsHTTPResponse`；所有响应都先设置默认 `Cache-Control: no-store`（自定义头可覆盖）；`Content-Length` 由 `WriteHeader`/写入自动处理；HEAD 请求可执行脚本但 `net/http` 不再发送 body。`console` 用 goja 原生函数绑定。

- [ ] **Step 4: 运行测试确认通过**

Run: `gofmt -w jsapi.go jsapi_test.go server.go server_test.go && go test ./... -count=1 && go vet ./...`
Expected: 全部 PASS。

- [ ] **Step 5: 提交**

```bash
git add jsapi.go jsapi_test.go server.go server_test.go sites/guizhouxinfu/server/contact.js sites/guizhouxinfu/templates/privacy.html go.mod go.sum
git commit -m "feat: add goja API runtime and contact server script"
```

---

### Task 4: 配置/主程序切换、移除旧服务端代码、build.ps1 与 README

**Files:**
- Modify: `config.go`, `config_test.go`, `main.go`, `build.ps1`, `README.md`
- Delete: `content.go`, `contact.go`, `web/`, 旧 `app.go`（或精简为仅共享中间件文件并更新 `app_test.go`）
- Create: 必要时 `middleware.go`/`config_test.go` 补充

**Interfaces:**
```go
// config.go
type SitesConfig struct { Root string }
type AppConfig struct {
    SSL   AppSSLConfig
    Sites SitesConfig
}
func loadAppConfig(path string) (AppConfig, error)
func findConfigFile(explicitPath, executablePath string) (path string, explicit, found bool, err error)
func resolveSitesRoot(explicitConfigPath, executablePath, sitesDirOverride string) (string, error)
```
- 配置解析：
  - `fileConfig` 增加 `Sites sitesFileConfig `toml:"sites"``（`root`）；未知字段校验保留；`loadConfigFile(path)` 保留为 `loadAppConfig(path).SSL` 包装以兼容既有测试。
  - `[[certificates]]` 可为空：`loadConfigFile` 在 0 个目标时返回空的 `Certificates`（自动 SSL 关闭），不报错；配置了 `listener_id` 但 0 证书时按无 SSL 处理（仅当有证书时校验 default 唯一）。
  - `loadAppConfig` 返回 `SSL`（同上）+ `Sites.Root`（去空白，空默认 `"sites"`）。
  - `findConfigFile`：显式路径必须存在且为文件（否则错误）；否则检查 `<exeDir>/config.toml`（stat 非 NotExist 错误返回错误）；找到返回路径；否则 found=false。
  - `resolveSSLConfig` 改用 `findConfigFile`；行为不变（`-config` > exe 同目录 > 旧 `-ssl-domain` > 禁用）。
  - `resolveSitesRoot`：`sitesDirOverride` 非空→清理/绝对化返回；否则 `findConfigFile` 找到配置→`loadAppConfig` 的 `Sites.Root`（相对路径相对于配置文件目录，默认 `sites`）；无配置→`filepath.Join(exeDir, "sites")`（无 exePath 时 `sites`）。
- `main.go`：
  - 新增 flags：`-generate`（站点源目录）、`-out`（生成输出目录）、`-sites-dir`（环境变量 `XF_SITES_DIR`，覆盖站点根目录）。
  - `-version` 后若 `-generate` 非空：要求 `-out` 非空；调用 `generateSite`；失败 `fmt.Fprintln(os.Stderr, ...)` + `os.Exit(1)`；成功退出 0；不加载配置/凭证、不启动服务。
  - 正常模式：不再使用 `webFS`/`NewApp`；`os.MkdirAll(*dataDir, 0o700)` 后解析 SSL 配置（沿用 `resolveSSLConfig`）与 `sitesRoot`（`resolveSitesRoot`）；配置解析失败记录 ERROR 但用默认站点根继续（若 `resolveSitesRoot` 失败则记录 ERROR 并用默认 `<exeDir>/sites` 或 `sites`）；创建 `NewSiteServer(ServerConfig{BaseURL:*baseURL, TrustProxy:*trustProxy, Version:version, SitesRoot:sitesRoot, Logger:logger})`；SSL 初始化保持现有逻辑（缺失凭证/初始化失败仅日志并跳过自动 SSL）；HTTP server 使用 `siteServer.Handler()`。
- 清理旧文件：删除 `content.go`、`contact.go`、`web/`；`app.go` 移除 `NewApp`/模板/静态 embed/路由/contact 相关，仅保留或迁移共享中间件（`securityHeaders`/`gzipHandler`/`httpsRedirectHandler`、gzip writer、类型映射），旧 `app_test.go` 的 `TestHTTPSRedirect` 改为测试 `httpsRedirectHandler` 或 `SiteServer` 重定向（保留 HTTP/HTTPS 重定向测试）。
- `build.ps1`：构建三平台后，遍历 `sites\*`（含 `site.toml` 的目录），用 `dist\xinfu-site-windows-amd64.exe -generate sites\<id> -out dist\sites\<id>` 生成每个站点，失败抛出退出；输出 `dist/sites/<id>`。
- `README.md`：全面更新为静态多站点架构：目录结构（`sites/guizhouxinfu/{site.toml,templates,static,server}`、运行时 `sites/<id>/{site.json,public,server}`）、生成命令与 build.ps1、`config.toml` 新增 `[sites] root` 与示例、多站点 Host 行为与 rescan、goja `server/*.js` 路由/`ctx`/响应/限制/console/无 fs/network、联系表单不落盘与隐私说明、部署新站点流程、自动 SSL 配置不变、删除旧 `/api/contact`/`leads.jsonl` 文档；验证版本更新为 `1.2.0`。

- [ ] **Step 1: 写失败测试（config_test.go 追加/调整）**

- `TestLoadAppConfigSitesRoot`：TOML 含 `[sites] root = "custom"` + 一个证书 → `loadAppConfig` 返回 `Sites.Root=="custom"` 且 `SSL.Certificates` 长度 1；省略 `[sites]` → 默认 `"sites"`。
- `TestLoadAppConfigNoCertificates`：`[sites] root="sites"` 且无 `[[certificates]]` → 成功，`SSL.Certificates` 为空；原 `TestLoadConfigFileInvalid` 的 `no-certificates` 用例删除/改为上述有效用例。
- `TestResolveSitesRoot`：`-sites-dir` 覆盖；显式配置相对 root 解析为相对配置文件目录；exe 同目录 `config.toml` 的 root；无配置→`<exeDir>/sites`；显式配置缺失→错误。
- `TestFindConfigFile`：显式存在/缺失/目录；exe 同目录无文件；无效 TOML 由调用方处理。

- [ ] **Step 2: 运行测试确认失败**

Run: `go test ./... -run 'TestLoadAppConfig|TestResolveSitesRoot|TestFindConfigFile' -v`
Expected: FAIL（新类型/函数未定义）。

- [ ] **Step 3: 实现 config.go / main.go 并清理旧文件**

按 Interfaces 实现；删除 `content.go`、`contact.go`、`web/`；精简 `app.go` 为共享中间件（如新建 `middleware.go` 并删除 `app.go`）；更新 `app_test.go`；确保 `go test ./...` 编译通过。

- [ ] **Step 4: 生成本地静态站点并本地端到端冒烟**

Run:
```powershell
go test ./... -count=1
.\build.ps1 -Version 1.2.0
# 确认 dist\sites\guizhouxinfu 已生成
```
启动本地临时服务（不加载 SSL）：`dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir dist\sites -base-url https://guizhouxinfu.com`，用 curl 验证 `/`、`/services`、404 `/nope`、静态资源、`/api/healthz`、`POST /api/contact`（合法 200/非法 422/GET 405）、`/api/unknown` 404 JSON、`/server/contact.js` 404；验证后停止进程。

- [ ] **Step 5: 运行全量测试与构建**

Run: `go fmt ./... && go vet ./... && go test ./... -count=1 && .\build.ps1 -Version 1.2.0`
Expected: 全部 PASS，三平台二进制与 `dist/sites/guizhouxinfu` 生成成功。

- [ ] **Step 6: 更新 README 并提交**

```bash
git add -A
git commit -m "feat: switch runtime to static multi-site server with goja APIs (v1.2.0)"
```

---

### Task 5: 部署到馨抚 ECS 并验证

**Files:**
- 服务器：`/mnt/app/website/xinfu-site`、`/mnt/app/website/sites/guizhouxinfu/**`、`/mnt/app/website/config.toml`
- 云端：自动 SSL/ALB 保持不变

- [ ] **Step 1: 打包并上传站点与二进制**

- 本地确认 `dist/sites/guizhouxinfu` 包含 `site.json`、`public/**`、`server/contact.js`；打包 `dist/sites/guizhouxinfu.tar.gz`（含顶层 `guizhouxinfu/` 目录）。
- `ssh_upload` 上传 `dist/xinfu-site-linux-amd64` → `/mnt/app/website/xinfu-site.new`；上传 `dist/sites/guizhouxinfu.tar.gz` → `/tmp/guizhouxinfu.tar.gz`。
- ECS：创建 `/mnt/app/website/sites`，解压 `/tmp/guizhouxinfu.tar.gz` 到 `/mnt/app/website/sites/`，确认 `/mnt/app/website/sites/guizhouxinfu/{site.json,public/index.html,server/contact.js}`，删除临时 tar。
- 更新 `/mnt/app/website/config.toml` 增加：
  ```toml
  [sites]
  root = "sites"
  ```
  保留 `[acme]`、`[alb]`、`[[certificates]]` 原样。

- [ ] **Step 2: 切换并重启服务**

- `chmod +x /mnt/app/website/xinfu-site.new && mv /mnt/app/website/xinfu-site.new /mnt/app/website/xinfu-site`；`systemctl restart xinfu-site`；等待 3 秒确认 active，日志无配置/站点/SSL 错误；`/api/healthz` 返回 `version:1.2.0`。
- 确认 `data/` 无新增 `leads.jsonl`（旧文件如存在保持不动）。

- [ ] **Step 3: 端到端验证**

- 页面：`https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200；`/` 含 ICP 备案号；`/nope` 返回 404 且为自定义 404 页面；HTTP 根路径返回 301 到 HTTPS。
- 静态安全：`/server/contact.js`、`/site.json`、`/static/` 返回 404，无目录列表；`/static/css/site.css` 返回 200 且长期缓存；HTML 无缓存。
- 接口：`POST https://guizhouxinfu.com/api/contact` 合法 JSON → 200 `{ok:true,id:"XF-..."}`；非法字段 → 422 且 fields；`GET /api/contact` → 405 `Allow: POST`；`GET /api/unknown` → 404 JSON；请求后服务器 `data/` 不产生留言文件。
- 自动 SSL：MCP `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 仍为 `29367949-cn-hangzhou`；`openssl s_client` 验证 `guizhouxinfu.com` / `www.guizhouxinfu.com` 返回泛域名证书。
- 多站点验证（本机回环）：临时创建 `/mnt/app/website/sites/tmp-test/{site.json,public/index.html}`（host `tmp-test.local`，default=false），`curl -H 'Host: tmp-test.local' http://127.0.0.1:8080/` 返回测试内容；清理该目录。

- [ ] **Step 4: 更新 README 验证记录并提交推送**

- 在 README 第 10 节更新为 v1.2.0 静态多站点/goja 验证结果（上述检查），记录多站点临时测试与接口不落盘。
- `git add README.md && git commit -m "docs: record static multi-site goja deployment verification"`；按用户要求推送。

---

## Self-Review 记录

- **Spec coverage:** 静态生成（Task 1）、多站点静态服务器（Task 2）、goja 运行时与联系表单 JS（Task 3）、配置/主程序/清理/build/README（Task 4）、部署验证（Task 5）覆盖全部章节；`/api/healthz`、HTTPS 重定向、自动 SSL 保持均有任务；无缺口。
- **Step scan:** 每步给出文件、签名或断言；实现步骤只给接口与行为约定，不粘贴完整实现体。
- **Type consistency:** `SiteMeta`/`SitePage`/`SiteSource`/`SiteRuntimeMeta`/`ServerConfig`/`SiteServer`/`staticSite`/`jsServer`/`jsHTTPResponse`/`AppConfig`/`SitesConfig` 在各任务接口中一致。
- **Review Focus:** 五条均映射到任务测试：生成器异常（Task 1）、静态安全/Host（Task 2）、goja 契约（Task 3）、联系表单不落盘/隐私（Task 3/4）、配置与部署兼容（Task 4/5）。
- **Proportion:** 计划聚焦接口、测试断言与关键值，不包含完整实现。
