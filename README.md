# 馨抚科技企业官网（Go 多站点静态托管 + 常驻站点 JS 渲染）

贵州馨抚网络科技有限公司贵阳第二分公司企业官网。项目采用**站点 JS 驱动页面渲染 + Go 多站点静态资源托管 + 常驻站点 JS 运行时**架构：

- 每个站点拥有独立源码目录 `sites/<id>/`（`site.toml`、根目录 `index.js`、服务端 JS 模块、`templates/`、`static/`、可选 `public/`），不共享模板；
- Go **不再在构建期渲染页面模板**，也不再生成 `[[pages]]` 页面、`sitemap.xml`、`robots.txt`；构建器只负责打包/复制 `index.js`、JS 模块、模板、静态资源并生成 `site.json`（含站点数据与资源版本）；
- 宿主启动时为每个站点加载一次根目录 `index.js` 并保持常驻 goja runtime；由 JS 在加载阶段注册 HTTP 路由、`app.notFound`、定时任务与静态文件目录；
- 页面（如首页、服务、关于、隐私、404）全部由 `index.js` 注册的路由处理器执行逻辑并调用 Go 提供的模板引擎方法 `ctx.render(templateName, data[, status])` 渲染 `templates/*.html`；
- 站点可以是纯静态文件（`index.js` 只调用 `app.static`），也可以是带动态路由/定时任务的站点；
- 支持站点内相对 `require` 模块、模板/JS 文件自动热重载、未知 Host 触发站点目录重扫；联系表单接口保持校验、返回参考编号且**不落盘**；
- 自动 SSL 证书管理（ACME DNS-01 + 阿里云 DNS/CAS/ALB，多证书/通配符）保持不变。

> **登记信息与合规口径**
> - 网站中的企业名称、统一社会信用代码、类型、负责人、成立日期、经营场所与经营范围，均依据用户提供的营业执照（副本）整理。
> - 服务内容严格对应登记经营范围：**24 项一般项目 + 6 项许可项目**。许可项目仅标注“经相关部门批准后方可开展”，不宣称已取得相应许可。
> - 营业执照未提供电话、邮箱与网址，因此网站**没有编造**这些信息；联系渠道为“办公地址 + 负责人 + 在线提交表单 + 高德地图搜索链接”。上线前如需补充，请修改站点配置/模板/页面模块后重新生成站点。
> - ICP 备案号为 **黔ICP备2026025921号-1**（配置于 `sites/guizhouxinfu/site.toml` 的 `[Company].ICP`），在所有页面页脚显示并链接至工信部备案系统 `https://beian.miit.gov.cn/`。
> - 网站未虚构客户案例、成立年限、团队规模或资质证书。
> - 在线表单仅做即时校验并返回参考编号，**不保存任何留言、不写磁盘**；联系页与隐私说明均明确说明不会保存或用于其他用途，详见第 11 节。

---

## 1. 功能与技术特点

- **构建器不渲染页面**：`site.toml` 只保留 `[site]` 与顶层数据；`templates/**`、`static/**`、可选 `public/**` 与 JS 模块按约定复制到产物；不再构建期生成页面 HTML、`sitemap.xml`、`robots.txt`。
- **常驻站点 JS 运行时**：每站点一个独立 goja runtime + 单事件循环；宿主启动时执行站点根目录 `index.js` 一次；全局变量、模块缓存与内存状态跨请求保留；站点间完全隔离。
- **JS 注册能力**：
  - 静态目录：`app.static(prefix, dir)`
  - HTTP 路由：`app.get/post/put/patch/delete/head/options/any(path, handler)`
  - 404 兜底：`app.notFound(handler)`
  - 定时任务：`app.every(ms, handler)` 与 5 段 `app.cron("分 时 日 月 周", handler)`
  - 站点数据/信息：`app.data`（`site.json.data` 的 JS 副本）、`app.baseURL`、`app.assetVersion`
- **运行时模板引擎**：Go 提供 `ctx.render(templateName, data[, status])`，使用 `html/template` 从站点 runtime 的 `templates/` 渲染；自动合并站点数据与 `BaseURL/AssetVersion/Year/Path/Canonical/OGImage` 基础变量；`JSONLD` 自动按安全 JS 注入；支持默认/自定义状态码（200–599）与 HTML 自动转义。
- **相对模块加载**：`require("./lib/contact")` 仅加载站点内相对 `.js` 文件（自动补 `.js` 或目录 `index.js`），支持 CommonJS 语义、模块缓存与循环引用；仅在加载阶段可用；不暴露 `fs`、网络、`process` 或 Node 内置模块。
- **自动热重载**：每站点后台轮询 `index.js`、依赖模块与 `templates/**`（默认 1 秒）；变化时构建全新 runtime，成功才替换并停止旧定时任务（先停旧再启新）；失败保留旧 runtime 与旧状态。未知 Host 触发站点目录重扫（默认最多每秒一次），新站点免重启发现。
- **静态文件安全**：静态目录完全由 JS 注册；`os.OpenRoot` 阻止路径穿越与符号链接逃逸；拒绝目录列表；`site.json`、根 `index.js`、`public/` 之外的所有 `.js` 服务端模块永不静态暴露；`/api`、`/api/*` 不进入静态回退。
- **静态生成器**：`xinfu-site -generate <siteDir> -out <outDir>` 校验 `site.toml` 与根 `index.js`，复制模板/静态/JS 模块并生成 `site.json`（含 `base_url`、`asset_version`、`data`）；不加载配置/凭证、不启动 HTTP、不访问网络。
- **联系表单不落盘**：`sites/guizhouxinfu/index.js` 通过 `require("./lib/contact")` 注册 `POST /api/contact`，返回 `XF-YYYYMMDD-XXXXXX` 参考编号；16KB 按 UTF-8 字节计算；无留言文件、无服务端限流。
- **安全与性能**：CSP 等安全响应头；文本响应自动 gzip；渲染页面默认 `Cache-Control: no-cache`；带内容指纹的 CSS/JS 长期缓存；HTTP→HTTPS 301/308 重定向（`/api/healthz` 豁免）。
- **SEO**：页面模板由 JS 传入 `Title/Desc/Canonical/JSONLD` 等；`/sitemap.xml`、`/robots.txt` 由站点 JS 路由动态输出（馨抚站点示例）。
- **品牌视觉与可访问性**：暖纸色、松柏绿与柿子橙的“山城质感 × 现代编辑设计”；语义化结构、跳到主内容、可见焦点、表单错误 `aria-live`、移动端导航、`prefers-reduced-motion`；运行时**不请求任何外部图片 / 字体 / 脚本**。
- **中文字体子集**：思源宋体 / 思源黑体（Noto Serif SC / Noto Sans SC）与 Instrument Serif 按站点实际用字分块生成 woff2，约 610 KB，随站点静态目录发布。
- **自动 SSL**：使用 `golang.org/x/crypto/acme` 与阿里云接口完成 DNS-01 签发、CAS 上传、ALB 默认/扩展（SNI）证书维护与自动续期。
- **运维**：优雅关闭（SIGINT / SIGTERM，停止站点 watcher、事件循环与定时任务）、`/api/healthz` 健康检查、跨平台静态编译（`CGO_ENABLED=0`）。

---

## 2. 页面与接口一览（`guizhouxinfu` 站点，全部由 JS 路由渲染）

| 路径 | 类型 | 说明 |
| --- | --- | --- |
| `/` | JS 路由 → `home.html` | 首页：品牌 Hero、关于速览、六大服务 Bento 网格、工作方式、合作流程、CTA |
| `/services` | JS 路由 → `services.html` | 服务矩阵：粘性快速定位导航 + 六项服务详情 + 许可项目提示 |
| `/about` | JS 路由 → `about.html` | 关于我们：公司简介、品牌释义（馨 / 抚 / 数）、价值观、营业执照登记信息卡 |
| `/scope` | JS 路由 → `scope.html` | 经营范围：24 项一般项目（按方向归类）、6 项许可项目、登记原文复制、免责声明 |
| `/contact` | JS 路由 → `contact.html` | 联系我们：办公地址、负责人、地图搜索、项目咨询表单（仅即时校验、不保存）、常见问题 |
| `/privacy` | JS 路由 → `privacy.html` | 隐私说明：表单仅用于提交时的即时校验处理，不会保存或用于其他用途 |
| 其他 GET/HEAD 路径 | `app.notFound` → `404.html` | 由 `lib/pages.js` 的 notFound 处理器渲染 `404.html` 并返回 HTTP 404 |
| `/sitemap.xml` | JS 路由 | 输出 6 个页面的 XML sitemap（`application/xml; charset=utf-8`），不含 `/404`、`/api` |
| `/robots.txt` | JS 路由 | `User-agent: *` / `Allow: /` / `Disallow: /api/` / `Sitemap: <base>/sitemap.xml` |
| `/api/healthz` | 宿主保留接口 | 返回 `{"ok":true,"service":"xinfu-site","version":"...","time":"..."}`，HTTPS 重定向豁免 |
| `/api/contact` | JS 路由（`POST`） | 由 `lib/contact.js` 校验并返回参考编号；不保存留言、不写磁盘 |

---

## 3. 目录结构

### 3.1 仓库源目录

```text
.
├── main.go                      # 入口：参数（含 -generate/-out/-sites-dir）、HTTP 服务、SSL 协程、优雅关闭
├── sitegen.go                   # 站点打包器：site.toml 校验、模板/静态/JS 模块复制、site.json（data/asset_version）
├── runtime.go                   # 常驻站点 runtime：事件循环、app 注册、路由、ctx/响应、静态目录、热重载
├── templates.go                 # 运行时 html/template 加载与渲染（ctx.render）
├── jsrequire.go                 # 站点内相对 require 模块加载器
├── jsscheduler.go               # 5 段 cron 解析/Next 与定时任务校验
├── server.go                    # 多站点 Host 路由、registry 重扫/并发加载、healthz
├── middleware.go                # 安全响应头、gzip、HTTP→HTTPS 重定向、base-url 规范化、JSON 输出
├── config.go                    # config.toml 解析、多证书配置、[sites].root、SSL/Root 解析
├── aliyun.go / aliyun_test.go   # 阿里云 RPC 客户端（DNS/CAS/ALB）及测试
├── acme.go / acme_test.go       # ACME DNS-01 证书签发及测试
├── ssl.go / ssl_test.go         # SSL 状态机、多证书续期与 ALB 默认/扩展证书同步及测试
├── *_test.go                    # 生成器、runtime、模板、require、cron、服务器、Xinfu、联系表单、配置测试
├── go.mod / go.sum
├── build.ps1                    # 一键构建三平台二进制并生成所有站点到 dist/sites/<id>
├── scripts/
│   └── fetch-fonts.mjs          # 按站点实际用字抓取并生成字体子集（需 Node 18+ 与外网，仅维护字体时使用）
├── sites/
│   └── guizhouxinfu/            # 独立站点源（不与其他站点共享模板）
│       ├── site.toml            # [site] 元数据 + 顶层站点数据（无 [[pages]]）
│       ├── index.js             # 服务端 JS 唯一入口（站点根目录，必须存在）
│       ├── lib/
│       │   ├── contact.js       # 联系表单处理模块（仅校验、不落盘）
│       │   └── pages.js         # 页面/404/sitemap/robots 路由元数据与处理器
│       ├── templates/           # 页面模板（layout.html 与各页面 .html）
│       └── static/              # css/js/fonts/img（生成到 public/static）
├── docs/superpowers/            # 设计文档与实现计划
├── dist/                        # 构建输出（三平台二进制 + dist/sites/<id> 站点产物）
└── README.md
```

### 3.2 运行时站点目录

```text
<mnt/app/website>/                 # 部署根目录示例
├── xinfu-site                     # Go 二进制
├── config.toml                    # 应用配置（与二进制同目录，默认自动读取；不要放 /etc）
├── aliyun.env                     # 阿里云 AK/SK（0600，仅自动 SSL 需要）
├── data/                          # 仅自动 SSL 数据（ssl-state.json、acme-account.key）
└── sites/
    └── guizhouxinfu/
        ├── site.json              # id/hosts/default/base_url/asset_version/data
        ├── index.js               # 服务端 JS 入口（永不静态暴露）
        ├── lib/
        │   ├── contact.js         # 服务端模块
        │   └── pages.js           # 页面路由处理器与元数据
        ├── templates/             # Go html/template 模板（供 ctx.render 使用，永不静态暴露）
        │   ├── layout.html
        │   ├── home.html
        │   ├── services.html
        │   ├── about.html
        │   ├── scope.html
        │   ├── contact.html
        │   ├── privacy.html
        │   └── 404.html
        └── public/
            └── static/            # 前端静态资源（由 index.js 注册 app.static("/static", "public/static")）
                ├── css/ js/ fonts/ img/ ...
```

---

## 4. 本地运行与生成

要求：**Go 1.24 及以上**（开发与测试环境：Go 1.27.1，Windows 11）。运行与部署无需 Node.js。

### 4.1 生成站点

```powershell
# 生成单个站点（输出目录不能与站点源目录相同或互为父子目录）
go run . -generate sites\guizhouxinfu -out .\.tmp\sites\guizhouxinfu
```

生成后启动本地服务（不加载配置/凭证即可运行）：

```powershell
go run . -addr 127.0.0.1:18086 -sites-dir .\.tmp\sites -base-url http://127.0.0.1:18086
```

打开 <http://127.0.0.1:18086>。也可以使用构建产物：

```powershell
.\build.ps1 -Version 1.4.0
.\dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir .\dist\sites -base-url https://guizhouxinfu.com
```

> 运行模式会创建 `-data` 指定的目录（默认 `data`），仅保存自动 SSL 的证书状态与 ACME 账户密钥，不保存留言。

### 4.2 生成器行为

- 输出结构：
  - `site.json`：`id`、`hosts`、`default`、`base_url`、`asset_version`、`data`（`site.toml` 顶层数据的 JSON）；
  - 站点根 `index.js` 与所有服务端 JS 模块（站点源中除 `templates/`、`static/`、`public/` 外的 `.js`，保持相对路径，拒绝符号链接/特殊文件）；
  - `templates/**`：原样复制（可不存在/为空；只允许普通 `.html` 文件，发现非 `.html`/符号链接/特殊文件报错）；
  - `public/**`：源 `static/**` 复制到 `public/static/**`（若存在），可选源 `public/**` 原样复制到 `public/**`（若存在）；两源输出路径冲突报错；
  - 不生成页面 HTML、`sitemap.xml`、`robots.txt`（由站点 JS 路由或源 `public/` 提供）。
- `asset_version`：完成复制后对 `public/**` 全部文件按相对路径排序计算 SHA-256 前 10 位十六进制，写入 `site.json`；模板通过 `{{.AssetVersion}}` 使用。
- 必需站点根目录 `index.js`（普通文件，缺失报错）；`site.toml` 出现 `[[pages]]` 报错并提示改用 JS 路由与模板渲染。
- 校验：非法/重复 Host、`base_url` 非法或末尾 `/`、保留字段冲突、TOML 未知 `[site]` 字段、模板目录非 `.html`、静态输出路径冲突等返回错误并非零退出。
- 输出使用临时目录替换旧输出，失败保留旧输出；输出根目录权限 `0755`（Unix）。
- 生成模式不读取 `config.toml`、不读取凭证、不启动 HTTP、不访问网络。

---

## 5. 站点源格式 `site.toml`

`site.toml` 只包含 `[site]` 元数据与顶层站点数据（供 `app.data` 与模板自动合并使用），不再有 `[[pages]]`：

```toml
[site]
id = "guizhouxinfu"                 # ^[a-z0-9][a-z0-9_-]{0,31}$
hosts = ["guizhouxinfu.com", "www.guizhouxinfu.com"]
base_url = "https://guizhouxinfu.com"   # 以 http(s):// 开头，不能以 / 结尾
default = true                      # 未知 Host 的兜底站点；多个站点时最多一个 true

[Company]
Name = "贵州馨抚网络科技有限公司贵阳第二分公司"
ICP = "黔ICP备2026025921号-1"
# ... 其他公司字段

[[Services]]
ID = "software"
Title = "软件定制与系统集成"
# ... Steps、Principles、Values、BrandChars、ScopeGroups 等顶层数据
```

约束说明：

- `[site]` 只允许 `id`、`hosts`、`base_url`、`default`；未知字段报错；出现 `[[pages]]` 报错。
- `hosts` 至少一项，必须是不带协议/端口/通配符的合法域名，自动转小写并去末尾 `.`，重复报错。
- 顶层数据键不能与模板保留字段冲突：`Title, Desc, Path, Canonical, BaseURL, AssetVersion, BodyClass, JSONLD, Year, OGImage`。
- 页面路由、页面标题/描述/JSON-LD、模板选择全部在站点 JS（如 `lib/pages.js`）中定义；模板通过 `{{.Company.Name}}`、`{{range .Services}}` 等访问站点数据与页面数据。

---

## 6. 站点服务端 JS（`index.js`）与模板引擎

### 6.1 入口与模块

- 入口固定为站点根目录 `index.js`，宿主在站点加载/重载时执行一次；之后的 HTTP 请求与定时任务复用同一个 runtime 与内存状态。
- 站点根目录及子目录的 `.js` 文件均可被相对 `require` 加载：

```js
// sites/guizhouxinfu/index.js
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

- `require` 规则：
  - 仅接受 `./` 或 `../` 相对路径（禁止裸模块名、绝对路径、URL、Node 内置模块名）；
  - 解析顺序：精确 `.js` 文件 → `<路径>.js` → `<路径>/index.js`；
  - 仅加载 `.js` 普通文件，解析后（含符号链接真实路径）必须位于站点根目录内；
  - CommonJS：支持 `module.exports = ...` 与 `exports.foo = ...`；每个 runtime 模块缓存，顶层只执行一次；循环引用返回已缓存的部分 `exports`；
  - **仅在加载阶段可用**（`index.js` 与模块顶层执行期间），请求处理器/定时任务中调用抛出错误。
- 不暴露 `process`、`Buffer`、`fs`、网络 API、持久化 API、`setTimeout`/`setInterval`、Node 内置模块、`__filename`/`__dirname`。

### 6.2 全局 `app` API

所有注册方法仅在加载阶段可用；加载完成后在处理器或定时任务中再次调用会抛错。

#### `app.data`、`app.baseURL`、`app.assetVersion`

- `app.data`：`site.json.data` 的 JS 对象副本（来自 `site.toml` 顶层数据）；JS 修改不会回写 Go 模板数据。
- `app.baseURL`：`site.json.base_url` 字符串。
- `app.assetVersion`：`site.json.asset_version` 字符串。

#### 静态目录：`app.static(prefix, dir)`

- `prefix` 必须以 `/` 开头；支持 `/` 或 `/static` 等，不允许 `?`、`#`、`\`、NUL、`..`、`//` 或 `/api` 前缀；末尾 `/` 自动规范移除。
- `dir` 为相对站点根目录的目录路径；拒绝空串、绝对路径、反斜杠、`..` 越界；目录必须存在且为文件夹，解析符号链接后仍在站点根目录内。
- 允许注册多个前缀；重复前缀为加载错误；请求按**最长前缀优先**匹配，按路径边界匹配（`/static` 不匹配 `/static2`）；命中后只在该目录内解析，不回退到更短前缀。
- 宿主**不隐式挂载 `public/`**；纯静态站点也必须注册静态目录（如 `app.static("/", "public")`），动态站点可只注册资源目录（如 `app.static("/static", "public/static")`）。
- 静态解析支持 clean URL（`/services` 与 `/services/` → `services/index.html`）、`index.html`、现有缓存/内容类型策略；只允许 `GET`/`HEAD`（其他方法 405 `Allow: GET, HEAD`）；禁止目录列表。
- 安全：使用 Go 1.24 `os.OpenRoot`（阻止符号链接/`..` 逃逸）；拒绝反斜杠、NUL、任意 `..` 段；`site.json`、根 `index.js`、`public/` 之外的所有 `.js` 服务端模块永不静态暴露（即使 JS 注册 `app.static("/", ".")`）。

#### HTTP 路由

- 注册：`app.get`、`app.post`、`app.put`、`app.patch`、`app.delete`、`app.head`、`app.options`、`app.any`，签名 `(path, handler)`。
- `path` 以 `/` 开头，不允许 `?`、`#`、`\`、NUL、`..` 段；只支持**精确路径匹配**（不支持 `:param`、通配符或正则）。
- `/api/healthz` 为宿主保留路径，JS 注册该路径报错。
- 同一方法 + 路径重复注册报错；`any` 作为所有方法兜底，具体方法优先于 `any`。
- 优先级：宿主 `/api/healthz` > 精确方法处理器 > `any` 处理器 > 静态目录 > `app.notFound` > 根静态 404.html / 纯文本 404。
- 方法不匹配（路径已注册但无该方法和 `any`）：405 JSON `{"ok":false,"error":"不支持的请求方法"}`，`Allow` 列出已注册方法（存在 `GET` 时包含 `HEAD`）。
- `HEAD`：优先 `head` 处理器；没有则回退 `get` 处理器并抑制响应 body；再回退 `any`。
- `/api`、`/api/*` 保留给路由，不进入静态回退；未命中返回 404 JSON `{"ok":false,"error":"接口不存在"}`。
- 非 `/api` 的 `GET`/`HEAD` 未命中路由与静态目录时，若有 `app.notFound` 处理器则调用它；否则回退根静态挂载 `404.html`（HTTP 404、`text/html; charset=utf-8`、`Cache-Control: no-cache`，HEAD 无 body），没有则纯文本 404。非 GET/HEAD 的非 API 未匹配请求保持 405 `Allow: GET, HEAD`。

#### 404 处理器：`app.notFound(handler)`

- 加载阶段注册且仅允许注册一个函数；重复注册/非函数/运行期注册报错。
- 在非 `/api` 的 GET/HEAD 请求未命中任何路由与静态文件时调用，遵循与其他处理器相同的 `ctx`、响应助手、状态码、2 秒超时与错误语义。
- 典型用法：`app.notFound(function (ctx) { return ctx.render("404.html", { Title: "页面未找到" }, 404); });`
- 热重载时随新 runtime 重新注册（失败保留旧 runtime 与旧 notFound）。
- `/api/*` 未命中不调用 notFound（固定 JSON 404）。

#### 请求处理器 `handler(ctx)`

`ctx` 字段：

| 字段 | 说明 |
| --- | --- |
| `method` | 大写请求方法，如 `GET`、`POST` |
| `path` | 请求路径，如 `/contact`、`/api/contact` |
| `host` | 规范化 Host（小写、去端口） |
| `headers` | 小写键 → 字符串；同名多值以 `, ` 连接 |
| `query` | 查询参数键 → 首个值字符串 |
| `body` | `Content-Type` 为 `application/json` 且解析成功时为解析后的 JS 值；空体、非 JSON 或解析失败时为 `null` |
| `bodyText` | 原始请求体文本（受宿主 64KB 上限约束） |
| `bodyError` | JSON 解析失败时的错误字符串，否则为空字符串 |
| `ctx.render(templateName, data[, status])` | 用 Go 模板引擎渲染 `templates/` 下的模板并返回 HTML 响应（详见 6.3） |
| `ctx.json(status, value[, headers])` | 返回 JSON 响应；默认 `Content-Type: application/json; charset=utf-8`、`Cache-Control: no-store`；`headers` 为可选 JS 对象，可补充/覆盖响应头 |
| `ctx.text(status, text[, headers])` | 返回文本响应；默认 `Content-Type: text/plain; charset=utf-8`、`Cache-Control: no-store`；`headers` 可覆盖（如 sitemap 设置 `application/xml`） |

返回值：

- 返回 `ctx.render` / `ctx.json` / `ctx.text` 响应对象 → 按该响应发送；
- 返回普通 JS 对象/数组/字符串/数字/布尔 → 作为 200 JSON 发送；
- 返回 `undefined` / `null` → 204 No Content；
- 状态码只允许 `200..599`；越界视为处理器错误，返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。

### 6.3 模板渲染 `ctx.render(templateName, data[, status])`

- `templateName` 必须是 `templates/` 下 `.html` 模板的基本文件名（如 `"home.html"`）；不允许路径分隔符、`\`、NUL、`..`；模板不存在返回 500 JSON `接口处理失败` 并记录 ERROR（站点/路由/模板名）。
- `data` 可选 JS 对象（省略/`undefined`/`null` 视为空对象；非对象返回 500 错误并记录 ERROR）。
- `status` 可选，默认 200；提供时必须是 `200..599` 整数（如 404 页面传 404）。
- 模板数据合并顺序（后者覆盖前者）：
  1. `site.json.data` 站点数据；
  2. 自动基础变量：`BaseURL`=`site.json.base_url`；`AssetVersion`=`site.json.asset_version`；`Year`=服务器当前年份；`Path`=请求 `ctx.path`；`Canonical`=`BaseURL + Path`（`BaseURL` 为空时为 `Path`）；`OGImage`=`BaseURL + "/static/img/og-cover.png"`（`BaseURL` 为空时为 `/static/img/og-cover.png`）；
  3. 处理器传入的 `data`。
- `JSONLD` 字段：若存在且非 null，字符串原样转为 `template.JS`，对象/数组经 JSON 序列化后转为 `template.JS` 注入 `<script type="application/ld+json">`；其他字段保持 `html/template` 自动转义。
- 默认响应：`Content-Type: text/html; charset=utf-8`、`Cache-Control: no-cache`；模板执行错误记录 ERROR 并返回 500 JSON `接口处理失败`。
- 模板文件不在静态目录中，不会被静态访问；模板变更由站点 watcher 监视并触发热重载（成功替换，解析失败保留旧 runtime/旧页面）。

页面处理器示例（`sites/guizhouxinfu/lib/pages.js`）：

```js
function page(template, data) {
  return function (ctx) { return ctx.render(template, data); };
}
exports.home = page("home.html", {
  Title: "馨抚科技 · 让技术有温度，让增长有回响 | 贵阳企业数字化服务",
  Desc: "……",
  BodyClass: "page-home",
  JSONLD: ORG_JSONLD
});
exports.sitemap = function (ctx) {
  var base = String(app.baseURL || "").replace(/\/+$/, "");
  var xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset ...>...";
  return ctx.text(200, xml, { "Content-Type": "application/xml; charset=utf-8" });
};
```

### 6.4 定时任务

- `app.every(ms, handler)`：`ms` 必须为大于等于 1 的有限整数（毫秒），`handler` 必须为函数；注册后经过 `ms` 首次执行，之后每隔 `ms` 执行一次。
- `app.cron("分 时 日 月 周", handler)`：
  - 5 段本地时间 cron：`分 0-59`、`时 0-23`、`日 1-31`、`月 1-12`、`周 0-7`（`0`/`7` 均为周日）；
  - 支持 `*`、逗号列表、范围 `a-b`、步长 `*/n` / `a-b/n`；字段以 `*` 开头（含 `*/n`）按 Vixie cron 视为不限制；
  - `日` 与 `周` 均被限制时满足任一即触发（Vixie cron 语义）；非法表达式注册报错；无法匹配的表达式不触发。
- 回调无参数（需要时间可用 `new Date()`），返回值忽略；与请求在同一站点事件循环串行执行，不重叠；单次执行超时 2 秒，超时或异常记录 ERROR 后继续后续调度。
- 热重载/停止时旧 runtime 的全部定时任务被取消，先停止旧 runtime 再启动新 runtime 定时任务。

### 6.5 执行隔离、超时与错误

- 每个请求的 JS 处理器与定时任务都在该站点事件循环中执行，同一 runtime 不会并发执行。
- 请求体上限 64KB：超出返回 413 JSON `{"ok":false,"error":"请求内容过大"}`，处理器不会执行。
- 处理器单次执行超时 2 秒：`vm.Interrupt` 中断并返回 504 JSON `{"ok":false,"error":"接口处理超时"}`；中断与完成有互斥握手，避免污染下一次请求或定时任务。
- 未捕获异常/返回值 getter 或 Proxy 抛错/序列化失败/非法状态码：记录 ERROR（站点、路由、错误信息，不记录请求体/响应体），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。
- 提供 `console.log/info/warn/error`，映射到宿主 `slog`（带 `site`、`phase`、`route`/`task` 与消息；不自动记录请求/响应体）。
- 站点加载/重载脚本同样受 2 秒超时限制；加载失败（缺少 index.js、JS 编译/执行错误、模板解析错误、注册校验失败）记录 ERROR，站点保留 Host 映射但不可用：`/api/*` 返回 500 JSON `{"ok":false,"error":"站点服务不可用"}`，其他路径返回 500 纯文本 `站点服务暂不可用`；不影响其他站点。

### 6.6 自动热重载与站点发现

- 每站点后台每 1 秒轮询 `index.js`、已加载/尝试加载过的模块文件与 `templates/**` 文件是否存在及其 `ModTime`/`Size`；
  - 变化后在全新 runtime 解析模板并执行新 `index.js`；**成功才替换**并停止旧事件循环/旧定时任务；新请求使用新 runtime/新模板；
  - 失败（语法/顶层抛错/模块缺失/模板解析失败/注册校验失败/超时）记录 ERROR，**保留旧 runtime、旧路由、旧静态目录、旧模板、旧定时器和旧内存状态**，同一文件状态不会每秒重复报错，直到文件再次变化；
  - 模板/模块新增、删除、缺失文件出现后按文件变化重试。
- 未知 Host 触发站点目录重扫，最多每 1 秒一次（并发未知 Host 共享一次扫描）：
  - 扫描/加载/停止新站点 runtime 在 registry 写锁外执行，不阻塞已有 Host 的请求；
  - 发现新站点目录时加载其 runtime（成功或失败均建立 Host 映射；失败站点可按文件变化热重载恢复）；
  - 已存在且目录未变的站点保留当前 runtime 与内存状态，不会因重扫重置；
  - 被删除的站点停止 runtime、定时任务与 watcher 并从映射移除；
  - `site.json` 严格校验：`id` 必须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`，`hosts` 非空且为合法非通配符域名；重复 `id`/重复 Host/多个 `default=true` 先到生效并记录 ERROR；无效站点记录 ERROR 并跳过，不创建泄漏 runtime；
  - 未匹配 Host 且有默认站点时使用默认站点，否则静态请求 404、`/api/*` 404 JSON。

---

## 7. 构建

### 7.1 一键构建（推荐）

```powershell
# Windows PowerShell（在项目根目录执行）
.\build.ps1 -Version 1.4.0
```

脚本会：

1. 以 `CGO_ENABLED=0`、`-trimpath`、`-s -w` 构建三个平台二进制；
2. 清空并遍历 `sites\*` 中含 `site.toml` 的目录，使用 `dist\xinfu-site-windows-amd64.exe -generate sites\<id> -out dist\sites\<id>` 生成每个站点。

| 文件 | 目标平台 |
| --- | --- |
| `dist/xinfu-site-windows-amd64.exe` | Windows x64 |
| `dist/xinfu-site-linux-amd64` | Linux x64（常见云服务器） |
| `dist/xinfu-site-linux-arm64` | Linux ARM64（ARM 云主机） |
| `dist/sites/<id>/` | 每个站点的运行产物（`site.json`、`index.js`、JS 模块、`templates/`、`public/`） |

### 7.2 手动构建与生成

```bash
# 当前平台二进制
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -X main.version=1.4.0" -o xinfu-site .

# Linux amd64 交叉编译
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 \
  go build -trimpath -ldflags "-s -w -X main.version=1.4.0" -o dist/xinfu-site-linux-amd64 .

# 生成站点
./xinfu-site -generate sites/guizhouxinfu -out dist/sites/guizhouxinfu
```

> 修改模板、样式、JS 模块、字体、图片、页面处理器或 `site.toml` 时：重新执行 `-generate`（或 `build.ps1`）并上传站点目录即可，**不需要重新编译/上传二进制**。修改 Go 代码（runtime、模板引擎、require、调度器、SSL 等）时才需要重新构建二进制。

---

## 8. 配置项

命令行参数优先于环境变量：

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-addr` | `XF_ADDR` | `:8080` | HTTP 监听地址 |
| `-data` | `XF_DATA_DIR` | `data` | 自动 SSL 数据目录（保存 `ssl-state.json`、`acme-account.key`；不保存留言） |
| `-base-url` | `XF_BASE_URL` | 空 | 对外访问地址，例如 `https://guizhouxinfu.com`；去首尾空白与末尾 `/`，非空时必须为合法 `http(s)://`（不含路径/查询/锚点），非法时启动记录 ERROR 并退出（退出码 1）。以 `https://` 开头时启用 HTTP→HTTPS 重定向 |
| `-sites-dir` | `XF_SITES_DIR` | 空 | 站点根目录覆盖项（优先级最高）；未设置时读取 `config.toml` 的 `[sites].root`，无配置时默认 `<可执行文件目录>/sites` |
| `-trust-proxy` | `XF_TRUST_PROXY` | `false` | 保留兼容参数（当前无服务端限流，不使用客户端 IP） |
| `-generate` | — | 空 | 静态生成模式：站点源目录（需同时指定 `-out`） |
| `-out` | — | 空 | 静态生成模式：输出目录 |
| `-config` | `XF_CONFIG` | 空 | 应用配置文件路径；未指定时读取**可执行文件同目录**的 `config.toml` |
| `-ssl-domain` | `XF_SSL_DOMAIN` | 空 | 旧版兼容：仅在无 `config.toml` 时生效，自动 SSL 主域名（同时覆盖 `www.<域名>`） |
| `-ssl-email` | `XF_SSL_EMAIL` | 空 | 旧版兼容：Let's Encrypt 账户联系邮箱，可选 |
| `-alb-listener-id` | `XF_ALB_LISTENER_ID` | 空 | 旧版兼容：自动更新默认证书的 ALB HTTPS 监听 ID；留空时只签发并上传 CAS |
| `-ssl-region` | `XF_SSL_REGION` | `cn-hangzhou` | 旧版兼容：阿里云地域 |
| `-ssl-acme-directory` | `XF_SSL_ACME_DIRECTORY` | 空 | 旧版兼容：ACME 目录地址；为空使用 Let's Encrypt 生产环境 |
| `-version` | — | — | 打印版本号后退出（优先于 `-generate`） |

自动 SSL 还需要环境变量凭证（不通过命令行参数传递；AK/SK 不写入 `config.toml` 或仓库）：

- `ALIBABA_CLOUD_ACCESS_KEY_ID`
- `ALIBABA_CLOUD_ACCESS_KEY_SECRET`

### 8.1 `config.toml`

应用级 TOML 配置文件，默认放在**可执行文件同目录**（线上为 `/mnt/app/website/config.toml`），**不要放到 `/etc`**。包含站点根目录配置与自动 SSL 配置：

```toml
[sites]
root = "sites"                      # 相对路径相对于 config.toml 所在目录；省略时默认 "sites"

[acme]
# email = "admin@example.com"
# directory = ""                    # 留空 = Let's Encrypt 生产；测试可填 Staging
region = "cn-hangzhou"

[alb]
listener_id = "lsn-5rt44j9d9ib4xkqjse"

[[certificates]]
name = "wildcard"
domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
```

配置解析规则：

- 未知字段（包括 `[sites]`、`[acme]`、`[alb]`、`[[certificates]]`）报错。
- 配置文件解析/校验失败：记录 ERROR 日志；SSL 跳过自动管理，站点根目录回退默认 `<可执行文件目录>/sites`，**静态站点仍继续启动**。
- `[[certificates]]` 可以为空或省略：此时自动 SSL 关闭（配置了 `listener_id` 但 0 个证书也按无 SSL 处理）。
- 站点根目录优先级：`-sites-dir` / `XF_SITES_DIR` → `-config` / 同目录 `config.toml` 的 `[sites].root`（相对配置文件目录）→ 无配置时 `<可执行文件目录>/sites`。
- 读取优先级（自动 SSL）：`-config` 指定路径 → 可执行文件同目录 `config.toml` → 无配置文件时回退旧 `-ssl-domain` 单证书参数 → 都没有则关闭自动 SSL。

---

## 9. 多站点运行行为

- **启动加载**：NewSiteServer 在开始监听前扫描 `<sites-root>/*/site.json`，为每个站点创建 runtime 并执行根目录 `index.js`（同时解析 `templates/**`）。
- **Host 匹配**：请求 `Host` 规范化为小写、去端口、去末尾 `.` 后匹配 `site.json.hosts`。
  - 匹配成功：由该站点 runtime 处理请求；
  - 未匹配：触发站点目录重扫（默认最多每秒一次）；仍无匹配则使用 `default = true` 站点；没有默认站点时静态返回 404、`/api/*` 返回 404 JSON。
- **静态文件**：完全由站点 JS 的 `app.static` 注册；不注册静态目录的站点静态请求走路由/notFound/404；`/api/healthz` 宿主保留。
- **共享中间件**：安全响应头（CSP、`X-Content-Type-Options`、`X-Frame-Options`、`Referrer-Policy`、`Permissions-Policy`）；可压缩文本响应自动 gzip；`-base-url` 为 `https://` 且 `X-Forwarded-Proto: http` 时，除 `/api/healthz` 外的请求 301（GET/HEAD）或 308（其他方法）跳转 HTTPS。
- **健康检查**：`GET/HEAD /api/healthz` 由宿主处理（站点 JS 注册该路径会被拒绝）；其他方法 405 `Allow: GET, HEAD`。
- **缓存策略**：JS 渲染 HTML 响应默认 `Cache-Control: no-cache`；静态 HTML `no-cache`；CSS/JS `public, max-age=31536000, immutable`；`sitemap.xml`/`robots.txt` 由 JS 路由按需设置（默认 `no-store` 或文本响应默认 `no-store`，如需缓存可由响应头覆盖）；图片/字体等 `public, max-age=604800`。

### 9.1 新增/部署一个站点

无需修改 Go 二进制：

1. 新建独立目录 `sites/<id>/`：`site.toml`（仅 `[site]` + 顶层数据）、根 `index.js`、可选 JS 模块、可选 `templates/*.html`、可选 `static/**`（→ `public/static/**`）与可选 `public/**`（静态文件）。
2. 纯静态站点：`index.js` 只需 `app.static("/", "public");`；动态站点在 `index.js` 注册路由，用 `ctx.render` 渲染模板，可按需注册 `app.every`/`app.cron`/`app.notFound`。
3. 生成并上传：
   ```powershell
   .\build.ps1 -Version 1.4.0
   # 或仅生成该站点：
   go run . -generate sites\<id> -out dist\sites\<id>
   ```
   将 `dist/sites/<id>/` 整体上传到服务器 `<sites-root>/<id>/`（线上为 `/mnt/app/website/sites/<id>/`）。
4. 域名与证书：将新域名解析到 ALB，并在 `config.toml` 的 `[[certificates]]` 中补充域名（或新建证书目标）以覆盖新 Host；等待自动 SSL 检查或重启服务。
5. 新站点目录上传后，未知 Host 请求触发重扫即可发现并加载（默认节流 1 秒）；重启 `xinfu-site` 也可立即生效。
6. 验证：`curl -H 'Host: <新域名>' http://127.0.0.1:8080/` 与 `/api/healthz`。
7. 移除站点：删除 `<sites-root>/<id>/site.json`（或整个目录）后触发未知 Host 重扫（或重启服务），对应 runtime/watcher/定时任务停止；如证书已不需要，同步调整 `config.toml`。

---

## 10. 站点数据流

```text
sites/<id>/site.toml + templates/ + static/ + public/ + index.js + lib/*.js
        │  xinfu-site -generate sites/<id> -out <out>
        ▼
<out>/site.json{id,hosts,default,base_url,asset_version,data}
      + index.js + JS 模块 + templates/ + public/{static/**, ...}
        │  部署到 <sites-root>/<id>/
        ▼
宿主启动：扫描 site.json → 创建站点 runtime → 解析 templates/*.html → 执行 index.js
        │  app.static / app.get... / app.notFound / app.every / app.cron
        ▼
请求 → Host 匹配站点 → 路由处理器（事件循环 + goja）
        │  ctx.render(template, data[, status]) → Go html/template
        │  app.data + 自动 BaseURL/AssetVersion/Year/Path/Canonical/OGImage + data
        ▼
HTML 响应；未命中路由/静态 → app.notFound → 404.html 或根静态 404.html/纯文本 404
定时任务 → 站点事件循环串行执行 → 异常/超时日志 → 继续下一次调度
```

---

## 11. 联系表单接口（`sites/guizhouxinfu/index.js` + `lib/contact.js`）

`POST /api/contact`，`Content-Type: application/json`，脚本自身上限 16KB（按 UTF-8 字节计算；宿主总上限 64KB）：

```json
{
  "name": "张先生",
  "company": "某某企业",
  "phone": "13800138000",
  "email": "zhang@example.com",
  "interest": "软件定制与系统集成",
  "message": "我们希望升级企业官网，并配套做一轮品牌推广。",
  "consent": true,
  "website": ""
}
```

- 字段校验规则与前端一致：
  - `name` 必填，1–40 字；`company` ≤ 100 字；
  - `phone` 仅允许 `0-9 + ( ) 空格 -`，含 6–20 位数字，长度 ≤ 24；`email` 合法邮箱格式，长度 ≤ 120；
  - `phone` 与 `email` 至少填写一项（错误键为 `contact`）；
  - `interest` 必须为下拉选项之一（`软件定制与系统集成`、`数据服务与技术咨询`、`数字营销与广告传播`、`数字文创与内容服务`、`企业咨询与教育培训`、`会展活动与综合策划`、`许可项目咨询`、`其他合作`）；
  - `message` 10–2000 字；`consent` 必须为 `true`。
- `website` 为蜜罐字段：非空时直接返回成功编号（不校验其他字段、不落盘）。
- 成功：`200 {"ok":true,"id":"XF-YYYYMMDD-XXXXXX"}`。
- 校验失败：`422 {"ok":false,"error":"请检查表单中标出的内容。","fields":{...}}`。
- 请求格式错误 / 非法 JSON / 非对象 / 未知字段 / 字段类型错误：`400 {"ok":false,"error":"请求格式有误，请刷新页面后重试。"}`。
- 超过 16KB（UTF-8 字节）：`413 {"ok":false,"error":"提交内容过长，请精简后重试。"}`。
- 非 POST 方法（如 `GET /api/contact`）：宿主返回 `405`，`Allow: POST`。
- **不保存任何留言，不写入磁盘**；没有 `leads.jsonl`、没有存储失败与提交限流（接口无状态）。如需防刷，可在 ALB/WAF 或接入层处理。
- 联系页面、隐私说明与页面 metadata 已同步：表单内容仅用于提交时的即时校验处理，不会保存或用于其他用途；联系页不再承诺“已记录/会尽快联系/预约到访”，成功面板提示校验通过并展示参考编号；隐私说明不再引导通过表单提交隐私/未成年人请求或承诺经表单处理，改为办公地址/负责人。

---

## 12. 自动 SSL 证书（ACME + 阿里云 DNS/CAS/ALB）

程序内置多证书自动管理（`config.go` / `acme.go` / `ssl.go` / `aliyun.go`）：使用 Let's Encrypt ACME DNS-01 签发证书，调用阿里云接口增删验证 TXT 记录、上传证书到 CAS，并自动维护 ALB HTTPS 监听的**默认证书**与**扩展（SNI）证书**；后台协程每 12 小时检查一次，每张证书到期前 30 天独立自动续签。不需要外部脚本或 cron。

业务配置（`[sites]`、`[acme]`、`[alb]`、`[[certificates]]`）见第 8.1 节；字段说明：

| 字段 | 必填 | 说明 |
| --- | --- | --- |
| `sites.root` | 否 | 站点根目录，相对 `config.toml` 所在目录；默认 `sites` |
| `acme.email` | 否 | ACME 账户联系邮箱 |
| `acme.directory` | 否 | ACME 目录地址，留空用 Let's Encrypt 生产环境 |
| `acme.region` | 否 | 阿里云地域，默认 `cn-hangzhou` |
| `alb.listener_id` | 否 | 要维护证书的 ALB HTTPS 监听 ID；留空时只签发/上传 CAS（首签引导） |
| `certificates[].name` | 是 | 证书目标唯一名称（字母、数字、下划线、短横线，1–32 位），用于状态文件 key 与 CAS 证书名前缀 |
| `certificates[].domains` | 是 | 域名列表，1–100 个；支持普通域名、子域名与最左标签通配符 `*.` |
| `certificates[].zone` | 是 | 该证书域名所属的阿里云 DNS Zone；同一证书内所有域名须属于该 Zone 或其子域（跨 Zone 请拆成多张证书） |
| `certificates[].default` | 否 | 是否为 ALB 443 监听默认证书；配置了 `alb.listener_id` 且至少有一个证书时必须有且仅有一个 `true` |

三种模式通过 `[[certificates]]` 组合配置：

- **共用证书（SAN）**：一个 `[[certificates]]` 写多个域名：`domains = ["guizhouxinfu.com", "www.guizhouxinfu.com", "api.guizhouxinfu.com"]`，`default = true`；
- **不共用证书**：多个 `[[certificates]]`；`default = true` 作为默认证书，其余绑定为 ALB 443 扩展（SNI）证书；
- **泛域名证书**：`*.` 不包含主域，需一起写：`domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]`。

**证书生命周期与状态**

1. 启动时与每 12 小时逐证书检查；单张失败不影响其他证书与网站运行。
2. 需要签发/续期时：生成 ACME 订单 → 经 Alidns 添加 `_acme-challenge` TXT（主域与 `*.` 多条 TXT 共存）→ 查询权威 NS 确认生效 → 完成 DNS-01 验证并清理 TXT → 生成 ECDSA P-256 私钥与 CSR → 完成订单。
3. 新证书（完整链）与私钥上传到阿里云 CAS（名称 `<name>-<UTC时间>`），按目标原子写入 `data/ssl-state.json`（v2 格式，0600）后再同步 ALB。
4. **默认证书目标**：调用 ALB `UpdateListenerAttribute` 切换默认证书。
5. **扩展（SNI）证书目标**：先 `AssociateAdditionalCertificatesWithListener` 关联新证书并轮询确认 `Associated`，再 `DissociateAdditionalCertificatesFromListener` 解绑旧证书并轮询确认移除；列表查询自动处理 `NextToken` 分页；失败时下周期只重试同步不重复签发，不解绑默认证书或其他目标使用中的证书。
6. 旧版 v1 单证书状态文件视为无状态并重新签发为 v2；CAS 历史证书不自动删除。
7. `acme-account.key` 与 `ssl-state.json` 均保存在 `-data` 目录（0600），证书私钥不落盘。

**凭证与 RAM 权限**

- AK/SK 只通过环境变量 `ALIBABA_CLOUD_ACCESS_KEY_ID` / `ALIBABA_CLOUD_ACCESS_KEY_SECRET` 提供，建议放在二进制同目录的 `aliyun.env`（0600），不写入 `config.toml` 或仓库。
- RAM 自定义策略所需动作：`alidns:AddDomainRecord`、`alidns:DeleteDomainRecord`、`alidns:DescribeDomainInfo`、`yundun-cert:UploadUserCertificate`、`alb:ListListenerCertificates`、`alb:UpdateListenerAttribute`、`alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`（ALB 动作资源目前为 `*`，实测限定到监听/实例 ARN 会 403）。

**HTTP→HTTPS 跳转**

当 `-base-url` 以 `https://` 开头且请求头 `X-Forwarded-Proto: http`（由 ALB 监听开启注入）时，程序返回 301（GET/HEAD）或 308（其他方法）跳转到 `-base-url` 下的同一路径与查询串；`/api/healthz` 豁免。ALB 需开启 `X-Forwarded-Proto` 与 `X-Forwarded-For`。

**测试（Let's Encrypt Staging）**

```bash
set -a; . /mnt/app/website/aliyun.env; set +a
/mnt/app/website/xinfu-site -addr 127.0.0.1:18081 -data /tmp/xinfu-ssl-staging \
  -config /tmp/xinfu-staging-config.toml
```

使用临时配置（`directory` 指向 Staging、不配置 `listener_id`）、临时数据目录与临时端口，验证后清理；Staging 证书也会上传 CAS 一条测试记录，可手动删除。

**说明**

- Let's Encrypt 证书有效期 90 天，续期阈值 30 天；避免频繁删除 `ssl-state.json` 触发重签。
- 证书由 Let's Encrypt 免费签发；阿里云「个人测试证书（免费版）」没有公开的自动下单接口，因此未采用。
- `go.mod`：`golang.org/x/crypto v0.48.0`、`github.com/BurntSushi/toml v1.6.0`、`github.com/dop251/goja v0.0.0-20250630131328-58d95d85e994`（模块 Go 1.20，兼容 Go 1.24 主模块，间接依赖 `golang.org/x/text v0.34.0`）。

---

## 13. 部署（二进制 + 站点目录）

### 13.1 部署目录与步骤

```text
/mnt/app/website/
├── xinfu-site
├── config.toml
├── aliyun.env
├── data/
└── sites/guizhouxinfu/{site.json,index.js,lib/*.js,templates/*.html,public/static/**}
```

部署/升级步骤：

1. 本地执行 `.\build.ps1 -Version 1.4.0`，确认 `dist/sites/guizhouxinfu/` 含 `site.json`、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/*.html`、`public/static/**`，不含构建期页面 HTML、`sitemap.xml`、`robots.txt`、`server/`。
2. 上传 `dist/xinfu-site-linux-amd64` 与站点包到服务器，替换二进制并将站点产物放到 `/mnt/app/website/sites/<id>/`。
3. 如首次启用 `[sites]`：在 `/mnt/app/website/config.toml` 增加 `[sites] root = "sites"`（保留原有 `[acme]`、`[alb]`、`[[certificates]]` 不变）。
4. `systemctl restart xinfu-site`，确认服务 active、日志无配置/站点/SSL/JS/模板错误。
5. 验证：
   - `https://guizhouxinfu.com/api/healthz` 返回 `version:1.4.0`；
   - `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200 动态渲染；`/nope` 为模板渲染的自定义 404；HTTP 返回 301 到 HTTPS；
   - `/sitemap.xml` 与 `/robots.txt` 由 JS 路由返回正确内容/Content-Type；
   - `/static/css/site.css` 200 且长期缓存；`/site.json`、`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/static/` 返回 404；
   - `POST /api/contact` 合法 JSON 返回 200 编号，非法字段 422，`GET /api/contact` 405 `Allow: POST`，`/api/unknown` 404 JSON；
   - 请求表单后服务器不产生 `leads.jsonl` 或任何留言文件。

### 13.2 systemd 示例

`/etc/systemd/system/xinfu-site.service`：

```ini
[Unit]
Description=Xinfu Technology official website
After=network.target

[Service]
Type=simple
WorkingDirectory=/mnt/app/website
EnvironmentFile=/mnt/app/website/aliyun.env
ExecStart=/mnt/app/website/xinfu-site -addr 127.0.0.1:8080 \
  -data /mnt/app/website/data -base-url https://guizhouxinfu.com -trust-proxy
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadOnlyPaths=/mnt/app/website
ReadWritePaths=/mnt/app/website/data

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now xinfu-site
sudo systemctl status xinfu-site
curl http://127.0.0.1:8080/api/healthz
```

> 程序自动读取 `/mnt/app/website/config.toml`；站点目录只读即可运行，SSL 状态写入 `-data`。

### 13.3 Nginx 反向代理示例（可选）

```nginx
server {
    listen 80;
    server_name guizhouxinfu.com www.guizhouxinfu.com;
    client_max_body_size 1m;

    location / {
        proxy_pass http://127.0.0.1:8080;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

- 应用**不信任 `X-Forwarded-Host`**；多站点按 `Host` 路由，请保留 `proxy_set_header Host $host;`。
- 生产环境建议配合 `-base-url https://<主域名>` 开启 HTTP→HTTPS 重定向。

### 13.4 数据与备份

- 运行数据目录 `-data` 只保存自动 SSL 相关文件：`ssl-state.json`（多证书状态，0600）、`acme-account.key`（ACME 账户私钥，0600）。
- **联系表单不保存留言**，没有 `leads.jsonl`、没有留言导出/备份步骤；如需收集线索，请在上线前自行设计合规的独立后端或第三方表单服务。
- 升级：替换二进制与站点产物、重启服务即可；`data/` 内的 SSL 状态保持不动。
- 备份：备份 `config.toml`、`data/ssl-state.json`、`data/acme-account.key`（注意权限，不要提交到仓库）及站点目录（站点产物可由源码重新生成）。

---

## 14. 内容维护

- **修改 ICP 备案号 / 公司信息 / 服务 / 经营范围等站点数据**：编辑 `sites/guizhouxinfu/site.toml`（无 `[[pages]]`）。修改后重新执行 `-generate`（或 `build.ps1`）并上传站点。
- **修改页面文案/结构**：编辑 `sites/guizhouxinfu/templates/*.html`（`layout.html` 为公共片段）；模板在运行时通过 `ctx.render` 渲染，修改模板文件后热重载生效（约 1 秒），生产建议重新生成上传。
- **修改页面路由/标题/描述/JSON-LD**：编辑 `sites/guizhouxinfu/lib/pages.js`，在 `index.js` 中注册/调整路由；sitemap/robots 也由该模块生成。
- **修改颜色 / 间距 / 响应式**：`sites/guizhouxinfu/static/css/site.css` 顶部设计令牌（`:root`）。主要色值：松柏绿 `#122C25`、暖纸 `#F4EFE5`、柿子橙 `#E2643C`、珊瑚橙深色文字 `#D65B36` / `#A63F1E`。
- **修改前端交互/表单校验**：`sites/guizhouxinfu/static/js/site.js`；服务端表单规则在 `sites/guizhouxinfu/lib/contact.js`，两端需保持一致。
- **修改服务端接口/定时任务/静态目录**：编辑 `sites/guizhouxinfu/index.js` 及其相对模块（`lib/*.js`）；生产通过重新生成并上传站点目录发布。
- **新增页面**：在 `sites/guizhouxinfu/templates/` 添加 `.html` 模板 → 在 `lib/pages.js` 添加页面数据/处理器（可调用 `ctx.render`）→ 在 `index.js` 注册 `app.get(path, handler)`；如需进入 sitemap，同步更新 `pages.sitemap` 的路径列表。
- **新增站点**：新建 `sites/<id>/`（独立 `site.toml`、`index.js`、模板、静态资源、服务端模块）；纯静态站点只 `app.static`；动态站点按需注册路由/模板/定时任务；`build.ps1` 或 `-generate` 生成并上传；详见第 9.1 节。
- **更新字体子集**：

  ```bash
  node scripts/fetch-fonts.mjs
  ```

  脚本会扫描 `sites/guizhouxinfu/templates/`、`sites/guizhouxinfu/static/js/` 与 `sites/guizhouxinfu/site.toml` 的用字，访问 Google Fonts 下载 woff2 子集并重写 `sites/guizhouxinfu/static/css/fonts.css`。未重新生成时缺失字符会回退到系统宋体/黑体；生成字体会改变静态资源哈希，请随后重新生成站点。
- **字体许可**：Noto Serif SC、Noto Sans SC、Instrument Serif 均以 SIL Open Font License 1.1 发布，来自 Google Fonts；仅发布站点所需的字形子集。
- **素材**：站内所有插画、图标、Logo、favicon 与分享封面均由项目自身生成（SVG / PNG），无外部热链图片。若新增图片，放入 `sites/guizhouxinfu/static/img/` 后重新生成即可。

---

## 15. 已验证与未验证

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行（v1.4.0）：

- `gofmt` / `go vet ./...` / `go test ./... -count=1` 通过；`build.ps1 -Version 1.4.0` 构建三平台二进制并生成新布局 `dist/sites/guizhouxinfu`（`site.json`、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/*.html`、`public/static/**`；不含构建期页面 HTML/`sitemap.xml`/`robots.txt`/`server/`）。
- 生成器测试：模板/static/public/JS 模块复制、`site.json`（`base_url/asset_version/data`）、纯静态站点与无 public 站点、asset_version 变化、`[[pages]]` 报错、非 `.html` 模板报错、输出冲突报错、失败保留旧输出、输出根 0755（Unix）。
- 运行时模板测试：`ctx.render` 合并顺序/自动变量/JSONLD 转义/状态码/默认头/模板名安全/错误 500/日志；`app.data/app.baseURL/app.assetVersion`；模板热重载成功替换、解析失败保留旧页面；`app.notFound` 404/HEAD/`/api` 不触发/非 GET 405/重复注册/运行期注册；缺模板站点可加载但 render 返回 500。
- 审查修复回归测试：getter/Proxy 返回与 `ctx.json` 抛错 → 500 JSON + 路由日志；超时握手后连续请求稳定；registry 重复 id/非法 metadata 跳过且无定时器/句柄泄漏；并发重扫慢站点不阻塞已知 Host；扫描失败也节流；cron `*/1`/`*/2` DOM/DOW 语义；旧定时器先停再启新；模板/JS/site.json 修改热重载、新增/删除模板触发恢复、`site.json` 变化后 watcher 与重扫均刷新 `app.data`/`AssetVersion`/`BaseURL`；`notFound` 热重载替换；in-flight 静态请求期间 Stop 等待请求完成再关闭 roots；Stop 快速取消排队请求；生成器拒绝模板符号链接。
- Xinfu 集成测试：真实站点生成后 `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200 动态渲染；`/contact` 无旧承诺含“不会保存”；`/privacy` 无表单隐私请求引导且含办公地址/负责人；`/nope` 404 为 `404.html` 模板渲染（HEAD 无 body）；`/sitemap.xml` XML 6 URL 无 `/404`/`/api`；`/robots.txt` 含 `Disallow: /api/` 与 sitemap；`/static/css/site.css` 200 immutable；`/index.js`、`/lib/*.js`、`/templates/*`、`/site.json` 404；联系表单全部契约（合法 200 编号/8 个方向/手机邮箱单独/蜜罐/422/400/16KB UTF-8 413/405/不落盘）。
- 本地端到端冒烟（`dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir dist\sites -base-url https://guizhouxinfu.com`）：
  - 6 个页面 200 动态渲染；`/` 含 ICP；`/contact` 无旧承诺含“不会保存”；`/privacy` 无表单隐私请求引导含办公地址；
  - `/nope` 404 含 `notfound-code` 且 `Cache-Control: no-cache`，HEAD 404 无 body；
  - `/sitemap.xml` 200 `application/xml` 6 URL 无 `/404`；`/robots.txt` 200 含 `Disallow: /api/` 与 sitemap；
  - `/static/css/site.css` 200 immutable；`/api/healthz` 返回 1.4.0；`POST /api/contact` 合法 200 编号（如 `XF-20261228-...`）/非法 422 `fields`；`GET /api/contact` 405 `Allow: POST`；`/api/unknown` 404 JSON；
  - `/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/site.json`、`/server/contact.js`、`/static/` 均 404；启动日志仅正常启动信息。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.4.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（最终审查修复后重新构建部署的二进制 SHA256 `30D7498DD4447A196E3B9FF9206EF00C08DD09C5C552BDF7683597119E2BA901`）；站点包上传解压至 `/mnt/app/website/sites/guizhouxinfu/`（SHA256 `D245437B8C3D1F0F06017A48C37CC8A0E87F9B1CE637D6FB4CFC4B85EF03588C`），包含 `site.json`、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/*.html`、`public/static/**`，不含构建期页面 HTML/`sitemap.xml`/`robots.txt`/`server/`；`/mnt/app/website/config.toml` 保留 `[sites] root = "sites"` 与原有 `[acme]`、`[alb]`、`[[certificates]]` 不变。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.4.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`，`journalctl -p warning` 无告警；`/mnt/app/website/xinfu-site -version` 输出 `1.4.0`。最终审查修复（模板新增/删除热重载、site.json 运行时输入刷新）重新构建后已再次部署并复验 `/api/healthz` 1.4.0 与页面/404/sitemap/robots 正常。
- 页面（全部由 `index.js`/`lib/pages.js` 路由调用 `ctx.render` 渲染）：`https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200；`/` 含 ICP 备案号且 `Cache-Control: no-cache`；`/contact` 无“会尽快与您联系”且含“不会保存”；`/privacy` 无“提交项目咨询或隐私请求”等表单引导且含“办公地址”；`https://www.guizhouxinfu.com/` 200；`http://guizhouxinfu.com/` 返回 301 跳转到 HTTPS。
- 404/sitemap/robots：`/nope` 返回 404、`Cache-Control: no-cache` 且为 `404.html` 模板渲染内容（含 `notfound-code`）；`/sitemap.xml` 200、`Content-Type: application/xml; charset=utf-8`、6 个页面 URL 且不含 `/404`/`/api`；`/robots.txt` 200 含 `Disallow: /api/` 与 `Sitemap: https://guizhouxinfu.com/sitemap.xml`。
- 静态安全：`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/site.json`、`/server/contact.js`、`/static/` 均返回 404；`/static/css/site.css` 200、`Content-Type: text/css; charset=utf-8`、`Cache-Control: public, max-age=31536000, immutable`。
- 接口与不落盘：`POST https://guizhouxinfu.com/api/contact` 合法 JSON → 200 `{"ok":true,"id":"XF-20261228-01559B"}`（格式 `XF-YYYYMMDD-XXXXXX`）；非法字段 → 422 且 `fields` 含 `name/phone/email/interest/message/consent`；`GET /api/contact` → 405 且 `Allow: POST`；`GET /api/unknown` → 404 JSON `{"ok":false,"error":"接口不存在"}`；请求前后 `/mnt/app/website/data/` 仅含 `ssl-state.json` 与 `acme-account.key`，全站未产生 `leads.jsonl` 或任何留言文件。
- 自动 SSL：ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）；`openssl s_client` 以 `guizhouxinfu.com` 与 `www.guizhouxinfu.com` 作为 SNI 均返回 `CN=guizhouxinfu.com`，SAN `DNS:*.guizhouxinfu.com, DNS:guizhouxinfu.com`，有效期至 2027-03-27；`/mnt/app/website/data/ssl-state.json`（0600）与 `/mnt/app/website/aliyun.env`（0600）保持有效；ECS 8080 仅对 VPC 网段放行。
- 多站点/模板热重载（本机回环）：临时创建 `/mnt/app/website/sites/tmp-test/`（`site.json` host `tmp-test.local`、`default=false`、`index.js` 注册静态目录 `/`、`/tpl` 模板路由、`/api/hi`，`templates/hi.html` `hi {{.Title}}`、`public/index.html`）；未知 Host 重扫发现后 `/` 返回 200 `tmp-test-ok`、`/tpl` 返回 `hi tpl-ok`、`/api/hi` 返回 v1；同时修改 `index.js`（v2）与模板（`hi2 {{.Title}}`）并更新 mtime 后约 2 秒内自动热重载，`/api/hi` 返回 v2、`/tpl` 返回 `hi2 tpl-ok`；删除临时站点 `site.json` 并重扫后 `sites/` 仅保留 `guizhouxinfu`，无新增告警。

v1.3.0 历史记录：曾部署同一 ECS + ALB 并验证常驻 goja runtime（按请求执行旧版静态生成页面、联系表单不落盘、静态安全、自动 SSL 泛域名证书与 ALB 默认证书同步、多站点临时目录发现/热重载）；v1.4.0 在其基础上升级为 JS 路由 + Go 模板引擎渲染，自动 SSL 配置与证书保持不变。

**尚未验证 / 需要上线前处理：**

- `api.guizhouxinfu.com` 的 DNS 解析记录与 ALB 按 Host 转发到 API 服务的规则尚未配置（API 服务部署时补充；泛域名证书已可覆盖该域名）。
- 独立证书（多 `[[certificates]]` + ALB 扩展 SNI 证书关联/解绑）由单元测试与客户端接口契约测试覆盖，尚未在线上监听实际挂载多张独立证书验证。
- Linux arm64 二进制仅交叉编译，未在 ARM 主机运行。
- 未在 Firefox、Safari 真机上测试（样式使用了 `text-wrap: balance`、`backdrop-filter` 等现代 CSS 特性，旧浏览器会平稳降级）。
- 高德地图搜索链接仅作为外部跳转，未验证具体坐标标注效果。
- 未配置真实电话、邮箱与邮件通知（原始资料未提供 / 需按实际主体补充）；ICP 备案号 `黔ICP备2026025921号-1` 已配置。
- 表单不保存留言、无后台管理界面；如需线索留存/通知需另行设计合规方案。
- Let's Encrypt 证书有效期 90 天，需保持 ECS 时间准确与出网可达（程序每 12 小时检查、到期前 30 天自动续期）。
