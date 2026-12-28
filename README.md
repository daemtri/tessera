# 馨抚科技企业官网（Go 多站点静态托管 + 常驻站点 JS 运行时 + GORM/async）

贵州馨抚网络科技有限公司贵阳第二分公司企业官网。项目采用**站点 JS 驱动页面渲染 + Go 多站点静态资源托管 + 常驻站点 JS 运行时 + GORM 数据库**架构：

- 每个站点拥有独立源码目录 `sites/<id>/`（`site.toml`、根目录 `index.js`、服务端 JS 模块、`templates/`、`static/`、可选 `public/`），不共享模板；`site.toml` **只存 Go 侧站点配置**（`[site]` 含 `[[site.domains]]`/`[site.certificates.<name>]`，加可选 `[databases.<name>]`），页面内容数据（Company/Services/Interests 等）放在站点 JS 模块 `lib/site-data.js`，由 JS 路由合并后传给 `ctx.render`；
- Go **不再在构建期渲染页面模板**，也不再生成 `[[pages]]` 页面、`sitemap.xml`、`robots.txt`；构建器只负责复制 `site.toml`（站点唯一配置）、`index.js`、JS 模块、模板与静态资源，不生成/不依赖 `site.json` 等配置中间产物；服务端运行时直接读取站点目录中的 `site.toml`；
- 宿主启动时为每个站点加载一次根目录 `index.js` 并保持常驻 goja runtime；由 JS 在加载阶段注册 HTTP 路由、`app.notFound`、定时任务、静态文件目录与 Go 直转反向代理 `app.proxy`；
- 页面（如首页、服务、关于、隐私、404）全部由 `index.js` 注册的路由处理器执行逻辑并调用 Go 提供的模板引擎方法 `ctx.render(templateName, data[, status])` 渲染 `templates/*.html`；
- 站点可以是纯静态文件（`index.js` 只调用 `app.static`），也可以是带动态路由/定时任务/反向代理的站点；处理器、notFound 与定时任务支持 `async`/`await` 和 Promise，可访问 GORM 风格的 `app.db`（MySQL/PostgreSQL/SQLite，事务与链式 CRUD）与内置 HTTP 客户端 `require("http")`；
- 支持站点内相对 `require` 模块与内置 CommonJS 工具库（`http`/`hash`/`crypto`/`jwt`/`url`）、`app.settings` 只读站点配置、可配运行时总超时、模板/JS 文件自动热重载、未知 Host 触发站点目录重扫；馨抚官网联系表单通过 `async` 处理器写入生产 SQLite，保留 1 年并每日自动清理；
- 自动 SSL 证书管理（ACME DNS-01）：每个证书内联配置 DNS provider 参数（`aliyun`/`dnspod`，直接配置凭据/endpoint/TTL）与部署驱动（`aliyun-alb`/`local`，`aliyun-alb` 直接配置凭据）；域名与证书目标统一配置在各站点 `site.toml`，启动时直接读取各站点 `site.toml` 汇总；ACME 邮箱/目录只配置在应用 `config.toml`。所有密钥/DSN 只从 TOML 读取，不使用环境变量。

> **登记信息与合规口径**
> - 网站中的企业名称、统一社会信用代码、类型、负责人、成立日期、经营场所与经营范围，均依据用户提供的营业执照（副本）整理。
> - 服务内容严格对应登记经营范围：**24 项一般项目 + 6 项许可项目**。许可项目仅标注“经相关部门批准后方可开展”，不宣称已取得相应许可。
> - 营业执照未提供电话、邮箱与网址，因此网站**没有编造**这些信息；联系渠道为“办公地址 + 负责人 + 在线提交表单 + 高德地图搜索链接”。上线前如需补充，请修改站点配置/模板/页面模块后重新生成站点。
> - ICP 备案号为 **黔ICP备2026025921号-1**（配置于 `sites/guizhouxinfu/lib/site-data.js` 的 `Company.ICP`），在所有页面页脚显示并链接至工信部备案系统 `https://beian.miit.gov.cn/`。
> - 网站未虚构客户案例、成立年限、团队规模或资质证书。
> - 在线表单提交后会把您填写的咨询信息保存到本网站运行服务器上的 SQLite 数据库（`/mnt/app/website/data/contact.db`），仅用于回应咨询与业务沟通；保存期限为 1 年，到期自动删除。联系页与隐私说明已同步披露收集字段、用途、保存期限及查阅/更正/删除权利，详见第 11 节。

---

## 1. 功能与技术特点

- **构建器不渲染页面**：`site.toml` 只保留 Go 侧配置 `[site]`（`id`/`base_url`/`default`/`[[site.domains]]`/`[site.certificates.<name>]`）与可选 `[databases.<name>]`，拒绝顶层内容数据；`templates/**`、`static/**`、可选 `public/**` 与 JS 模块（含 `lib/site-data.js`）按约定复制到产物；不再构建期生成页面 HTML、`sitemap.xml`、`robots.txt`。
- **常驻站点 JS 运行时**：每站点一个独立 goja runtime + 单事件循环；宿主启动时执行站点根目录 `index.js` 一次；全局变量、模块缓存与内存状态跨请求保留；站点间完全隔离。
- **JS 注册能力**：
  - 静态目录：`app.static(prefix, dir)`
  - HTTP 路由：`app.get/post/put/patch/delete/head/options/any(path, handler)`
  - 反向代理：`app.proxy(pattern, config)`（纯配置注册，命中后 Go 直接转发，不进入 goja）
  - 404 兜底：`app.notFound(handler)`
  - 定时任务：`app.every(ms, handler)` 与 5 段 `app.cron("分 时 日 月 周", handler)`
  - 站点信息与配置：`app.baseURL`、`app.assetVersion`、`app.settings`（来自 `site.toml` 的 `[site.settings]`，深度冻结只读）
  - 数据库：`app.db`（配置了 `[databases.<name>]` 或兼容 `[database]` 的站点存在）
- **async/await 与 Promise**：路由处理器、`app.notFound`、`app.every`/`app.cron` 回调都可以是 `async` 函数或返回原生 Promise；同一站点 JS 仍在单事件循环串行执行，数据库/HTTP I/O 在 Go worker goroutine 中运行，等待期间不会阻塞其他请求；每次处理器/定时任务总超时默认 2 秒（包含所有 `await`、数据库查询与内置 HTTP 请求），可通过 `site.toml` 的 `[site] runtime_timeout` 配置为 10ms–10m；超时取消查询/请求并忽略宿主旧结果；热重载/Stop 取消在途宿主操作、数据库查询、HTTP 请求、反向代理请求与旧健康检查并等待请求收尾。
- **GORM 多连接与读写分离**：`site.toml` 用 `[databases.<name>]` 配置多个命名连接（旧 `[database]` 兼容为默认连接），每个连接独立驱动/DSN/连接池与可选 `read_dsns` 只读副本；`app.db` 是可调用函数对象，支持默认连接代理、`app.db("name")`/`app.db.name`、显式 `.read`/`.write` 句柄；读操作（`find/first/count/pluck/raw`）轮询只读池，全部失败回退主库并记录 WARN；写操作与事务始终走主库；支持 MySQL、PostgreSQL、纯 Go SQLite（`CGO_ENABLED=0` 可构建）；主库/只读 DSN 直接配置在 `site.toml`，延迟建池，缺 DSN/连接失败不影响静态页面与其他连接。
- **运行时模板引擎**：Go 提供 `ctx.render(templateName, data[, status])`，使用 `html/template` 从站点 runtime 的 `templates/` 渲染；自动合并 `BaseURL/AssetVersion/Year/Path/Canonical/OGImage` 基础变量与处理器传入的 `data`（页面内容数据由 JS 模块合并传入）；`JSONLD` 自动按安全 JS 注入；支持默认/自定义状态码（200–599）与 HTML 自动转义。
- **模块加载与内置工具库**：`require("./lib/contact")` 继续加载站点内相对 `.js` 文件（自动补 `.js` 或目录 `index.js`），支持 CommonJS 语义、模块缓存与循环引用；另提供内置 CommonJS 模块 `http`、`hash`、`crypto`、`jwt`、`url`（bare 名优先解析并在 runtime 内缓存），同步工具库加载阶段即可用，`http` 请求方法仅处理器/notFound/定时任务可用并绑定当前操作上下文；仍不暴露 `fs`、`process`、原始 socket 或 Node 内置模块。
- **反向代理 `app.proxy`**：加载阶段纯配置注册；支持 `exact`/`prefix`/`regex` 匹配与 `methods` 过滤（优先级 `exact > 最长 prefix > regex 注册顺序`，代理优先于 JS 路由/静态/`app.notFound`，宿主 `/api/healthz` 仍优先）；多上游权重/备份与 `roundRobin`/`weightedRoundRobin`/`leastConn`/`random` 负载均衡、主动健康检查、路径/查询/头/Host 改写、连接/响应/空闲超时、幂等重试与线性退避、TLS/SNI/CA/mTLS、WebSocket/SSE 流式、gzip 压缩协调、请求体限制（413）与自定义错误响应；命中后 Go 直接转发，不使用 JS 操作或 `runtime_timeout`，随站点 runtime 热重载原子替换并停止旧健康检查与在途代理请求。
- **自动热重载**：每站点后台轮询 `index.js`、依赖模块、`templates/**`、`site.toml` 与 `public/**` 文件变化（默认 1 秒）；变化时构建全新 runtime，成功才替换并停止旧定时任务、旧数据库连接池、旧反向代理健康检查（先停旧再启新）；失败保留旧 runtime、旧代理与旧状态。未知 Host 触发站点目录重扫（默认最多每秒一次），新站点免重启发现；`site.toml` 中 `runtime_timeout`、`settings`、数据库等配置或 `public/**` 资源变化会重建 runtime。
- **静态文件安全**：静态目录完全由 JS 注册；`os.OpenRoot` 阻止路径穿越与符号链接逃逸；拒绝目录列表；`site.toml`、根 `index.js`、`templates/`、`lib/` 等 `public/` 之外的所有服务端文件永不静态暴露；`/api`、`/api/*` 不进入静态回退。
- **静态生成器**：`xinfu-site -generate <siteDir> -out <outDir>` 校验 `site.toml`（`[site]` 域名/证书/超时/设置配置与 `[databases]`，拒绝内容数据与旧 `hosts`）、根 `index.js`，复制 `site.toml`、模板/静态/JS 模块（含 `lib/site-data.js`）到产物目录；**不生成 `site.json`**，站点配置与运行时元数据全部由运行时直接读取 `site.toml` 解析；不加载环境变量、不连接数据库、不启动 HTTP、不访问网络。
- **联系表单持久化**：`sites/guizhouxinfu/lib/contact.js` 以 `async` 处理器注册 `POST /api/contact`，校验后写入 SQLite 表 `contact_messages` 并返回 `XF-YYYYMMDD-XXXXXX` 参考编号；16KB 按 UTF-8 字节计算；蜜罐/校验失败不写库；数据库失败返回 500 文案；每日 cron 自动清理超过 1 年的记录；不记录 IP/User-Agent。
- **安全与性能**：CSP 等安全响应头；文本响应自动 gzip；渲染页面默认 `Cache-Control: no-cache`；带内容指纹的 CSS/JS 长期缓存；HTTP→HTTPS 301/308 重定向（`/api/healthz` 豁免）。
- **SEO**：页面模板由 JS 传入 `Title/Desc/Canonical/JSONLD` 等；`/sitemap.xml`、`/robots.txt` 由站点 JS 路由动态输出（馨抚站点示例）。
- **品牌视觉与可访问性**：暖纸色、松柏绿与柿子橙的“山城质感 × 现代编辑设计”；语义化结构、跳到主内容、可见焦点、表单错误 `aria-live`、移动端导航、`prefers-reduced-motion`；运行时**不请求任何外部图片 / 字体 / 脚本**。
- **中文字体子集**：思源宋体 / 思源黑体（Noto Serif SC / Noto Sans SC）与 Instrument Serif 按站点实际用字分块生成 woff2，约 610 KB，随站点静态目录发布。
- **自动 SSL**：使用 `golang.org/x/crypto/acme` 完成 DNS-01 签发；每个证书在 `site.toml` 的 `[site.certificates.<name>.dns]` 内联配置 DNS provider 参数，支持阿里云 Alidns 与腾讯云 DNSPod（直接配置凭据/endpoint/TTL）；部署驱动支持 `aliyun-alb`（CAS 上传 + ALB 默认/扩展证书同步，直接配置凭据）与 `local`（固定写入 `<data>/certs/<siteID>/<certName>/`），自动续期与失败重试逻辑保持。
- **运维**：优雅关闭（SIGINT / SIGTERM，停止站点 watcher、事件循环、定时任务、反向代理健康检查与在途代理/数据库/HTTP 操作并关闭连接池）、`/api/healthz` 健康检查、跨平台静态编译（`CGO_ENABLED=0`）。

---

## 2. 页面与接口一览（`guizhouxinfu` 站点，全部由 JS 路由渲染）

| 路径 | 类型 | 说明 |
| --- | --- | --- |
| `/` | JS 路由 → `home.html` | 首页：品牌 Hero、关于速览、六大服务 Bento 网格、工作方式、合作流程、CTA |
| `/services` | JS 路由 → `services.html` | 服务矩阵：粘性快速定位导航 + 六项服务详情 + 许可项目提示 |
| `/about` | JS 路由 → `about.html` | 关于我们：公司简介、品牌释义（馨 / 抚 / 数）、价值观、营业执照登记信息卡 |
| `/scope` | JS 路由 → `scope.html` | 经营范围：24 项一般项目（按方向归类）、6 项许可项目、登记原文复制、免责声明 |
| `/contact` | JS 路由 → `contact.html` | 联系我们：办公地址、负责人、地图搜索、项目咨询表单（async 提交后保存至 SQLite，保留 1 年，到期自动删除）、常见问题 |
| `/privacy` | JS 路由 → `privacy.html` | 隐私说明：收集字段、使用目的、境内服务器 SQLite 存储与 1 年保留期、查阅/更正/删除权利（通过办公地址或负责人） |
| 其他 GET/HEAD 路径 | `app.notFound` → `404.html` | 由 `lib/pages.js` 的 notFound 处理器渲染 `404.html` 并返回 HTTP 404 |
| `/sitemap.xml` | JS 路由 | 输出 6 个页面的 XML sitemap（`application/xml; charset=utf-8`），不含 `/404`、`/api` |
| `/robots.txt` | JS 路由 | `User-agent: *` / `Allow: /` / `Disallow: /api/` / `Sitemap: <base>/sitemap.xml` |
| `/api/healthz` | 宿主保留接口 | 返回 `{"ok":true,"service":"xinfu-site","version":"...","time":"..."}`，HTTPS 重定向豁免 |
| `/api/contact` | JS 路由（`POST`，async） | 由 `lib/contact.js` 校验并写入 SQLite `contact_messages`，返回参考编号；失败返回 500 文案；蜜罐/校验失败不写库；每日清理超过 1 年的记录 |

---

## 3. 目录结构

### 3.1 仓库源目录

```text
.
├── main.go                      # 入口：参数（含 -generate/-out/-sites-dir）、HTTP 服务、SSL 协程、优雅关闭
├── sitegen.go                   # 站点打包器/配置解析：site.toml 域名/证书/[dns]/runtime_timeout/settings/[databases] 校验、资源复制（运行时直接读 site.toml）
├── runtime.go                   # 常驻站点 runtime：事件循环、app 注册、路由、ctx/响应、静态目录、定时任务、热重载
├── async.go                     # Promise/async 操作生命周期、可配总超时/取消、DB/HTTP Promise 桥接、async 上下文跟踪
├── db.go                        # 每站点多命名数据库连接管理器、主库/只读连接池、轮询与回退、延迟打开/关闭
├── db_api.go                    # 暴露给 JS 的可调用 app.db、命名连接、显式 read/write、链式 API 与事务
├── templates.go                 # 运行时 html/template 加载与渲染（ctx.render）
├── jsrequire.go                 # 站点内相对 require 与内置模块（http/hash/crypto/jwt/url）加载器
├── js_builtins.go / js_http.go / js_hash.go / js_crypto.go / js_jwt.go / js_url.go # 内置 CommonJS 工具库
├── proxy.go / proxy_config.go   # app.proxy 反向代理：配置校验/匹配/Go 直转/负载均衡/健康检查/重试/TLS/WebSocket/流式
├── jsscheduler.go               # 5 段 cron 解析/Next 与定时任务校验
├── server.go                    # 多站点 Host 路由、registry 重扫/并发加载、healthz
├── middleware.go                # 安全响应头、gzip、HTTP→HTTPS 重定向、base-url 规范化、JSON 输出
├── config.go                    # 应用 config.toml 解析（[sites]/[acme]）、站点证书汇总校验、SSL/Root 解析
├── aliyun.go / aliyun_test.go   # 阿里云 RPC 客户端（Alidns/CAS/ALB）及测试
├── dnspod.go / dnspod_test.go   # 腾讯云 DNSPod TC3-HMAC-SHA256 客户端与 DNS provider
├── ssl_drivers.go               # DNS provider 接口/阿里云适配与解析器
├── deploy.go / deploy_aliyun_alb.go / deploy_local.go / deploy_test.go # 证书部署驱动抽象、ALB 与本地驱动
├── acme.go / acme_test.go       # ACME DNS-01 证书签发及测试
├── ssl.go / ssl_test.go         # SSL 状态机、provider/driver 选择、多证书续期与状态管理及测试
├── *_test.go                    # 生成器、runtime/async、数据库、模板、require、内置工具库、反向代理、cron、服务器、Xinfu、联系表单、配置测试
├── go.mod / go.sum
├── build.ps1                    # 一键构建三平台二进制并生成所有站点到 dist/sites/<id>
├── scripts/
│   └── fetch-fonts.mjs          # 按站点实际用字抓取并生成字体子集（需 Node 18+ 与外网，仅维护字体时使用）
├── sites/
│   └── guizhouxinfu/            # 独立站点源（不与其他站点共享模板）
│       ├── site.toml            # 仅 Go 配置：[site]（含 domains/certificates/dns/runtime_timeout/settings）+ [databases.main]（无内容数据）
│       ├── index.js             # 服务端 JS 唯一入口（站点根目录，必须存在）
│       ├── lib/
│       │   ├── contact.js       # 联系表单 async 处理：校验、SQLite 持久化、1 年清理
│       │   ├── pages.js         # 页面/404/sitemap/robots 路由元数据与处理器（require site-data）
│       │   └── site-data.js     # 页面内容数据（Company/Services/Interests 等，JS 模块）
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
├── data/                          # SSL 状态（ssl-state.json、acme-account.key）与联系表单 SQLite（contact.db、WAL 文件）
└── sites/
    └── guizhouxinfu/
        ├── site.toml              # 唯一站点配置（域名/证书/DNS 与部署凭据/设置/超时/DSN，直接由服务端读取；生产 0600）
        ├── index.js               # 服务端 JS 入口（永不静态暴露）
        ├── lib/
        │   ├── contact.js         # 服务端模块
        │   ├── pages.js           # 页面路由处理器与元数据
        │   └── site-data.js       # 页面内容数据模块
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

生成后启动本地服务（静态页面/路由不需要额外服务；如需测试联系表单 SQLite 写入，在生成的站点 `site.toml` 的 `[databases.main]` 配置 `dsn = "file:C:/Temp/xinfu-contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"`）：

```powershell
go run . -addr 127.0.0.1:18086 -sites-dir .\.tmp\sites -base-url http://127.0.0.1:18086
```

打开 <http://127.0.0.1:18086>。也可以使用构建产物：

```powershell
.\build.ps1 -Version 1.10.2
.\dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir .\dist\sites -base-url https://guizhouxinfu.com
```

> 未配置数据库 `dsn` 或数据库不可用时，站点静态页面、sitemap、robots、404 仍正常运行；`POST /api/contact` 返回 500 文案且不会写入数据库。运行模式会创建 `-data` 指定的目录（默认 `data`），保存自动 SSL 的证书状态与 ACME 账户密钥；SQLite 数据库路径直接配置在站点 `[databases.*].dsn`（生产放在 `-data` 目录：`/mnt/app/website/data/contact.db`，WAL 模式伴随 `-wal`/`-shm` 文件）。

### 4.2 生成器行为

- 输出结构：
  - `site.toml`：原样复制站点源配置到产物目录（服务端运行时直接读取并校验，不再生成 `site.json`）；生产凭据只写入服务器上的 `site.toml`（0600），不提交仓库，部署时需保留/合并；
  - 站点根 `index.js` 与所有服务端 JS 模块（站点源中除 `templates/`、`static/`、`public/` 外的 `.js`，如 `lib/pages.js`、`lib/site-data.js`、`lib/contact.js`，保持相对路径，拒绝符号链接/特殊文件）；
  - `templates/**`：原样复制（可不存在/为空；只允许普通 `.html` 文件，发现非 `.html`/符号链接/特殊文件报错）；
  - `public/**`：源 `static/**` 复制到 `public/static/**`（若存在），可选源 `public/**` 原样复制到 `public/**`（若存在）；两源输出路径冲突报错；
  - 不生成页面 HTML、`sitemap.xml`、`robots.txt`（由站点 JS 路由或源 `public/` 提供）。
- `asset_version`：运行时加载/重载站点时对 `public/**` 全部文件按相对路径排序计算 SHA-256 前 10 位十六进制（写入内存元数据，不写入配置文件）；模板通过 `{{.AssetVersion}}` 使用，`public/**` 变化触发 watcher 重载。
- 必需站点根目录 `index.js`（普通文件，缺失报错）；`site.toml` 出现 `[[pages]]`、顶层内容数据（如 `Company`/`Services`/`Interests`）或旧 `[site].hosts` 报错并提示迁移。
- 校验：非法/重复/通配符路由域名、`base_url` 主机不在 `domains`、未定义/未绑定证书分组、非法证书名/zone/`extra_domains`、重复 SAN、SAN 不在 zone、SAN 超过 100、缺失/非法 `[site.certificates.<name>.dns]`（`type` 必填且仅 `aliyun`/`dnspod`，provider 字段不匹配/未知字段/endpoint 非 http(s)/ttl 非 60–86400 整数、旧顶层 `dns_provider` 报错提示迁移）或 `deploy.driver`、`aliyun-alb` 缺 `listener_id`、`local` 带 `listener_id`/`region`/`default`、旧 `alb_default`、同站点同 listener 多个 `deploy.default`（全局每 listener 恰好一个由启动聚合校验）、`runtime_timeout` 非 10ms–10m 的 Go duration、`settings` 非表或无法 JSON 序列化、顶层内容数据、TOML 未知 `[site]`/`[[site.domains]]`/`[site.certificates.<name>]`/`[site.certificates.<name>.dns]`/`deploy`/`[databases.<name>]` 字段、数据库 driver 不在 `mysql|postgres|sqlite`、`dsn`/`read_dsns` 为空、重复或含非法控制字符、已移除的 `dsn_env`/`read_dsn_envs` 字段、连接池/时长非法、连接名非法/保留名、多个 `default=true`、`[database]` 与 `[databases]` 同时出现、`[databases]` 为空或不是表、模板目录非 `.html`、静态输出路径冲突等返回错误并非零退出。
- 输出使用临时目录替换旧输出，失败保留旧输出；输出根目录权限 `0755`（Unix）。
- 生成模式不读取 `config.toml`、不读取环境变量/凭证、不连接数据库、不启动 HTTP、不访问网络。

---

## 5. 站点源格式 `site.toml`

`site.toml` **只给 Go 使用**，仅包含 `[site]`（路由域名、证书分组、运行超时与只读设置）与可选的 `[databases.<name>]` 数据库配置，不再有 `[[pages]]`，也**不承载页面内容数据**：

```toml
[site]
id = "guizhouxinfu"                 # ^[a-z0-9][a-z0-9_-]{0,31}$
base_url = "https://guizhouxinfu.com"   # 以 http(s):// 开头，不能以 / 结尾；主机须属于 domains
default = true                      # 未知 Host 的兜底站点；多个站点时最多一个 true
runtime_timeout = "10s"             # 可选；Go duration，默认 2s，范围 10ms–10m

[site.settings]                     # 可选；任意嵌套 TOML 表，运行时深度冻结为 app.settings
apiBase = "https://api.example.com"
apiKey = "runtime-configurable-key"
nested = { timeoutMs = 3000 }
list = ["a", "b"]

[[site.domains]]                    # 路由域名，至少 1 项；不允许通配符/端口/协议/路径/IP
host = "guizhouxinfu.com"
certificate = "website"             # 可选；绑定到证书分组；省略则不申请证书（仍可由通配符证书覆盖）

[[site.domains]]
host = "www.guizhouxinfu.com"
certificate = "website"

[site.certificates.website]         # 可选；可配置多个证书分组
zone = "guizhouxinfu.com"           # 该组域名所属 DNS Zone（非通配符）
extra_domains = ["*.guizhouxinfu.com"]  # 可选；仅加入证书 SAN、不参与路由（如通配符）

[site.certificates.website.dns]     # 必填；内联 DNS provider 配置（凭据直接写在 TOML）
type = "aliyun"                     # 必填：aliyun | dnspod
access_key_id = "LTAI..."           # aliyun 直接凭据；生产仅写入服务器 site.toml（0600，不提交仓库）
access_key_secret = "..."           # 密钥值直接配置在 TOML，不再通过环境变量读取
# endpoint = "https://alidns.aliyuncs.com"                   # 可选，默认官方地址
# ttl = 600                                                # 可选，默认 600，范围 60–86400
# DNSPod 示例；
# type = "dnspod"
# secret_id = "AKID..."
# secret_key = "..."
# endpoint = "https://dnspod.tencentcloudapi.com"
# ttl = 600

[site.certificates.website.deploy]  # 必填；部署驱动
driver = "aliyun-alb"               # aliyun-alb | local
listener_id = "lsn-5rt44j9d9ib4xkqjse"  # aliyun-alb 必填
region = "cn-hangzhou"              # 可选；默认 cn-hangzhou
default = true                      # 可选；同一 listener 恰好一个 true
access_key_id = "LTAI..."           # aliyun-alb 直接凭据（与 dns 同一阿里云账号时填相同 AK）
access_key_secret = "..."
# 本地部署示例：
# [site.certificates.website.deploy]
# driver = "local"                  # 仅允许 driver；写入 <data>/certs/<siteID>/<certName>/

[databases.main]                    # 可选；可配置多个命名连接
driver = "sqlite"                   # mysql | postgres | sqlite
dsn = "file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"  # 直接配置 DSN
# read_dsns = ["..."]               # 可选，只读副本 DSN 数组
default = true                      # 可选；多连接时指定 app.db 默认连接（最多一个 true）
# max_open_conns = 10               # 可选默认 10（主库及每个只读池分别应用）
# max_idle_conns = 5                # 可选默认 5，且不能大于 max_open_conns
# conn_max_lifetime = "30m"         # 可选默认 30m
# conn_max_idle_time = "5m"         # 可选默认 5m

# [databases.analytics]             # 其他命名连接
# driver = "postgres"
# dsn = "host=... user=... password=... dbname=... sslmode=require"
```

页面内容数据（Company、Services、Interests、Principles、Values、BrandChars、ScopeGroups、Steps、ScopeRaw、Licensed、MapURL、GeneralCount、LicensedCount 等）放在站点 JS 模块，例如 `sites/guizhouxinfu/lib/site-data.js`：

```js
// sites/guizhouxinfu/lib/site-data.js
module.exports = {
  Company: { Name: "贵州馨抚网络科技有限公司贵阳第二分公司", ICP: "黔ICP备2026025921号-1", /* ... */ },
  Services: [/* ... */],
  Interests: [/* ... */]
};
```

`lib/pages.js` 通过 `require("./site-data")` 读取内容数据，并在每个页面（含 404）调用 `ctx.render(template, withSiteData(data), status)` 时合并传入；模板通过 `{{.Company.Name}}`、`{{range .Services}}` 等访问 JS 传入的数据。Go 生成器只复制 JS 模块，不解析/不注入内容数据，也不再提供 `app.data`。

约束说明：

- `[site]` 只允许 `id`、`base_url`、`default`、`domains`、`certificates`、`runtime_timeout`、`settings`；未知字段报错；出现 `[[pages]]` 报错；出现任何顶层内容数据键报错（提示放入站点 JS 模块）；出现旧 `hosts` 报错并提示改用 `[[site.domains]]`。`runtime_timeout` 为 Go duration 字符串，范围 10ms–10m，省略默认 2 秒；`settings` 为任意嵌套 TOML 表，运行时转成 JSON 兼容值并深度冻结为 `app.settings`，不做任何环境变量展开。
- `[[site.domains]]` 仅允许 `host`（必填）与 `certificate`（可选）字段；`host` 自动转小写、去末尾 `.`，拒绝通配符、协议、端口、路径、IP 与重复；`base_url` 的 hostname 必须是本站点 `domains` 之一。
- `[site.certificates.<name>]` 分组名匹配 `^[a-z][a-z0-9_-]{0,31}$`；允许字段 `zone`（必填）、`extra_domains`（可选非空字符串数组）、`dns`（必填表）、`deploy`（必填表）；证书最终 SAN = 绑定的路由域名（按 `domains` 声明顺序）+ `extra_domains`，去重后 1–100 个且全部位于 `zone` 或其子域；每个分组必须至少绑定一个域名；同一域名不能出现在多个证书；旧 `alb_default` 已移除并报错提示改用 `deploy.default`；旧顶层 `dns_provider` 已移除并报错提示迁移到 `[site.certificates.<name>.dns]`。
- `[site.certificates.<name>.dns]`：`type` 必填（`aliyun`|`dnspod`）；凭据直接配置在 TOML：`aliyun` 字段 `access_key_id`/`access_key_secret`，`dnspod` 字段 `secret_id`/`secret_key`（不再通过环境变量读取）；`endpoint` 必须是合法 `http(s)://` URL（去末尾 `/`），默认 Alidns/DNSPod 官方地址；`ttl` 为 60–86400 整数，默认 600；凭据为空时仅该证书签发失败，不影响站点 HTTP。
- `[site.certificates.<name>.deploy]`：`driver` 必填（`aliyun-alb`|`local`）；`aliyun-alb` 必填 `listener_id`，可选 `region`（默认 `cn-hangzhou`）、`default`（布尔）与直接凭据 `access_key_id`/`access_key_secret`；`local` 仅允许 `driver` 字段（写入固定路径，不需要额外配置）。全局按 `listener_id` 分组校验：每个存在 `aliyun-alb` 目标的 listener 必须有且仅有一个 `default = true`；不同 listener 各自独立。生成器只能检查单站点范围（同站点同 listener 最多一个 true；允许默认证书由共享 listener 的另一站点提供），全局恰好一个在启动聚合时校验；不满足时启动记录 ERROR 并跳过自动 SSL。
- `[databases.<name>]` 允许字段：`driver`（必填）、`dsn`（直接 DSN）、`read_dsns`（只读副本直接 DSN 数组）、`default`、`max_open_conns`、`max_idle_conns`、`conn_max_lifetime`、`conn_max_idle_time`；未知字段/非法值/非表报错。`driver` 大小写不敏感并规范为小写 `mysql|postgres|sqlite`；`dsn` 直接写入 TOML，`read_dsns` 非空且不重复；连接名需匹配 `^[a-z][a-z0-9_]{0,31}$` 且不能是保留名（`table/raw/exec/transaction/read/write/connection/name/length/prototype/constructor/call/apply/bind/arguments/caller/toString/valueOf/hasOwnProperty/__proto__`）。
- 默认连接：`[database]` 旧格式等价于名为 `default` 的默认连接（允许 `read_dsns`，不允许 `default` 字段），不能与 `[databases]` 同时出现；`[databases]` 仅一个连接且未写 `default` 时自动成为默认（显式 `default = false` 则不自动）；多个 `default=true` 报错；多个连接均未设置 default 时允许存在但无默认连接。
- 运行时直接解析 `site.toml` 的域名/证书/`settings`/`databases` 并派生内存元数据；旧 `[database]` 兼容为 `default` 连接。
- 页面路由、页面标题/描述/JSON-LD、模板选择与内容数据全部在站点 JS（`lib/pages.js`、`lib/site-data.js`）中定义；模板通过 `{{.Company.Name}}`、`{{range .Services}}` 等访问 JS 合并传入的数据。

---

## 6. 站点服务端 JS（`index.js`）与模板引擎

### 6.1 入口与模块

- 入口固定为站点根目录 `index.js`，宿主在站点加载/重载时执行一次；之后的 HTTP 请求与定时任务复用同一个 runtime 与内存状态。
- 站点根目录及子目录的 `.js` 文件均可被相对 `require` 加载：

```js
// sites/guizhouxinfu/index.js
var contact = require("./lib/contact");
var pages = require("./lib/pages");
var crypto = require("crypto");          // 内置 CommonJS 模块：http/hash/crypto/jwt/url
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
app.cron("17 3 * * *", contact.cleanup);
app.notFound(pages.notFound);
```

- `require` 规则：
  - bare 内置名仅允许 `http`、`hash`、`crypto`、`jwt`、`url`（优先于相对路径校验，每个 runtime 缓存，`require("http") === require("http")`）；其他裸名/绝对路径/URL 报错；
  - 相对路径 `./` 或 `../` 解析顺序：精确 `.js` 文件 → `<路径>.js` → `<路径>/index.js`；
  - 仅加载 `.js` 普通文件，解析后（含符号链接真实路径）必须位于站点根目录内；
  - CommonJS：支持 `module.exports = ...` 与 `exports.foo = ...`；每个 runtime 模块缓存，顶层只执行一次；循环引用返回已缓存的部分 `exports`；
  - **站点内相对 `require` 仅在加载阶段可用**（`index.js` 与模块顶层执行期间），请求处理器/定时任务中调用抛出错误；内置同步工具 `hash`/`crypto`/`jwt`/`url` 在加载阶段与处理器/定时任务均可用，`http` 的请求方法仅处理器/`app.notFound`/定时任务可用并绑定当前操作上下文（加载阶段调用抛错）。
- 不暴露 `process`、`Buffer`、`process.env`、`fs`、`child_process`、原始 TCP/UDP socket、持久化 API、`setTimeout`/`setInterval`、Node 内置模块、`__filename`/`__dirname`。

### 6.2 全局 `app` API

所有注册方法（`app.static`/`app.get` 等路由、`app.notFound`、`app.every`/`app.cron`、`app.proxy`）仅在加载阶段可用；加载完成后在处理器或定时任务中再次调用会抛错。

#### `app.baseURL`、`app.assetVersion`、`app.settings`

- `app.baseURL`：`site.toml` 的 `[site] base_url` 字符串。
- `app.assetVersion`：运行时按 `public/**` 内容计算的 10 位十六进制 SHA-256 摘要。
- `app.settings`：来自 `site.toml` 的 `[site.settings]` 的 JS 值（运行时直接解析并深度冻结，属性本身不可写/不可配置），加载阶段、处理器、notFound、定时任务均可读；嵌套对象/数组只读，非严格模式赋值被忽略、严格模式抛错；未配置时为冻结空对象 `{}`；不自动展开环境变量，也不暴露 `process.env`。
- 不再提供 `app.data`：页面内容数据归站点 JS 模块所有（如 `require("./lib/site-data")`），不再由 `site.toml` 注入。

#### 静态目录：`app.static(prefix, dir)`

- `prefix` 必须以 `/` 开头；支持 `/` 或 `/static` 等，不允许 `?`、`#`、`\`、NUL、`..`、`//` 或 `/api` 前缀；末尾 `/` 自动规范移除。
- `dir` 为相对站点根目录的目录路径；拒绝空串、绝对路径、反斜杠、`..` 越界；目录必须存在且为文件夹，解析符号链接后仍在站点根目录内。
- 允许注册多个前缀；重复前缀为加载错误；请求按**最长前缀优先**匹配，按路径边界匹配（`/static` 不匹配 `/static2`）；命中后只在该目录内解析，不回退到更短前缀。
- 宿主**不隐式挂载 `public/`**；纯静态站点也必须注册静态目录（如 `app.static("/", "public")`），动态站点可只注册资源目录（如 `app.static("/static", "public/static")`）。
- 静态解析支持 clean URL（`/services` 与 `/services/` → `services/index.html`）、`index.html`、现有缓存/内容类型策略；只允许 `GET`/`HEAD`（其他方法 405 `Allow: GET, HEAD`）；禁止目录列表。
- 安全：使用 Go 1.24 `os.OpenRoot`（阻止符号链接/`..` 逃逸）；拒绝反斜杠、NUL、任意 `..` 段；`site.toml`、根 `index.js`、`public/` 之外的所有 `.js` 服务端模块永不静态暴露（即使 JS 注册 `app.static("/", ".")`）。

#### HTTP 路由

- 注册：`app.get`、`app.post`、`app.put`、`app.patch`、`app.delete`、`app.head`、`app.options`、`app.any`，签名 `(path, handler)`。
- `path` 以 `/` 开头，不允许 `?`、`#`、`\`、NUL、`..` 段；只支持**精确路径匹配**（不支持 `:param`、通配符或正则）。
- `/api/healthz` 为宿主保留路径，JS 注册该路径报错。
- 同一方法 + 路径重复注册报错；`any` 作为所有方法兜底，具体方法优先于 `any`。
- 优先级：宿主 `/api/healthz` > 反向代理 `app.proxy` 匹配 > 精确方法处理器 > `any` 处理器 > 静态目录 > `app.notFound` > 根静态 404.html / 纯文本 404。
- 方法不匹配（路径已注册但无该方法和 `any`）：405 JSON `{"ok":false,"error":"不支持的请求方法"}`，`Allow` 列出已注册方法（存在 `GET` 时包含 `HEAD`）。
- `HEAD`：优先 `head` 处理器；没有则回退 `get` 处理器并抑制响应 body；再回退 `any`。
- `/api`、`/api/*` 保留给路由，不进入静态回退；未命中返回 404 JSON `{"ok":false,"error":"接口不存在"}`。
- 非 `/api` 的 `GET`/`HEAD` 未命中路由与静态目录时，若有 `app.notFound` 处理器则调用它；否则回退根静态挂载 `404.html`（HTTP 404、`text/html; charset=utf-8`、`Cache-Control: no-cache`，HEAD 无 body），没有则纯文本 404。非 GET/HEAD 的非 API 未匹配请求保持 405 `Allow: GET, HEAD`。

#### 404 处理器：`app.notFound(handler)`

- 加载阶段注册且仅允许注册一个函数；重复注册/非函数/运行期注册报错。
- 在非 `/api` 的 GET/HEAD 请求未命中任何路由与静态文件时调用，遵循与其他处理器相同的 `ctx`、响应助手、状态码、运行时总超时（`[site] runtime_timeout`，默认 2 秒）、async/Promise 与错误语义。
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

#### async/await 与 Promise

- 处理器可以是 `async function (ctx) { ... }` 或返回原生 Promise 的普通函数；宿主等待 Promise settled 后按上面的返回值规则转换响应。
- Promise resolve 的 `ctx.json(...)` 等响应对象正常发送；reject/未捕获异常记录 ERROR 并返回 500 JSON `接口处理失败`；整个处理器（含所有 `await`/数据库查询/HTTP 请求）总超时默认 2 秒，可由 `site.toml` 的 `[site] runtime_timeout` 配置（10ms–10m），超时返回 504 JSON `接口处理超时`。
- 同一站点 JS 始终在单事件循环串行执行；`await` 数据库查询期间不会阻塞其他请求，多个请求可有在途查询/事务。Promise continuation 通过 goja 异步上下文跟踪绑定到所属请求/定时任务操作，共享 Promise 不会串用请求上下文。
- 加载阶段 `index.js` 保持同步，不支持顶层 `await`；`app.db` 终端操作只能在请求处理器、`app.notFound` 或定时任务中调用。

### 6.3 模板渲染 `ctx.render(templateName, data[, status])`

- `templateName` 必须是 `templates/` 下 `.html` 模板的基本文件名（如 `"home.html"`）；不允许路径分隔符、`\`、NUL、`..`；模板不存在返回 500 JSON `接口处理失败` 并记录 ERROR（站点/路由/模板名）。
- `data` 可选 JS 对象（省略/`undefined`/`null` 视为空对象；非对象返回 500 错误并记录 ERROR）。
- `status` 可选，默认 200；提供时必须是 `200..599` 整数（如 404 页面传 404）。
- 模板数据合并顺序（后者覆盖前者）：
  1. 自动基础变量：`BaseURL`=`site.toml [site].base_url`；`AssetVersion`=运行时计算的 `public/**` 资源摘要；`Year`=服务器当前年份；`Path`=请求 `ctx.path`；`Canonical`=`BaseURL + Path`（`BaseURL` 为空时为 `Path`）；`OGImage`=`BaseURL + "/static/img/og-cover.png"`（`BaseURL` 为空时为 `/static/img/og-cover.png`）；
  2. 处理器传入的 `data`（站点内容数据由 JS 模块如 `lib/site-data.js` 合并后通过 `data` 传入）。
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
- 回调无参数（需要时间可用 `new Date()`），返回值忽略；回调可以是 `async` 函数或返回 Promise；与请求在同一站点事件循环串行执行，不重叠；等待 Promise settled 后才安排下一次调度；单次执行（含所有 `await`/数据库查询/HTTP 请求）总超时默认 2 秒（可由 `[site] runtime_timeout` 配置），超时或异常记录 ERROR 后继续后续调度。
- 热重载/停止时旧 runtime 的全部定时任务被取消（不再安排下一次调度），先停止旧 runtime 再启动新 runtime 定时任务。

### 6.5 执行隔离、超时与错误

- 每个请求的 JS 处理器与定时任务都在该站点事件循环中执行，同一 runtime 不会并发执行。
- 请求体上限 64KB：超出返回 413 JSON `{"ok":false,"error":"请求内容过大"}`，处理器不会执行。
- 处理器/notFound/定时任务单次执行总超时默认 2 秒（来自 `site.toml` 的 `[site] runtime_timeout`，范围 10ms–10m；同步或 async，包含所有 `await`、数据库查询与内置 HTTP 请求）：`vm.Interrupt` 中断当前 JS 执行段，数据库查询/HTTP 请求通过操作 context 取消，HTTP 返回 504 JSON `{"ok":false,"error":"接口处理超时"}`；超时/Stop 后宿主数据库/HTTP 结果不再 resolve/reject、不执行宿主回调、不写旧响应，不污染下一次请求或定时任务；站点代码自行创建的 JS Promise 若在超时后被 JS resolve，goja 仍可能运行其 JS continuation，但宿主操作已结束，其中的数据库/HTTP 调用会立即抛错 `操作已结束`。
- 未捕获异常/Promise reject/返回值 getter 或 Proxy 抛错/序列化失败/非法状态码：记录 ERROR（站点、路由、错误信息，不记录请求体/响应体），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`；同步与异步路径一致。
- 热重载/Stop 取消全部在途异步操作、数据库查询、HTTP 请求、反向代理请求与旧健康检查，等待 HTTP 请求引用释放后关闭连接池。
- 提供 `console.log/info/warn/error`，映射到宿主 `slog`（带 `site`、`phase`、`route`/`task` 与消息；不自动记录请求/响应体）；HTTP/反向代理日志只记录站点、路由/pattern、上游 URL、方法与路径与安全错误摘要，不记录请求/响应体、Authorization/Cookie、查询串敏感值或 TLS 私钥。
- 站点加载/重载脚本同样受该总超时限制（默认 2 秒）；加载失败（缺少 index.js、JS 编译/执行错误、模板解析错误、注册/代理配置校验失败）记录 ERROR，站点保留 Host 映射但不可用：`/api/*` 返回 500 JSON `{"ok":false,"error":"站点服务不可用"}`，其他路径返回 500 纯文本 `站点服务暂不可用`；不影响其他站点。

### 6.6 自动热重载与站点发现

- 每站点后台每 1 秒轮询 `index.js`、已加载/尝试加载过的模块文件、`templates/**` 目录列表、`site.toml` 是否存在及其 `ModTime`/`Size`、`public/**` 文件大小/修改时间；
  - 变化后在全新 runtime 解析模板、直接解析 `site.toml`（域名/证书/设置/超时/数据库配置）并重新计算资源摘要、执行新 `index.js`；**成功才替换**并停止旧事件循环/旧定时任务/旧反向代理健康检查（取消在途操作与代理请求、关闭旧数据库连接池）；新请求使用新 runtime/新模板/新代理表；
  - 失败（语法/顶层抛错/模块缺失/模板解析失败/注册或代理配置校验失败/超时）记录 ERROR，**保留旧 runtime、旧路由、旧静态目录、旧代理表、旧模板、旧定时器、旧数据库连接池和旧内存状态**，同一文件状态不会每秒重复报错，直到文件再次变化；
  - 模板/模块新增、删除、缺失文件出现后按文件变化重试。
- 未知 Host 触发站点目录重扫，最多每 1 秒一次（并发未知 Host 共享一次扫描）：
  - 扫描/加载/停止新站点 runtime 在 registry 写锁外执行，不阻塞已有 Host 的请求；
  - 发现新站点目录时加载其 runtime（成功或失败均建立 Host 映射；失败站点可按文件变化热重载恢复）；
  - 已存在且 `site.toml`（含 `base_url`/`settings`/`runtime_timeout`/`databases` 等）与 `public/**` 资源摘要未变的站点保留当前 runtime 与内存状态，不会因重扫重置；配置/资源变化会重建 runtime 并使用新连接池、超时与资源摘要；
  - 被删除的站点（目录或 `site.toml` 删除）停止 runtime、定时任务与 watcher 并从映射移除；
  - `site.toml` 严格校验：`id` 必须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`，`[[site.domains]]` 非空且为合法非通配符域名；重复 `id`/重复 Host/多个 `default=true` 先到生效并记录 ERROR；无效站点记录 ERROR 并跳过，不创建泄漏 runtime；
  - 未匹配 Host 且有默认站点时使用默认站点，否则静态请求 404、`/api/*` 404 JSON。

### 6.7 多数据库连接、读写分离 `app.db` 与 async/await

配置了 `[databases.<name>]`（或兼容 `[database]`）的站点才存在 `app.db`（未配置时为 `undefined`）。每个命名连接独立管理主库/写库 GORM 池与可选只读池；首次操作才在 worker goroutine 中惰性打开连接池，**站点加载阶段不连接数据库**；各连接/各池的 DSN 缺失、DSN 非法、连接/查询失败只影响该连接/该次操作，以 rejected Promise（JS `Error`，可 `try/catch`）返回并记录错误，不影响静态页面、其他连接或 db 连接对象存在性。GORM 日志静默，不记录 SQL 参数值/表单内容/DSN。主库/只读 DSN 直接配置在 `site.toml`（生产真实 DSN 仅写入服务器 `site.toml`，0600，不提交仓库），修改后通过 watcher 或未知 Host 重扫自动重建 runtime 并关闭旧连接池。

`app.db` 是**可调用函数对象**（未配置时 `undefined`）：

```js
// 向后兼容：默认连接的代理方法/属性
const rows = await app.db.table("contact_messages")
  .where("interest = ?", "其他合作")     // 字符串 + ? 参数
  .where({ consent: 1 })                 // 对象等值条件（空对象忽略）
  .select("reference", "name", "created_at")
  .order("created_at desc")
  .limit(20)
  .offset(0)
  .find();                               // Array<Object>
const one = await app.db("main").table("contact_messages").where({ reference: id }).first(); // Object|null
const n = await app.db.main.table("contact_messages").count();                               // number
const names = await app.db("analytics").table("events").pluck("name");                       // any[]

await app.db.table("contact_messages").create({ reference: id, name: "张三" });      // 写主库
await app.db.table("contact_messages").where({ reference: id }).update({ name: "李四" });
await app.db.table("contact_messages").where({ reference: id }).delete();

const rows2 = await app.db.raw("SELECT * FROM contact_messages WHERE name = ?", name); // 自动读（只读池）
const res = await app.db.exec("CREATE TABLE IF NOT EXISTS t (id INTEGER PRIMARY KEY)"); // 写主库

// 显式只读/主库句柄
const replicaRows = await app.db.read.table("contact_messages").find();  // 只读轮询/回退主库
const primaryRows = await app.db.write.table("contact_messages").find(); // 强制主库
await app.db.write.exec("UPDATE contact_messages SET name = ? WHERE reference = ?", "x", id);

const out = await app.db.transaction(async function (tx) {
  await tx.table("contact_messages").create({ reference: id, name: "张三" });
  return { done: true };
});
```

- 连接与调用：`app.db` 为默认连接代理，也支持 `app.db()`（返回默认连接对象）、`app.db("name")`、`app.db.name`；`app.db` 的 `table/raw/exec/transaction/read/write` 等价于默认连接的同名访问。默认连接不存在时调用默认入口/代理方法或访问 `read`/`write` 抛错 `未配置默认数据库连接，请使用 app.db("名称") 或 app.db.<名称> 访问`；访问不存在的名称抛错 `数据库连接不存在: <name>`。旧 `[database]` 的连接名为 `default`；单个命名连接未显式 `default = false` 时自动作为默认连接。
- 每个连接对象（`app.db("name")`/`app.db.name`）提供 `table`、`raw`、`exec`、`transaction`、`read`、`write`；`read` 句柄只提供 `table`/`raw`（写终端 `create/update/delete` 返回 rejected Promise `只读连接不支持写操作`，无 `exec`/`transaction`）；`write` 句柄提供 `table/raw/exec/transaction` 且全部强制主库。
- 自动读写路由（默认连接对象）：读操作 `find/first/count/pluck/raw` 走只读轮询/回退逻辑（`raw` 约定用于 SELECT/只读查询；写 SQL/DDL 请用 `exec` 或 `write.raw`）；写操作 `create/update/delete/exec` 与 `transaction` 始终走主库。未配置 `read_dsns` 时读操作直接走主库。
- 只读路由：每次读操作按轮询选择起始只读池并依次尝试全部只读连接（打开/查询失败均尝试下一个）；任一成功即返回；全部失败时记录 WARN（`只读数据库连接失败，回退主库`，字段含 `site`、`connection`、错误摘要；不含 SQL 参数/请求体），回退主库执行同一只读查询；主库失败则 reject 主库错误。操作总超时（`runtime_timeout`，默认 2 秒）context 取消后不再继续尝试/回退。
- 链式查询构造器：`where(query, ...args)`/`where(object)`、`select(...columns)`、`order(expr)`、`limit(n)`、`offset(n)`；终端 `find()`、`first()`、`count()`、`pluck(column)`、`create(obj|array)`、`update(obj)`、`delete()`；根/句柄 `raw(sql, ...args)`、`exec(sql, ...args)`、`transaction(async fn)`。
- 所有终端操作返回 Promise；`update`/`delete` 必须带至少一个 `where`（否则 reject），`create` 空对象/空数组 reject；`transaction` 回调 resolve 后提交并 resolve 回调结果，throw/reject/数据库错误时回滚并 reject 原始错误（Promise 拒绝原因抛错时安全回滚并返回通用拒绝错误）；事务回调内全部 `table/raw/exec`（含读操作）都使用同一主库事务连接；操作超时由运行时总超时机制（`runtime_timeout`，默认 2 秒）取消并返回 HTTP 504；`tx` 只提供 `table/raw/exec`，不支持嵌套事务（`tx.transaction` 为 `undefined`，事务中调用任意连接的 `transaction` reject）。
- 表名/`pluck` 列名做简单标识符校验（拒绝 `;`、空格等）；`where` 参数、对象条件、`create`/`update` 值由 GORM 参数化绑定；`where`/`order`/`select`/`raw`/`exec` 中的 SQL 片段由站点代码编写，用户输入必须通过参数或对象条件传入。
- 返回行是普通 JS 对象：`NULL`→`null`，数值/布尔/字符串直接返回，`time.Time`→ISO8601 字符串，`[]byte`→字符串；GORM 查询结果列名即 JS 字段名。
- `where` 字符串参数语法为 GORM 占位符 `?`；`raw` 用于返回结果集的只读 SQL，`exec` 用于 DML/DDL；`raw`/`exec` 均返回 Promise 并由操作 context 取消。
- 每个操作使用所属请求/定时任务的总超时 context（`runtime_timeout`，默认 2 秒）；超时后查询取消，宿主数据库结果晚到时不再 resolve/reject Promise 或执行 JS continuation；已结束操作中的 `app.db` 终端调用立即抛错 `操作已结束`。`Stop`/热重载取消全部在途查询与事务并在请求收尾后关闭该站点所有连接的主库/只读 `sql.DB` 池。

### 6.8 内置 CommonJS 工具库（`http` / `hash` / `crypto` / `jwt` / `url`）

通过 `require("http")`、`require("hash")`、`require("crypto")`、`require("jwt")`、`require("url")` 加载；bare 名优先解析，每个 runtime 缓存同一模块对象，只读使用，不在加载阶段访问环境变量或文件系统。

**`http`**：Promise 异步客户端，请求方法只能在请求处理器、`app.notFound` 或定时任务中调用（绑定当前操作 context，加载阶段调用抛错；操作超时/Stop/热重载会中止在途请求并忽略迟到结果）。

```js
const http = require("http");
const res = await http.post("https://api.example.com/v1/items", {
  headers: { "X-API-Key": app.settings.apiKey },
  query: { page: 1, q: "a b" },          // 值支持字符串/数字/布尔/数组；null/undefined 忽略
  body: { name: "demo" },                // 非字符串自动 JSON 序列化，并在未显式设置 Content-Type 时补 application/json
  timeoutMs: 5000,                       // 可选；实际截止时间受剩余操作超时约束
  followRedirects: true,                 // 默认 true；maxRedirects 默认 5
  maxRequestBytes: 4 * 1024 * 1024,      // 默认 4 MiB
  maxResponseBytes: 4 * 1024 * 1024,     // 默认 4 MiB（解压后同样计入）
  decompress: true,                      // 默认 true（支持 gzip 响应解压）
  responseEncoding: "utf8",              // utf8（默认）| base64
  tls: { insecureSkipVerify: false, serverName: "", caPem: "", clientCertPem: "", clientKeyPem: "" }
});
// res: { status, ok, url, headers(小写键、多值以 ", " 连接), body, bytes(解码前字节数) }
```

- 便捷方法：`http.request(url, options)` 与 `http.get/head/post/put/patch/delete(url, options)`；`get/head/post/...` 强制对应 HTTP 方法，`request` 默认 GET 并允许 `options.method`；仅接受 `http://`/`https://` URL。
- 仅网络/超时/大小限制/重定向上限/TLS 或协议错误/取消等 reject Promise；非 2xx 响应正常 resolve（由 JS 根据 `res.status` 判断）。
- 重定向：301/302/303 将非 HEAD 请求转为 GET 并清空 body，307/308 保留方法与 body；跨 origin 重定向删除 `Authorization`/`Cookie`；超过 `maxRedirects` reject。
- `headers` 与 `query` 的 null/undefined 值忽略；`body` 为字符串原样发送，为对象/数组按 JSON 发送；请求体/响应体分别受 `maxRequestBytes`/`maxResponseBytes` 正整数限制；响应 headers 的小写键多值逗号连接。
- TLS 默认校验证书，可按请求用 `tls.caPem` / `serverName` / `insecureSkipVerify` / 成对 `clientCertPem`+`clientKeyPem` 覆盖；PEM 可来自 `app.settings`；日志不记录请求/响应体、Authorization/Cookie 或密钥。

**`hash`**（同步，加载阶段与运行时均可用）：算法大小写不敏感 `md5`/`sha1`/`sha256`/`sha384`/`sha512`；编码 `utf8`（默认输入）/`hex`（默认输出）/`base64`/`base64url`。
- `hash.createHash(algorithm)` / `hash.createHmac(algorithm, key[, keyEncoding])` 返回 `{ update(data[, inputEncoding]), digest([outputEncoding]) }`（`digest` 只能调用一次）；
- 便捷函数：`hash.md5/sha1/sha256/sha384/sha512(data[, outputEncoding])`、`hash.hmac(algorithm, key, data, { keyEncoding, dataEncoding, outputEncoding })`。

**`crypto`**（同步）：
- 随机/编码：`randomBytes(length[, encoding])`（默认 hex，长度 1–1 MiB）、`randomUUID()`、`timingSafeEqual(a, b[, encoding])`（长度不同返回 `false`）；`base64Encode/base64Decode/base64urlEncode/base64urlDecode/hexEncode/hexDecode`（编码默认 utf8 输入、hex 输出，解码默输出 utf8）。
- AES-CBC（PKCS#7）：`aesCbcEncrypt({ key, iv, data, keyEncoding, ivEncoding, dataEncoding, outputEncoding, padding })` / `aesCbcDecrypt({...})`，默认 utf8 输入、base64 输出、padding=true；非法密钥/IV/padding 抛错。
- AES-GCM：`aesGcmEncrypt({ key, data, aad, keyEncoding, dataEncoding, aadEncoding, nonceLength, outputEncoding })` 返回 `{ nonce, ciphertext, tag }`（默认 12 字节 nonce、16 字节 tag、base64 编码）；`aesGcmDecrypt({...})` 校验 tag 失败抛错。
- RSA：`rsaSign({ algorithm: "RSA-SHA256"|"RSA-SHA384"|"RSA-SHA512"|"RSA-SHA1", privateKeyPem, data, dataEncoding, outputEncoding })` 与 `rsaVerify({ algorithm, publicKeyPem, data, signature, dataEncoding, signatureEncoding })` 返回布尔；PEM 支持 PKCS#1/PKCS#8/PKIX/证书公钥。
- ECDSA：`ecdsaSign/ecdsaVerify({ algorithm: "ES256"|"ES384"|"ES512", privateKeyPem/publicKeyPem, data, ..., format })`，`format` 默认 `ieee`（固定长度 `r||s`，JWT 使用），可选 `der`；P-256/P-384/P-521 对应。

**`jwt`**（同步）：签名使用 base64url 无 padding，ECDSA 使用 IEEE P1363。
- `jwt.sign(payload, key, options?)`：`algorithm` 支持 `HS256/384/512`、`RS256/384/512`、`ES256/384/512`（默认 HS256）；支持 `expiresIn`（秒数或 `"1h"` duration 字符串）、`notBefore`、`issuer`、`audience`、`subject`、`header`、`keyEncoding`；未提供 `iat` 时自动添加当前秒级时间戳。
- `jwt.verify(token, key, options?)`：校验签名、拒绝 `alg:none` 与不支持算法、要求 `alg` 匹配 `options.algorithms`（字符串或数组）或默认允许列表、校验 `exp`/`nbf`（支持 `clockToleranceSeconds`、`ignoreExpiration` 可跳过过期）、`issuer`/`audience`；返回 payload 对象，失败抛 JS `Error`；HS 算法拒绝 PEM 形式密钥以防算法混淆。
- `jwt.decode(token, { complete?: boolean })`：不验签；默认返回 payload，`complete: true` 返回 `{ header, payload, signature }`；格式错误抛错。

**`url`**（同步）：
- `url.parse(input)` 返回 `{ protocol, hostname, port, host, pathname, search, query, hash }`（重复 query key 为数组）；`url.format(obj)` 生成 URL；
- `url.encodeQuery(value)` / `url.decodeQuery(input)` 支持字符串/对象/数组（重复 key 按数组，数组编码为重复 key）；`url.percentEncode(value)` 使用 RFC3986 编码（空格 `%20`、保留 `~`、编码 `*`）；不提供 DNS 解析。

### 6.9 反向代理 `app.proxy(pattern, config)`

加载阶段纯配置注册，配置必须是可导出的普通 JS 值（不支持函数/每请求回调）；命中后由 Go 层直接转发，不进入 goja、不创建 JS 操作上下文、不受 `runtime_timeout` 限制。

```js
app.proxy("/api", {
  match: "prefix",                 // exact | prefix（默认，按路径边界匹配）| regex（Go RE2 匹配 r.URL.Path）
  methods: ["GET", "POST"],        // 可选；缺省匹配标准方法 GET/HEAD/POST/PUT/PATCH/DELETE/OPTIONS
  upstreams: [
    "http://127.0.0.1:9001",
    { url: "http://127.0.0.1:9002/base", weight: 2, backup: false }
  ],
  loadBalancer: "weightedRoundRobin", // roundRobin | weightedRoundRobin（默认，平滑权重）| leastConn | random
  healthCheck: {
    enabled: true, path: "/health", intervalMs: 5000, timeoutMs: 2000,
    unhealthyAfter: 3, healthyAfter: 2, expectedStatus: [200]
  },
  rewrite: {
    stripPrefix: "/api", pathRegex: "^/v1/(.*)$", replacement: "/$1", addPrefix: "",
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
  tls: { insecureSkipVerify: false, serverName: "", caPem: "", clientCertPem: "", clientKeyPem: "" },
  websocket: true,
  streaming: { flushIntervalMs: -1 }, // -1 立即刷新（SSE），0 不周期刷新，正数按间隔刷新
  compression: { gzip: false },       // false 删除上游 Accept-Encoding 由外层 gzip 处理；true 透传/协商 gzip 并避免双重压缩
  maxBodyBytes: 10 * 1024 * 1024,
  errorResponse: { status: 502, body: "Bad Gateway", headers: {} }
});
```

- 约束：`pattern` 必须以 `/` 开头且不含 `?`/`#`/NUL；`match` 默认 `prefix`；同一站点重复注册相同 `pattern`、未知字段、非法值、非法 URL/header/regex/TLS PEM 或函数值导致加载失败并保留旧 runtime。配置可直接引用 `app.settings` 中的普通值（上游、token、TLS PEM 等）。
- 匹配优先级：先按 `methods` 过滤；再 `exact > 最长 prefix > regex 注册顺序`；代理优先于 JS 路由、静态目录与 `app.notFound`；宿主 `/api/healthz` 仍优先于代理。命中代理后的失败返回 `errorResponse`，不会落入 JS notFound/静态 404。
- 上游与负载均衡：`upstreams` 必填非空，元素为 `http(s)://` URL 字符串或 `{ url, weight?, backup? }`（`weight` 默认 1 正整数，`backup` 默认 false；URL 可含基础路径，不可含用户信息/查询/锚点）；健康检查启用时优先健康主上游，全部主上游不健康时使用健康 backup；无可用上游返回 `errorResponse`。健康检查按上游独立后台 GET 探测（启动乐观健康并立即首轮探测，连续失败/成功达阈值切换健康状态）；随 runtime 启动，Stop/热重载停止旧协程。
- 改写顺序：`stripPrefix`（边界匹配，剩余为空补 `/`）→ `pathRegex`/`replacement`（必须同时配置，Go 正则替换）→ `addPrefix` → 拼接上游 URL 基础路径；查询参数按 `remove` → `set` 覆盖 → `add` 追加保留其他；请求/响应头按 `remove` → `set` → `add`（值为字符串或字符串数组，头名合法且拒绝 CR/LF 与 hop-by-hop 头）；`host` 覆盖上游 `Host`，`preserveHost=true` 保留客户端 Host；自动维护 `X-Forwarded-For`/`X-Forwarded-Proto`/`X-Forwarded-Host`，移除 hop-by-hop 头。
- 超时/重试/请求体：`connectMs` 连接超时、`responseMs` 等待响应头超时、`idleMs` 空闲连接/流式读超时（均正整数）；`retry.attempts` 为总尝试次数（含首次，1–10），仅当方法在 `retry.methods` 且发生 transport/超时错误或命中 `retry.statuses` 时重试，优先切换其他健康上游，等待 `backoffMs * attempt` 线性退避并遵守请求取消；启用重试时请求体先缓冲并受 `maxBodyBytes` 限制，其他情况流式转发；超过 `maxBodyBytes`（Content-Length 或读取流）返回 413 JSON `{"ok":false,"error":"请求内容过大"}`；最终失败返回最后一次上游响应或 `errorResponse`。
- TLS/流式/协议：`tls` 应用于所有 https 上游（默认校验证书，`serverName` 覆盖 SNI/校验名，`caPem` 替换根证书，`clientCertPem`/`clientKeyPem` 成对用于 mTLS，PEM 在加载时校验）；`websocket` 默认 true 支持 Upgrade 双向流式转发，false 时拒绝 Upgrade（426）；响应体流式复制不聚合，`streaming.flushIntervalMs` 控制刷新；`compression.gzip=false` 删除上游 `Accept-Encoding`，由站点外层 gzip 中间件处理客户端压缩；`true` 保留上游 gzip 并不再二次压缩。
- 错误/日志：无可用上游、transport 错误、响应超时等返回 `errorResponse`（默认 502 `Bad Gateway`，`headers` 可覆盖默认 `Content-Type: text/plain; charset=utf-8`）；日志记录站点、pattern、上游 URL、方法、路径与错误摘要，不记录请求/响应体、Authorization/Cookie、查询敏感值或 TLS 私钥。代理请求使用独立请求 context，客户端断开、Stop 或热重载时取消上游请求；代理响应不进入 goja 单事件循环，因此阻塞的 JS 处理器不会阻塞代理请求。

---

## 7. 构建

### 7.1 一键构建（推荐）

```powershell
# Windows PowerShell（在项目根目录执行；默认版本 1.10.2）
.\build.ps1 -Version 1.10.2
```

脚本会：

1. 以 `CGO_ENABLED=0`、`-trimpath`、`-s -w` 构建三个平台二进制；
2. 清空并遍历 `sites\*` 中含 `site.toml` 的目录，使用 `dist\xinfu-site-windows-amd64.exe -generate sites\<id> -out dist\sites\<id>` 生成每个站点。

| 文件 | 目标平台 |
| --- | --- |
| `dist/xinfu-site-windows-amd64.exe` | Windows x64 |
| `dist/xinfu-site-linux-amd64` | Linux x64（常见云服务器） |
| `dist/xinfu-site-linux-arm64` | Linux ARM64（ARM 云主机） |
| `dist/sites/<id>/` | 每个站点的运行产物（`site.toml`、`index.js`、JS 模块、`templates/`、`public/`） |

### 7.2 手动构建与生成

```bash
# 当前平台二进制
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -X main.version=1.10.2" -o xinfu-site .

# Linux amd64 交叉编译
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 \
  go build -trimpath -ldflags "-s -w -X main.version=1.10.2" -o dist/xinfu-site-linux-amd64 .

# 生成站点
./xinfu-site -generate sites/guizhouxinfu -out dist/sites/guizhouxinfu
```

> 修改模板、样式、JS 模块、字体、图片、页面处理器、`site.toml` 或 `[databases.<name>]` 配置（含主库/只读 DSN）时：重新执行 `-generate`（或 `build.ps1`）并上传站点目录即可，**不需要重新编译/上传二进制**；运行时 watcher 会重载站点配置与连接池，生产也可重启服务立即生效。修改 Go 代码（runtime、模板引擎、require、调度器、数据库 API、SSL 等）时才需要重新构建二进制。

---

## 8. 配置项

命令行参数优先于环境变量：

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-addr` | `XF_ADDR` | `:8080` | HTTP 监听地址 |
| `-data` | `XF_DATA_DIR` | `data` | 自动 SSL 数据目录（保存 `ssl-state.json`、`acme-account.key`）；生产联系表单 SQLite（`contact.db`）也放在该目录，由站点 `[databases.<name>].dsn` 直接配置 |
| `-base-url` | `XF_BASE_URL` | 空 | 对外访问地址，例如 `https://guizhouxinfu.com`；去首尾空白与末尾 `/`，非空时必须为合法 `http(s)://`（不含路径/查询/锚点），非法时启动记录 ERROR 并退出（退出码 1）。以 `https://` 开头时启用 HTTP→HTTPS 重定向 |
| `-sites-dir` | `XF_SITES_DIR` | 空 | 站点根目录覆盖项（优先级最高）；未设置时读取 `config.toml` 的 `[sites].root`，无配置时默认 `<可执行文件目录>/sites` |
| `-trust-proxy` | `XF_TRUST_PROXY` | `false` | 保留兼容参数（当前无服务端限流，不使用客户端 IP） |
| `-generate` | — | 空 | 静态生成模式：站点源目录（需同时指定 `-out`） |
| `-out` | — | 空 | 静态生成模式：输出目录 |
| `-config` | `XF_CONFIG` | 空 | 应用配置文件路径；未指定时读取**可执行文件同目录**的 `config.toml` |
| `-version` | — | — | 打印版本号后退出（优先于 `-generate`） |

自动 SSL 的 ACME 邮箱/目录只从 `config.toml` 的 `[acme]` 读取，不再通过命令行或环境变量配置。**所有 DNS provider、部署驱动凭据与数据库 DSN 直接配置在站点 `site.toml` 中**，不再使用环境变量或 `aliyun.env` 文件：

- 阿里云 DNS：`[site.certificates.<name>.dns]` 的 `access_key_id`、`access_key_secret`
- 腾讯云 DNSPod：`[site.certificates.<name>.dns]` 的 `secret_id`、`secret_key`
- 阿里云 ALB 部署：`[site.certificates.<name>.deploy]` 的 `access_key_id`、`access_key_secret`（`aliyun-alb`）
- 数据库：`[databases.<name>]` 的 `dsn` 与可选 `read_dsns`（多个 DSN 直接写入 TOML 数组）

缺少某类凭据只影响使用该 provider/driver 的证书，不影响其他证书与站点 HTTP 服务。生产环境的真实密钥只存在于服务器上的 `/mnt/app/website/sites/<id>/site.toml`（权限 `0600`），**不提交到 Git/仓库**；仓库中的 `sites/<id>/site.toml` 不包含生产密钥，部署时保留或重新写入服务器 `site.toml` 的凭据字段。数据库示例：

```toml
[databases.main]
driver = "sqlite"
dsn = "file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"
default = true
```

> 站点 `site.toml` 含生产密钥，请设置 `chmod 600` 并确保备份安全；SQLite 目录必须可写（当前 `data/` 已在 `ReadWritePaths` 内）。

### 8.1 `config.toml`

应用级 TOML 配置文件，默认放在**可执行文件同目录**（线上为 `/mnt/app/website/config.toml`），**不要放到 `/etc`**。仅包含站点根目录与 ACME 账户/目录配置，**不包含域名、证书、provider、部署驱动或 ALB 监听**：

```toml
[sites]
root = "sites"                      # 相对路径相对于 config.toml 所在目录；省略时默认 "sites"

[acme]
email = "admin@example.com"         # 可选
directory = ""                      # 留空 = Let's Encrypt 生产；测试可填 Staging
```

配置解析规则：

- 只允许 `[sites]`（`root`）与 `[acme]`（`email`、`directory`）；未知字段报错。
- 出现 `[[certificates]]`、`[alb]` 或 `[acme].region` 直接报错并提示迁移到站点 `site.toml` 的 `[[site.domains]]`／`[site.certificates.<name>]`／`[site.certificates.<name>.deploy]`。
- ACME 邮箱/目录只从本文件读取；无 `config.toml` 时使用默认值（Let's Encrypt 生产、无联系邮箱），不再读取环境变量或旧命令行参数。
- 配置文件解析/校验失败：记录 ERROR 日志；SSL 跳过自动管理，站点根目录回退默认 `<可执行文件目录>/sites`，**静态站点仍继续启动**。
- 自动 SSL 目标全部来自 `<sites-root>/*/site.toml` 的 `[site.certificates]`；没有站点配置证书时自动 SSL 关闭。
- 站点根目录优先级：`-sites-dir` / `XF_SITES_DIR` → `-config` / 同目录 `config.toml` 的 `[sites].root`（相对配置文件目录）→ 无配置时 `<可执行文件目录>/sites`。
- 修改站点域名/证书/provider/部署驱动配置后需重启服务生效（运行时热重载不会重配 SSL 管理器）。

---

## 9. 多站点运行行为

- **启动加载**：NewSiteServer 在开始监听前扫描 `<sites-root>/*/site.toml`，为每个站点创建 runtime 并执行根目录 `index.js`（同时解析 `templates/**`）；数据库连接池延迟到首次数据库操作才打开，数据库配置/DSN 不可用不影响站点加载与静态页面。
- **Host 匹配**：请求 `Host` 规范化为小写、去端口、去末尾 `.` 后匹配 `site.toml` 的 `[[site.domains]].host`。
  - 匹配成功：由该站点 runtime 处理请求；
  - 未匹配：触发站点目录重扫（默认最多每秒一次）；仍无匹配则使用 `default = true` 站点；没有默认站点时静态返回 404、`/api/*` 返回 404 JSON。
- **静态文件**：完全由站点 JS 的 `app.static` 注册；不注册静态目录的站点静态请求走路由/notFound/404；`/api/healthz` 宿主保留。
- **共享中间件**：安全响应头（CSP、`X-Content-Type-Options`、`X-Frame-Options`、`Referrer-Policy`、`Permissions-Policy`）；可压缩文本响应自动 gzip；`-base-url` 为 `https://` 且 `X-Forwarded-Proto: http` 时，除 `/api/healthz` 外的请求 301（GET/HEAD）或 308（其他方法）跳转 HTTPS。
- **健康检查**：`GET/HEAD /api/healthz` 由宿主处理（站点 JS 注册该路径会被拒绝）；其他方法 405 `Allow: GET, HEAD`。
- **缓存策略**：JS 渲染 HTML 响应默认 `Cache-Control: no-cache`；静态 HTML `no-cache`；CSS/JS `public, max-age=31536000, immutable`；`sitemap.xml`/`robots.txt` 由 JS 路由按需设置（默认 `no-store` 或文本响应默认 `no-store`，如需缓存可由响应头覆盖）；图片/字体等 `public, max-age=604800`。

### 9.1 新增/部署一个站点

无需修改 Go 二进制：

1. 新建独立目录 `sites/<id>/`：`site.toml`（仅 Go 配置：`[site]` 含 `[[site.domains]]`/可选 `[site.certificates.<name>]`，加可选 `[databases.<name>]`）、根 `index.js`、可选 JS 模块（含内容数据模块如 `lib/site-data.js`）、可选 `templates/*.html`、可选 `static/**`（→ `public/static/**`）与可选 `public/**`（静态文件）。
2. 纯静态站点：`index.js` 只需 `app.static("/", "public");`；动态站点在 `index.js` 注册路由，用 `ctx.render` 渲染模板，可按需注册 `app.every`/`app.cron`/`app.notFound`；需要数据库时在 `site.toml` 添加 `[databases.<name>]` 并直接配置 `dsn`（可按需配置 `read_dsns`），生产真实 DSN 仅写入服务器 `site.toml`（0600，不提交仓库），并在 `index.js`/模块中使用 `async`/`await` + `app.db` / `app.db("name")` / `.read` / `.write`。
3. 生成并上传：
   ```powershell
   .\build.ps1 -Version 1.10.2
   # 或仅生成该站点：
   go run . -generate sites\<id> -out dist\sites\<id>
   ```
   将 `dist/sites/<id>/` 整体上传到服务器 `<sites-root>/<id>/`（线上为 `/mnt/app/website/sites/<id>/`）。
4. 域名与证书：在站点 `site.toml` 的 `[[site.domains]]` 添加一个或多个路由域名；需要自动证书时添加 `[site.certificates.<name>]`（配置 `zone`、可选 `extra_domains` 通配符、内联 `[site.certificates.<name>.dns]`、`deploy`），并在对应 `[[site.domains]]` 通过 `certificate = "<name>"` 绑定；`aliyun-alb` 需配置 `listener_id`/`region`/`default`，`local` 固定写入 `<data>/certs/<siteID>/<certName>/`。将路由域名 DNS 解析到目标后重启 `xinfu-site`，SSL 管理器在启动时汇总所有站点证书目标并按需签发/部署。
5. 新站点目录上传后，未知 Host 请求触发重扫即可发现并加载（默认节流 1 秒）；重启 `xinfu-site` 可立即生效并完成自动 SSL 目标汇总。若配置了 `[databases.<name>]`，在新站点服务器 `site.toml`（0600）直接写入主库 `dsn` 及可选 `read_dsns`（SQLite 路径需位于可写目录），不使用环境文件。
6. 验证：`curl -H 'Host: <新域名>' http://127.0.0.1:8080/` 与 `/api/healthz`；如使用数据库，验证 `app.db` 路由写入/查询成功，并在 `dsn` 缺失时确认静态页面仍可访问。
7. 移除站点：删除 `<sites-root>/<id>/site.toml`（或整个目录）后触发未知 Host 重扫（或重启服务），对应 runtime/watcher/定时任务/数据库连接池停止；站点不再参与 SSL 目标汇总（需重启服务生效），历史证书与 ALB 绑定不会自动删除。

---

## 10. 站点数据流

```text
sites/<id>/site.toml([site]+domains+certificates+[databases.<name>]) + templates/ + static/ + public/ + index.js + lib/*.js(含 site-data.js)
        │  xinfu-site -generate sites/<id> -out <out>
        ▼
<out>/site.toml（站点唯一配置，运行时直接读取）
      + index.js + JS 模块 + templates/ + public/{static/**, ...}
        │  部署到 <sites-root>/<id>/；DNS/部署凭据与主库/只读 DSN 直接配置在服务器 site.toml（0600）
        ▼
宿主启动：扫描各站点 site.toml → 汇总 certificates 为 SSL 目标 → 创建站点 runtime（校验并解析 site.toml）→ 解析 templates/*.html → 执行 index.js
        │  app.static / app.get... / app.notFound / app.every / app.cron
        │  databases 配置（直接 DSN）仅在首次 DB 操作时才惰性打开各连接的主库/只读 GORM 池
        ▼
请求 → Host 匹配站点 → 路由处理器（单事件循环 + goja；同步或 async/Promise）
        │  require("./lib/site-data") 合并内容数据 → ctx.render(template, data[, status]) → Go html/template
        │  自动 BaseURL/AssetVersion/Year/Path/Canonical/OGImage + JS 传入 data
        │  await app.db... → 读轮询只读池/失败回退主库；写/事务走主库 → 事件循环 resolve/reject Promise
        ▼
HTML/JSON 响应；未命中路由/静态 → app.notFound → 404.html 或根静态 404.html/纯文本 404
定时任务 → 站点事件循环串行执行（支持 async）→ 异常/超时日志 → 继续下一次调度
联系表单 → async 校验 → SQLite contact_messages → 每日 cron 清理超过 1 年记录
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
- `website` 为蜜罐字段：通过请求格式/字段类型检查后，非空时直接返回成功编号（不进行业务校验，**不写库**）。
- 校验通过（非蜜罐）：`async` 处理器惰性执行 `CREATE TABLE IF NOT EXISTS contact_messages`（及 `created_at` 索引，Promise 缓存；失败清除缓存可立即重试，初始化超时留下的陈旧 Promise 在约 2.1 秒后被丢弃重建以避免永久卡死），然后写入 SQLite；成功：`200 {"ok":true,"id":"XF-YYYYMMDD-XXXXXX"}`。
- 校验失败：`422 {"ok":false,"error":"请检查表单中标出的内容。","fields":{...}}`，不写库。
- 请求格式错误 / 非法 JSON / 非对象 / 未知字段 / 字段类型错误：`400 {"ok":false,"error":"请求格式有误，请刷新页面后重试。"}`，不写库。
- 超过 16KB（UTF-8 字节）：`413 {"ok":false,"error":"提交内容过长，请精简后重试。"}`，不写库。
- 非 POST 方法（如 `GET /api/contact`）：宿主返回 `405`，`Allow: POST`。
- 数据库未配置/DSN 未配置/连接或写入失败：记录不含表单内容的错误日志（`保存联系表单失败 <错误摘要>`），返回 `500 {"ok":false,"error":"提交失败，请稍后重试。"}`，不返回虚假编号；静态页面及其他路由不受影响；服务端没有 `leads.jsonl`，无存储失败与提交限流（如需防刷可在 ALB/WAF 处理）。
- 存储表 `contact_messages`（SQLite，位于 `/mnt/app/website/data/contact.db`，通过站点 `[databases.main].dsn` 直接配置）：

```sql
CREATE TABLE IF NOT EXISTS contact_messages (
  reference VARCHAR(32) NOT NULL PRIMARY KEY,
  name VARCHAR(100) NOT NULL,
  company VARCHAR(100) NOT NULL DEFAULT '',
  phone VARCHAR(24) NOT NULL DEFAULT '',
  email VARCHAR(120) NOT NULL DEFAULT '',
  interest VARCHAR(100) NOT NULL,
  message TEXT NOT NULL,
  consent INTEGER NOT NULL DEFAULT 1,
  created_at VARCHAR(40) NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_contact_messages_created_at ON contact_messages (created_at);
```

- 只保存清洗后的称呼/公司/手机/邮箱/咨询方向/需求描述、参考编号、同意标记（`1`）与 UTC ISO 提交时间；不记录 IP、User-Agent、请求头等。
- 保留期限 1 年：`index.js` 注册每日 cron `"17 3 * * *"` 调用 `contact.cleanup`（async），删除 `created_at < now - 365 天` 的记录；清理失败只记录 `清理联系表单失败` 日志，不影响后续调度。
- 联系页、隐私说明与 `lib/pages.js` metadata 已同步更新：准确说明表单提交后会保存联系信息仅用于业务沟通、保存期限 1 年且到期自动删除、可通过办公地址或负责人查阅/更正/删除；成功面板显示“提交成功”与参考编号；不再出现旧版不持久化表述。

---

## 12. 自动 SSL 证书（ACME + 可插拔 DNS provider / 部署驱动）

程序内置多证书自动管理（`config.go` / `acme.go` / `ssl.go` / `aliyun.go` / `dnspod.go` / `deploy_*.go`）：使用 Let's Encrypt ACME DNS-01 签发证书；每个证书在 `site.toml` 内联配置 DNS provider 参数（`[site.certificates.<name>.dns]`，支持 `aliyun`/`dnspod`、直接凭据/endpoint/TTL）与部署驱动（`aliyun-alb` 或 `local`，`aliyun-alb` 直接配置凭据）；后台协程每 12 小时检查一次，每张证书到期前 30 天独立自动续签。不需要外部脚本或 cron。

**配置归属**：应用 `config.toml` 只提供 `[sites]` 与 `[acme]`（ACME 邮箱/目录，见第 8.1 节）；域名、证书、DNS provider 与部署驱动全部属于站点，配置在 `site.toml` 的 `[[site.domains]]` 与 `[site.certificates.<name>]`（见第 5 节）。启动时程序直接扫描 `<sites-root>/*/site.toml`，把各站点的 `certificates` 聚合为 SSL 目标并校验：

| 站点字段 | 必填 | 说明 |
| --- | --- | --- |
| `site.domains[].host` | 是 | 路由域名，精确域名（不支持通配符），也用于 Host 匹配 |
| `site.domains[].certificate` | 否 | 绑定到某证书分组；绑定的 host 自动进入该证书 SAN |
| `site.certificates.<name>.zone` | 是 | 该组域名所属 DNS Zone；同组所有 SAN 须属于该 Zone 或其子域（跨 Zone 拆成多张证书） |
| `site.certificates.<name>.extra_domains` | 否 | 仅加入证书 SAN 的额外域名（如 `*.guizhouxinfu.com` 通配符），不参与路由 |
| `site.certificates.<name>.dns.type` | 是 | 内联 DNS provider：`aliyun`（Alidns）或 `dnspod`（腾讯云 DNSPod API 2021-03-23）；旧顶层 `dns_provider` 已移除并报错提示迁移 |
| `dns.access_key_id` / `dns.access_key_secret` | 条件 | `aliyun` DNS 直接凭据（生产仅写入服务器 `site.toml`，0600，不提交仓库） |
| `dns.secret_id` / `dns.secret_key` | 条件 | `dnspod` DNS 直接凭据 |
| `dns.endpoint` | 否 | DNS API endpoint，合法 `http(s)://` URL；默认 Alidns/DNSPod 官方地址 |
| `dns.ttl` | 否 | TXT 记录 TTL，60–86400 整数，默认 600 |
| `site.certificates.<name>.deploy.driver` | 是 | 部署驱动：`aliyun-alb` 或 `local` |
| `deploy.listener_id` | 条件 | `aliyun-alb` 必填，目标 ALB HTTPS 监听 ID |
| `deploy.region` | 否 | `aliyun-alb` 可选，默认 `cn-hangzhou` |
| `deploy.default` | 否 | `aliyun-alb` 可选；同一 `listener_id` 必须有且仅有一个 `true` |
| `deploy.access_key_id` / `deploy.access_key_secret` | 条件 | `aliyun-alb` 直接凭据（上传 CAS/同步 ALB 使用） |

聚合校验规则：每个证书分组至少绑定一个站点域名；证书最终 SAN 为绑定域名（按 `site.domains` 顺序）+ `extra_domains`，去重后 1–100 个且都在 `zone` 内；同一域名不能出现在多个证书；跨站点域名/证书标识不得重复；每个存在 `aliyun-alb` 目标的 listener 必须有且仅有一个 `default = true`（不同 listener 各自独立）；`local` 不允许 `listener_id`/`region`/`default`；任一站点 `site.toml` 缺失/非法/冲突时启动记录 ERROR 并跳过自动 SSL，HTTP 站点继续运行。修改域名/证书/provider/驱动配置需重新生成站点并重启服务生效。

三种模式通过站点证书配置组合：

- **共用证书（SAN）**：多个 `[[site.domains]]` 绑定同一个 `certificate = "website"`，或在该分组添加 `extra_domains`；
- **不共用证书**：站点内多个 `[site.certificates.<name>]` 分组（或跨站点证书）；同一 listener 下 `deploy.default = true` 作为默认证书，其余绑定为 ALB 443 扩展（SNI）证书；不同 listener 各自维护默认证书；
- **泛域名证书**：`*.` 不包含主域，需一起配置；例如 `site.domains` 绑定主域、`extra_domains = ["*.guizhouxinfu.com"]`（或直接把通配符列入额外 SAN）。

**DNS provider**

- `aliyun`：使用阿里云 Alidns `AddDomainRecord` / `DeleteDomainRecord` / `DescribeDomainInfo`；直接读取该证书 `[site.certificates.<name>.dns]` 的 `access_key_id` / `access_key_secret`；`dns.endpoint` 可覆盖默认 `https://alidns.aliyuncs.com`，`dns.ttl` 控制 TXT 记录 TTL（默认 600）。
- `dnspod`：使用腾讯云 API 3.0（`dns.endpoint` 默认 `https://dnspod.tencentcloudapi.com`，版本 `2021-03-23`，TC3-HMAC-SHA256）；`CreateRecord` 添加 TXT、`DeleteRecord` 删除（按 zone + RecordId）、`DescribeDomainList` 的 `EffectiveDNS` 查询权威 NS；直接读取该证书 `dns.secret_id` / `dns.secret_key`；`dns.ttl` 控制 TXT TTL（默认 600）。
- 缺少某证书所需凭据或调用失败只影响该证书的签发并记录该证书 ERROR，不影响其他证书、其他 provider 或站点 HTTP；凭据只存在于服务器 `site.toml`（0600，不提交仓库），不写入日志/状态文件。
- `ssl-state.json` v2 新增可选 `deploy_driver`/`deploy_region` 字段；驱动切换或 ALB region 变更时旧状态失效并重新签发（旧状态缺字段保持兼容）；`aliyun-alb` 的校验会拒绝 `local:` 前缀证书标识。

**部署驱动**

- `aliyun-alb`：新证书上传到阿里云 CAS（名称 `<siteID>-<certName>-<UTC时间>`），再按目标 `listener_id` 同步：默认证书调用 `UpdateListenerAttribute`；扩展（SNI）证书先 `AssociateAdditionalCertificatesWithListener` 关联并轮询确认 `Associated`，续期时再解绑旧证书并轮询确认移除；列表查询自动处理 `NextToken` 分页；失败时下周期重试同步不重复签发，不解绑默认证书或其他目标使用中的证书。
- `local`：固定写入 `<data>/certs/<siteID>/<certName>/fullchain.pem`（0644）与 `privkey.pem`（0600），目录强制 0700；先完整写入两个临时文件，备份旧文件后成对替换，任一步失败回滚旧文件并清理临时/备份文件；状态 `cert_identifier` 为 `local:<fullchain SHA-256>`；文件缺失/内容不匹配/私钥为空时 `Validate` 失败并触发重新签发；不调用 CAS/ALB。

**证书生命周期与状态**

1. 启动时与每 12 小时逐证书检查；单张失败不影响其他证书与网站运行。
2. 需要签发/续期时：生成 ACME 订单 → 使用该证书的 DNS provider 添加 `_acme-challenge` TXT（主域与 `*.` 多条 TXT 共存）→ 查询权威 NS 确认生效 → 完成 DNS-01 验证并清理 TXT → 生成 ECDSA P-256 私钥与 CSR → 完成订单。
3. 部署驱动 `Provision` / 本地写入/上传后，按目标复合标识 `<siteID>/<certName>` 原子写入 `data/ssl-state.json`（v2 格式，0600），再执行 `Sync`；`aliyun-alb` 旧扩展证书 ID 保存在 `previous_cert_identifier` 中直至解绑确认成功。
4. 每个目标独立记录 provider/driver 与错误；证书私钥不写入状态文件（`local` 写入固定文件，CAS 上传不经本地长期保存）。
5. 旧版 v1 单证书状态文件视为无状态并重新签发为 v2；旧 `[[certificates]]` 的裸名称状态 key 不再匹配新复合标识，会重新签发；CAS 历史证书不自动删除。
6. `acme-account.key` 与 `ssl-state.json` 均保存在 `-data` 目录（0600）。

**凭证与权限**

- 凭据直接配置在站点 `site.toml`（生产仅存服务器 `site.toml`，0600，不提交仓库），不再使用环境变量：
  - 阿里云：`[site.certificates.<name>.dns]` 的 `access_key_id`/`access_key_secret` 与 `[site.certificates.<name>.deploy]` 的 `access_key_id`/`access_key_secret`
  - 腾讯云：`[site.certificates.<name>.dns]` 的 `secret_id`/`secret_key`
- 阿里云 RAM 自定义策略所需动作：`alidns:AddDomainRecord`、`alidns:DeleteDomainRecord`、`alidns:DescribeDomainInfo`、`yundun-cert:UploadUserCertificate`、`alb:ListListenerCertificates`、`alb:UpdateListenerAttribute`、`alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`（ALB 动作资源目前为 `*`，实测限定到监听/实例 ARN 会 403）。
- 腾讯云 DNSPod 凭证需有域名记录管理权限（`CreateRecord`/`DeleteRecord`/`DescribeDomainList`）。

**HTTP→HTTPS 跳转**

当 `-base-url` 以 `https://` 开头且请求头 `X-Forwarded-Proto: http`（由 ALB 监听开启注入）时，程序返回 301（GET/HEAD）或 308（其他方法）跳转到 `-base-url` 下的同一路径与查询串；`/api/healthz` 豁免。ALB 需开启 `X-Forwarded-Proto` 与 `X-Forwarded-For`。

**测试（Let's Encrypt Staging）**

```bash
/mnt/app/website/xinfu-site -addr 127.0.0.1:18081 -data /tmp/xinfu-ssl-staging \
  -config /tmp/xinfu-staging-config.toml
```

使用临时 `config.toml`（`[acme] directory` 指向 Staging、`[sites] root` 指向测试站点根目录）与临时数据目录/端口；测试站点证书建议使用 `deploy.driver = "local"` 避免改动生产 ALB，验证后清理临时目录（Staging 证书不会上传 CAS）。

**说明**

- Let's Encrypt 证书有效期 90 天，续期阈值 30 天；避免频繁删除 `ssl-state.json` 触发重签。
- 证书由 Let's Encrypt 免费签发；阿里云「个人测试证书（免费版）」没有公开的自动下单接口，因此未采用。
- `go.mod`（保持 `go 1.24.0`）：`golang.org/x/crypto v0.48.0`、`github.com/BurntSushi/toml v1.6.0`、`github.com/dop251/goja v0.0.0-20250630131328-58d95d85e994`、`gorm.io/gorm v1.31.2`、`gorm.io/driver/mysql v1.6.0`、`gorm.io/driver/postgres v1.6.0`（Go 1.20 兼容；最新版的 Go 1.25 要求未采用）、`github.com/glebarez/sqlite v1.11.0`（纯 Go SQLite，`CGO_ENABLED=0` 可构建），间接依赖含 `golang.org/x/text v0.34.0`、`github.com/go-sql-driver/mysql v1.8.1`、`github.com/jackc/pgx/v5 v5.6.0`、`modernc.org/sqlite v1.23.1`。

---

## 13. 部署（二进制 + 站点目录）

### 13.1 部署目录与步骤

```text
/mnt/app/website/
├── xinfu-site
├── config.toml
├── data/
│   ├── acme-account.key             # 0600
│   ├── ssl-state.json               # 0600
│   └── contact.db (+ -wal/-shm)     # SQLite 联系表单（首次提交创建）
└── sites/guizhouxinfu/{site.toml(0600，含生产凭据与 DSN),index.js,lib/*.js,templates/*.html,public/static/**}
```

部署/升级步骤：

1. 本地执行 `.\build.ps1 -Version 1.10.2`，确认 `dist/sites/guizhouxinfu/` 含唯一配置 `site.toml`（源自仓库站点 `site.toml`，不含生产密钥）、`index.js`、`lib/contact.js`、`lib/pages.js`、`lib/site-data.js`、`templates/*.html`、`public/static/**`，**不存在 `site.json`**，不含构建期页面 HTML、`sitemap.xml`、`robots.txt`、`server/`。
2. 上传 `dist/xinfu-site-linux-amd64` 与站点包到服务器，替换二进制并将站点产物放到 `/mnt/app/website/sites/<id>/`。
3. 如升级旧配置：`/mnt/app/website/config.toml` 只保留 `[sites]` 与 `[acme]`（`email`/`directory`），移除 `[[certificates]]`、`[alb]` 与 `[acme].region`；将域名/证书配置写入各站点 `site.toml` 的 `[[site.domains]]` 与 `[site.certificates.<name>]`（每个证书添加内联 `[site.certificates.<name>.dns]` 与 `[site.certificates.<name>.deploy]`：`aliyun-alb` 配置 `listener_id`/`region`/`default`，`local` 仅 `driver = "local"`；旧顶层 `dns_provider` 已移除并报错提示迁移）后重新生成站点。旧 `[site].hosts`、`alb_default`、`-ssl-domain` 与旧 SSL 参数已移除。
4. 配置生产凭据与数据库（直接写入服务器 `/mnt/app/website/sites/guizhouxinfu/site.toml`，`chmod 600`，不要提交仓库）：在 `[site.certificates.website.dns]` 写入阿里云 `access_key_id`/`access_key_secret` 或 DNSPod `secret_id`/`secret_key`，在 `[site.certificates.website.deploy]` 写入 `access_key_id`/`access_key_secret`（`aliyun-alb`），在 `[databases.main]` 写入 `dsn = "file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)"`；删除旧 `aliyun.env` 并从 systemd 移除 `EnvironmentFile=`（若从旧版本升级）；确认 `data/` 目录对运行用户可写（systemd `ReadWritePaths=/mnt/app/website/data`）。
5. `systemctl restart xinfu-site`，确认服务 active、日志无配置/站点/SSL/JS/模板/数据库错误。
6. 验证：
   - `https://guizhouxinfu.com/api/healthz` 返回 `version:1.10.2`；
   - `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 200 动态渲染；`/nope` 为模板渲染的自定义 404；HTTP 返回 301 到 HTTPS；
   - `/contact` 含“提交成功/保存/1 年/自动删除”，`/privacy` 含“保存期限/1 年/到期自动删除/查阅/更正/删除”，全站无旧版不持久化文案；
   - `/sitemap.xml` 与 `/robots.txt` 由 JS 路由返回正确内容/Content-Type；
   - `/static/css/site.css` 200 且长期缓存；`/site.toml`、`/site.json`、`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/lib/site-data.js`、`/templates/home.html`、`/static/` 返回 404；
   - `POST /api/contact` 合法 JSON 返回 200 编号，非法字段 422，蜜罐/422 不写库，`GET /api/contact` 405 `Allow: POST`，`/api/unknown` 404 JSON；
   - 在服务器查询 `/mnt/app/website/data/contact.db` 的 `contact_messages` 表确认成功记录字段与编号一致，且没有 `leads.jsonl`；缺 DSN 的失败语义已由本地测试覆盖（静态页面 200、接口 500 文案）。

### 13.2 systemd 示例

`/etc/systemd/system/xinfu-site.service`：

```ini
[Unit]
Description=Xinfu Technology official website
After=network.target

[Service]
Type=simple
WorkingDirectory=/mnt/app/website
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

> 程序自动读取 `/mnt/app/website/config.toml` 与各站点 `site.toml`；站点目录除 `site.toml` 外只读即可运行，SSL 状态与联系表单 SQLite 数据库写入 `-data` 目录（`data/` 需在 `ReadWritePaths` 中）。DNS/部署凭据与数据库 DSN 直接配置在服务器站点 `site.toml`（0600），不使用 `EnvironmentFile`/`aliyun.env`。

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

- 运行数据目录 `-data` 保存：自动 SSL 文件 `ssl-state.json`（多证书状态，0600）、`acme-account.key`（ACME 账户私钥，0600）；联系表单 SQLite 数据库 `contact.db`（WAL 模式可能伴随 `contact.db-wal`、`contact.db-shm`）。没有 `leads.jsonl`。
- 联系表单数据保留 1 年，`index.js` 的每日 cron 自动删除超过 365 天的记录；如需提前删除某条记录，可按 `created_at`/`reference` 在 `contact.db` 手工执行 SQL 或按隐私说明通过办公地址/负责人处理。
- 升级：替换二进制与站点产物、重启服务即可；`data/` 内的 SSL 状态与 `contact.db` 保持不动；升级/替换站点目录时需保留服务器 `site.toml` 中的生产凭据与 `dsn`（该文件 `0600`、不入库）。
- 备份：备份 `config.toml`、站点 `site.toml`（含生产凭据，0600）、`data/ssl-state.json`、`data/acme-account.key`、`data/contact.db`（连同 WAL/SHM 文件，或在维护窗口先做 SQLite 在线备份；注意权限，不要提交到仓库）、`data/certs/`（如使用 `local` 驱动）及站点目录（站点产物可由源码重新生成）。

---

## 14. 内容维护

- **修改 ICP 备案号 / 公司信息 / 服务 / 经营范围等站点内容数据**：编辑 `sites/guizhouxinfu/lib/site-data.js`（JS 模块，不再放 `site.toml`）。`site.toml` 只保留 Go 配置（`[site]` 域名/证书、`[databases.*]`）。修改后重新执行 `-generate`（或 `build.ps1`）并上传站点；开发时也可依赖 JS 模块热重载（约 1 秒）。
- **修改域名 / 证书配置**：编辑 `sites/guizhouxinfu/site.toml` 的 `[[site.domains]]` 与 `[site.certificates.<name>]`（配置 `zone`、`extra_domains`、内联 `[site.certificates.<name>.dns]`（`type`、直接凭据、`endpoint`、`ttl`）、`deploy`；`aliyun-alb` 配 `listener_id`/`region`/`default`/直接凭据，`local` 写固定 `<data>/certs/...`）；重新生成并上传站点、重启服务后生效。旧顶层 `dns_provider` 已移除并报错提示迁移。ACME 邮箱/目录只编辑 `config.toml` 的 `[acme]`，不再走环境变量。
- **修改站点设置 / 运行时超时 / 反向代理**：在 `site.toml` 的 `[site.settings]` 添加只读配置（`app.settings`，深度冻结）、`[site] runtime_timeout` 配置处理器/notFound/定时任务及 `app.db`/`http`/`await` 共享总超时（默认 2s，10ms–10m）；在 `index.js`/模块加载阶段调用 `app.proxy(pattern, config)` 注册反向代理；重新生成站点并上传后由 watcher/重启生效。代理配置/payload 不写入日志。
- **修改页面文案/结构**：编辑 `sites/guizhouxinfu/templates/*.html`（`layout.html` 为公共片段）；模板在运行时通过 `ctx.render` 渲染，修改模板文件后热重载生效（约 1 秒），生产建议重新生成上传。
- **修改页面路由/页面数据**：`lib/pages.js` 负责路由处理器、标题/描述/JSON-LD 与 `withSiteData` 合并；页面内容数据统一维护在 `lib/site-data.js`，由 `lib/pages.js` `require("./site-data")` 后在每个 `ctx.render` 调用中传入（含 404 页面）。
- **修改页面路由/标题/描述/JSON-LD**：编辑 `sites/guizhouxinfu/lib/pages.js`，在 `index.js` 中注册/调整路由；sitemap/robots 也由该模块生成。
- **修改颜色 / 间距 / 响应式**：`sites/guizhouxinfu/static/css/site.css` 顶部设计令牌（`:root`）。主要色值：松柏绿 `#122C25`、暖纸 `#F4EFE5`、柿子橙 `#E2643C`、珊瑚橙深色文字 `#D65B36` / `#A63F1E`。
- **修改前端交互/表单校验**：`sites/guizhouxinfu/static/js/site.js`；服务端表单规则与 SQLite 写入/清理在 `sites/guizhouxinfu/lib/contact.js`，两端需保持一致；隐私说明在 `templates/privacy.html`，联系页文案在 `templates/contact.html`，页面 metadata 在 `lib/pages.js`，修改留资/保留策略时需同步更新。
- **修改数据库配置/切换驱动/多连接与读写分离**：编辑 `site.toml` 的 `[databases.<name>]`（driver/dsn/read_dsns/default/连接池参数；旧 `[database]` 仍兼容），DSN 直接写在 TOML；生产真实 DSN 只配置在服务器 `site.toml`（0600，不提交仓库）。MySQL/PostgreSQL 需提供对应 DSN（如 MySQL `user:pass@tcp(host:3306)/db?charset=utf8mb4&parseTime=True&loc=Local`，PostgreSQL `host=... user=... password=... dbname=... sslmode=require`）；SQLite 使用 `file:` URI（可带 `_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`）。读操作使用 `read_dsns` 轮询并在全部失败后回退主库；`app.db("name")`/`app.db.name` 访问命名连接，`.read`/`.write` 显式指定只读/主库。
- **修改服务端接口/定时任务/静态目录/外部 HTTP 调用**：编辑 `sites/guizhouxinfu/index.js` 及其相对模块（`lib/*.js`）；处理器与定时任务回调支持 `async`/`await`/Promise，可使用内置 `hash`/`crypto`/`jwt`/`url` 与 `http` 客户端；生产通过重新生成并上传站点目录发布。
- **新增页面**：在 `sites/guizhouxinfu/templates/` 添加 `.html` 模板 → 在 `lib/pages.js` 添加页面数据/处理器（可调用 `ctx.render`）→ 在 `index.js` 注册 `app.get(path, handler)`；如需进入 sitemap，同步更新 `pages.sitemap` 的路径列表。
- **新增站点**：新建 `sites/<id>/`（独立 `site.toml`、`index.js`、模板、静态资源、服务端模块）；纯静态站点只 `app.static`；动态站点按需注册路由/模板/定时任务；`build.ps1` 或 `-generate` 生成并上传；详见第 9.1 节。
- **更新字体子集**：

  ```bash
  node scripts/fetch-fonts.mjs
  ```

  脚本会扫描 `sites/guizhouxinfu/templates/`、`sites/guizhouxinfu/static/js/` 与 `sites/guizhouxinfu/lib/` 的用字，访问 Google Fonts 下载 woff2 子集并重写 `sites/guizhouxinfu/static/css/fonts.css`。未重新生成时缺失字符会回退到系统宋体/黑体；生成字体会改变静态资源哈希，请随后重新生成站点。
- **字体许可**：Noto Serif SC、Noto Sans SC、Instrument Serif 均以 SIL Open Font License 1.1 发布，来自 Google Fonts；仅发布站点所需的字形子集。
- **素材**：站内所有插画、图标、Logo、favicon 与分享封面均由项目自身生成（SVG / PNG），无外部热链图片。若新增图片，放入 `sites/guizhouxinfu/static/img/` 后重新生成即可。

---


## 15. 已验证与未验证

2026-12-28 在本地与阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上完成 **v1.10.2**（所有密钥/DSN 直接写入 TOML，不再从环境变量读取）：

- 配置/测试：`site.toml` 的 DNS、ALB 部署与数据库直接支持 `access_key_id`/`access_key_secret`、`secret_id`/`secret_key`、`dsn`/`read_dsns`；已移除 `*_env`/`dsn_env`/`read_dsn_envs` 字段与所有运行时环境变量读取，旧字段按未知字段拒绝；凭据缺失只影响对应证书，错误不输出密钥/DSN；覆盖直接凭据解析与聚合、数据库直接 DSN、旧字段拒绝及密钥/DSN 不泄漏测试。`go test ./... -count=1`（`ok xinfu.site 19.220s`）、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.10.2` 通过；仓库与 `dist/sites/guizhouxinfu/site.toml` 仅含注释占位、不含生产密钥，产物无 `site.json`。
- 本地冒烟（v1.10.2）：临时站点在 `site.toml` 直接配置 `[databases.main].dsn`，`dist/xinfu-site-windows-amd64.exe`（127.0.0.1:18098）`/api/healthz` 返回 `1.10.2`；6 个页面、`/sitemap.xml`、`/robots.txt`、`/static/css/site.css` 200；`/nope`、`/site.toml`、`/site.json`、`/lib/site-data.js`、`/index.js`、`/templates/home.html` 404；`POST /api/contact` 返回 `{"id":"XF-20261228-1F6A8E","ok":true}` 并写入临时 SQLite 1 行；缺少阿里云凭据仅记录 SSL 错误，HTTP 服务正常。
- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（SHA256 `B8ED6E8966306D8075BD2E3BB5EE8FBE4FEB5F7F2D5320C3483246E1687C0ADE`）；站点包 `xinfu-site-v1.10.2.tar.gz`（SHA256 `1F49ED37F049C4163971F993749FAFE745E7892FF74B3419348F5976A2110E68`）解压至 `/mnt/app/website/sites/guizhouxinfu/`（不覆盖服务器 `site.toml`）；部署前备份原二进制、`config.toml`、旧 `site.toml`、`ssl-state.json` 与 unit 到 `/mnt/app/website/backups/v1.10.2/`。将 `aliyun.env` 的阿里云 AK/SK 与 `XINFU_DB_DSN` 以脚本写入服务器 `/mnt/app/website/sites/guizhouxinfu/site.toml`（DNS/Deploy 直接凭据 + `[databases.main].dsn`，权限 `0600`，未打印密钥）；从 `/etc/systemd/system/xinfu-site.service` 移除 `EnvironmentFile=` 并 `daemon-reload`；确认运行进程 environ 不含 `ALIBABA_*`/`XINFU_DB_*` 后删除 `/mnt/app/website/aliyun.env` 并清理临时 staging；`systemctl show -p EnvironmentFiles` 为空、`site.toml` 不含 `dsn_env`。
- 服务与页面：systemd `xinfu-site` active，启动日志 `version=1.10.2`；`https://guizhouxinfu.com/api/healthz` 与 `http://127.0.0.1:8080/api/healthz` 均返回 `version:1.10.2`；6 个页面、`/sitemap.xml`、`/robots.txt`、`/static/css/site.css` 200；`/nope`、`/site.toml`、`/site.json`、`/lib/site-data.js`、`/index.js`、`/templates/home.html` 404；启动后 `journalctl -u xinfu-site -p warning` 无记录，无 SSL 错误。
- 线上数据与证书：`contact_messages` 保持 6 行；`data/ssl-state.json` SHA256 保持 `d6e98f79cfba35fa8fa699443fcfc3d440b64084ae1b5b6f2f33b6e94270ec88`，key `guizhouxinfu/website`、证书标识 `29367949-cn-hangzhou` 不变（启动校验访问 ALB 成功，未重签或更新部署）。

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行（v1.10.1，站点配置改为 TOML 唯一来源，移除 `site.json` 中间产物）：

- 配置/生成器/运行时测试：`site.toml` 是唯一配置源；`-generate` 只复制 `site.toml` 并校验/打包其他资源，产物目录不再生成 `site.json`；服务端 registry、runtime、watcher 与 SSL 聚合直接解析 `<sites-root>/*/site.toml`；运行时从 `public/**` 计算 `asset_version`；`site.toml` 或 `public/**` 变化触发热重载，站点配置/资源变化触发 runtime 重建，加载失败或临时损坏 `site.toml` 保留旧 runtime；`/site.toml` 与 `/site.json` 均不可静态访问；旧 `site.json` 配置测试已迁移为 `site.toml`。
- 回归测试：v1.10.0 的 DNS 内联配置、`settings`/`runtime_timeout`、内置 CommonJS 工具库、反向代理、`app.db`、模板/静态安全、联系表单 SQLite 与 SSL 聚合测试全部保持通过；`go test ./... -count=1`（`ok xinfu.site 17.075s`）、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.10.1` 通过；`dist/sites/guizhouxinfu/` 仅含 `site.toml`（无 `site.json`）、`index.js`、`lib/`、`templates/`、`public/`。
- 本地冒烟（v1.10.1）：`dist/xinfu-site-windows-amd64.exe`（127.0.0.1:18096，临时 SQLite）启动日志 `version=1.10.1`；`/api/healthz` 返回 `1.10.1`；6 个页面及 `/static/css/site.css` 200；`/nope`、`/site.toml`、`/site.json`、`/lib/site-data.js` 404；`POST /api/contact` 返回 `{"id":"XF-20261228-ACB28A","ok":true}` 并写入临时 SQLite 1 行。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.10.1** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（SHA256 `1034052657875945054E97D9F65EF43B06578CE171462AFA016A3CCDC08E9976`）；站点包解压至 `/mnt/app/website/sites/guizhouxinfu/`（SHA256 `62F91555A927A7B4AE525D27466FA7E36E00F1A46E1A9CF06899AAAA3013CE45`）；部署前备份原二进制、`config.toml`、`ssl-state.json` 与旧站点包到 `/mnt/app/website/backups/v1.10.1/`；替换后服务器站点目录配置仅为 `site.toml`（`site.json` 已不存在），`config.toml`、`aliyun.env`、`data/`、`ssl-state.json` 保持不变。
- 服务与页面：systemd `xinfu-site` active，启动日志 `version=1.10.1`；`https://guizhouxinfu.com/api/healthz` 返回 `version:1.10.1`；6 个页面、`/sitemap.xml`、`/robots.txt`、`/static/css/site.css` 200；`/nope`、`/site.toml`、`/site.json`、`/lib/site-data.js` 404；`journalctl -u xinfu-site -p warning` 无记录。
- 线上数据与证书：`/mnt/app/website/data/contact.db` `contact_messages` 保持 6 行；`data/ssl-state.json` 目标 key `guizhouxinfu/website` 与证书标识 `29367949-cn-hangzhou` 保持不变；ALB 默认证书仍为 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）。

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行（v1.10.0，历史记录，当时仍使用 `site.json`）：

- 内联 DNS provider 测试：`[site.certificates.<name>.dns]` 解析 Aliyun/DNSPod 默认值、自定义环境变量名/endpoint/TTL、provider 字段隔离、未知字段/非法 env/endpoint/TTL/旧顶层 `dns_provider` 拒绝、`site.json` 脱敏 `dns` 输出；聚合构造 `SSLCertTarget.DNS`、多账号凭证隔离；fake HTTP server 覆盖 Aliyun/DNSPod 自定义 endpoint/Host/签名/TTL 与错误不泄漏密钥。
- 站点设置与运行时超时测试：`[site] runtime_timeout` 默认/75ms/非法范围（5ms、11m、abc 等）、`[site.settings]` 标量/数组/嵌套表转 JSON、`site.json` 输出；`app.settings` 深度冻结（加载/处理器可见、写入忽略/严格抛错）、registry 重扫在 `settings`/`runtime_timeout_ms` 变化时重建 runtime 并使用新超时；处理器/notFound/定时任务/DB/HTTP 共享总超时。
- 内置 CommonJS 工具库测试：`hash` 标准向量/HMAC/编码；`crypto` AES-CBC/GCM 往返与篡改/错误密钥、RSA/ECDSA 签验、随机字节/UUID/timingSafeEqual、编解码；`jwt` HS/RS/ES 签验、exp/nbf/iss/aud、拒绝 `alg:none` 与算法混淆（HS 拒绝 PEM）、拒绝非数字 exp/nbf 与 exp<=now、decode 签名格式校验；`url` 解析/格式化/查询编码解码/percentEncode；`http` `httptest` GET/POST/JSON/query/header/多值头/状态码/gzip（含空体 gzip 响应）/重定向（含 301/302/303/307/308 与跨 origin 删敏感头）/超时/操作总超时/请求与响应大小限制/TLS 默认拒绝与自定义 CA/跳过校验/加载阶段调用报错/每次请求后关闭空闲连接/日志不泄漏请求内容。
- 反向代理测试：`app.proxy` 加载阶段注册、非法配置/函数值/循环引用/重复 pattern/运行期调用报错、exact/prefix 边界/regex 顺序/methods 过滤优先级、代理覆盖 JS 路由/静态/notFound 且宿主 `/api/healthz` 优先、拒绝 `..`/编码路径穿越；路径/查询/请求与响应头/Host/preserveHost/X-Forwarded-*/hop-by-hop 与 `Proxy-*` 改写；错误响应与自定义响应/日志脱敏；四种负载均衡、备份与主备切换、健康检查阈值/首轮探测/连续失败与恢复/随 Stop 与热重载停止旧协程；重试状态/transport 错误/非幂等默认不重试/配置 POST 重放请求体/退避/耗尽；响应头超时/空闲超时/客户端取消/Stop 取消返回 errorResponse、101 升级错误释放上游连接；SSE 立即刷新与分块周期刷新、gzip 流式 Flush；WebSocket 双向升级与禁用 426；TLS 自签默认拒绝/跳过校验/自定义 CA/serverName/mTLS；gzip 协商与避免双重压缩；maxBodyBytes 已知长度与分块 413；直接 Go 转发证明（JS 处理器/notFound 计数 0、阻塞 JS 不影响代理、代理不受 JS 超时限制、Stop 取消在途代理请求）；registry 重载失败/临时损坏 `site.json` 保留旧 runtime、`app.settings` 属性只读。
- 本地构建/冒烟（v1.10.0）：`go test ./... -count=1`（`ok xinfu.site 17.565s`）、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.10.0` 通过；`dist/sites/guizhouxinfu/site.json` 证书为规范化脱敏 `dns:{type:"aliyun",access_key_id_env:"ALIBABA_CLOUD_ACCESS_KEY_ID",access_key_secret_env:"ALIBABA_CLOUD_ACCESS_KEY_SECRET",endpoint:"https://alidns.aliyuncs.com",ttl:600}` 与 `deploy:{driver:"aliyun-alb",listener_id:"lsn-5rt44j9d9ib4xkqjse",region:"cn-hangzhou",default:true}`，无 `dns_provider`/`data`/密钥值/DSN；本地临时 SQLite 冒烟（127.0.0.1:18092–18095）：`/api/healthz` 返回 `1.10.0`，`xinfu-site -version` 输出 `1.10.0`，6 个页面 200，`/nope`/`/site.json`/`/lib/site-data.js`/`/lib/pages.js`/`/index.js` 404，`/static/css/site.css` 200；`POST /api/contact` 返回 `{"id":"XF-20261228-08C2CA","ok":true}` 并写入临时 SQLite 1 行；缺少阿里云凭证时仅记录该证书错误，HTTP 服务正常。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.10.0** 并验证：

- 部署：初次部署 `dist/xinfu-site-linux-amd64` SHA256 `F4874E8F5A488A8F91E6373508CEFB5352187F082EE2516695108DCE8EEE0914`、站点包 SHA256 `5444DCAF61E7B6D9AABE7257681695C23133063624D27621AB63D96B76DEA9B2`；最终审查修复（代理循环配置/路径穿越/101 资源释放/gzip 流式 Flush/WriteTimeout、registry 失败保留旧 runtime、HTTP 空闲连接清理、JWT 声明校验、内联 DNS 显式 TTL 等）重新构建并部署：二进制最终 SHA256 `E85F84F17A1ED5374934F1C62D25B8BB1DDDF3910F9E7F273525482AE92227FB`，站点包最终 SHA256 `79D557D712969028ECE985A8280FF373CE0E489D76AFCCFEE4E4C89421691C0C`；站点解压至 `/mnt/app/website/sites/guizhouxinfu/`；部署前备份 `config.toml`、`site.json`、`ssl-state.json`、原二进制与站点包到 `/mnt/app/website/backups/v1.10.0/`；`site.json` 证书已输出脱敏内联 `dns:{type:"aliyun",access_key_id_env:"ALIBABA_CLOUD_ACCESS_KEY_ID",access_key_secret_env:"ALIBABA_CLOUD_ACCESS_KEY_SECRET",endpoint:"https://alidns.aliyuncs.com",ttl:600}` 与 `deploy:{driver:"aliyun-alb",listener_id:"lsn-5rt44j9d9ib4xkqjse",region:"cn-hangzhou",default:true}`；`config.toml`、`aliyun.env`、`data/`、`ssl-state.json` 保持不变。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.10.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`；`/mnt/app/website/xinfu-site -version` 输出 `1.10.0`；部署后 `journalctl -u xinfu-site -p warning` 无记录。
- 页面与静态安全：`https://guizhouxinfu.com/api/healthz` 返回 `version:1.10.0`；`/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy`、`/sitemap.xml`、`/robots.txt`、`/static/css/site.css` 200；`/nope`、`/site.json`、`/lib/site-data.js` 404。
- 线上数据与证书：`/mnt/app/website/data/contact.db` `contact_messages` 保持 6 行（未新增写入）；`data/ssl-state.json` 目标 key `guizhouxinfu/website` 与证书标识 `29367949-cn-hangzhou` 保持不变；ALB `list-listener-certificates --listener-id lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）。

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行（v1.9.0）：

- 配置/生成器测试：`config.toml` 仅接受 `[sites]`/`[acme]`（`email`/`directory`），拒绝 `[alb]`、`[[certificates]]`、`[acme].region` 并给迁移提示；证书 `dns_provider`（`aliyun`/`dnspod`）与 `deploy`（`aliyun-alb`/`local`）校验、`site.json` 输出、旧 `alb_default` 拒绝、同 listener 默认证书校验、多证书分组输出测试。
- DNS provider 测试：阿里云 Alidns 适配、DNSPod TC3-HMAC-SHA256 签名/请求头/请求体/响应解析/NS 查询/错误不泄漏凭证、缺失凭证只影响对应 provider。
- 部署驱动测试：`local` 固定路径/目录与文件权限/原子成对替换/第二次 rename 失败回滚保留旧 pair/指纹校验/私钥为空拒绝/文件缺失触发重签、`aliyun-alb` CAS+ALB 默认/扩展证书与失败重试回归、驱动切换 `local`→`aliyun-alb` 与 region 变更触发重签、混合 provider/driver 目标选择、缺少阿里云或腾讯云凭证隔离、多 listener 独立默认证书同步测试。
- 本地构建/冒烟（v1.9.0）：`go test ./... -count=1`（`ok xinfu.site 13.102s`）、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.9.0` 通过；`dist/sites/guizhouxinfu/site.json` 证书包含 `dns_provider:"aliyun"` 与 `deploy:{driver:"aliyun-alb",listener_id:"lsn-5rt44j9d9ib4xkqjse",region:"cn-hangzhou",default:true}`，无 `data`/DSN；本地临时 SQLite 冒烟（127.0.0.1:18091）`/api/healthz` 返回 `1.9.0`，6 个页面 200 且含公司名称/ICP，`/nope`、`/site.json`、`/lib/site-data.js` 404；`POST /api/contact` 返回 `XF-20261228-29668A` 并写入临时 SQLite 1 行；缺少阿里云凭证时仅记录该证书的部署驱动错误，HTTP 服务正常（已由测试覆盖）。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.9.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（最终 SHA256 `1CA091360484257F49C46521B5062F950E914E551E1E1AE3E3C301554CAD744C`；初次构建 SHA256 `509ED12434F112F8A75592788873D2462E89ED86E304EE92CE9FCA88CE2DCABB`）；站点包上传解压至 `/mnt/app/website/sites/guizhouxinfu/`（最终 SHA256 `8ECE3E6F32F3BA544C6E056E313F669647F446A2AA73AFC2471C4F1DD913FE8C`）；部署前备份配置/站点/状态到 `/mnt/app/website/backups/v1.9.0/`；`config.toml` 已迁移为仅 `[sites]`/`[acme]`（移除 `[alb]` 与 `[acme].region`，ACME 目录/邮箱保留为空默认 Let's Encrypt 生产）；`site.json` 证书含 `dns_provider:"aliyun"` 与 `deploy:{driver:"aliyun-alb",listener_id:"lsn-5rt44j9d9ib4xkqjse",region:"cn-hangzhou",default:true}`；`ssl-state.json`、`aliyun.env`、`data/contact.db` 保持不变。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.9.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`；`/mnt/app/website/xinfu-site -version` 输出 `1.9.0`；部署后 `journalctl` 警告级别无记录。
- 页面与静态安全：`https://guizhouxinfu.com/api/healthz` 返回 `version:1.9.0`；6 个页面 200 且包含公司名称/ICP；`/nope` 404 自定义模板；`/lib/site-data.js` 与 `/site.json` 均 404。
- 线上数据：`/mnt/app/website/data/contact.db` 既有 5 条记录保留；`POST /api/contact` 返回 200 `{"ok":true,"id":"XF-20261228-40E64F"}`，随后 `contact_messages` 共 6 行，新行 `上线验证`/`v1.9.0验证公司`/`13500135000`/`v19@example.com`/`软件定制与系统集成`/`consent=1`/`2026-12-28T02:46:56.656Z`。
- 自动 SSL：`ssl-state.json` 目标 key `guizhouxinfu/website` 与证书标识 `29367949-cn-hangzhou` 保持；`aliyun` DNS provider 与 `aliyun-alb` 部署驱动识别有效，未重签/改动 ALB；ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）。
- 最终审查修复（`local` 两文件备份/成对替换/失败回滚与目录 0700、驱动切换/region 变更与 `local:` 标识失效重签、生成器与运行时默认证书校验契约文档对齐、DNSPod 凭证隔离与 ACME provider spy 测试等）重新构建后已再次部署；复验 healthz 1.9.0、6 页面 200、`/nope`/`/site.json`/`/lib/site-data.js` 404、无 warning 日志、`contact_messages` 保持 6 行、ALB 默认证书不变。

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行（v1.8.0）：

- 站点域名/证书生成器测试：`[[site.domains]]` 单/多路由域名、无证书站点、多证书分组、`extra_domains` 通配符、`alb_default`、`certificate` 绑定 SAN 顺序；拒绝旧 `[site].hosts`、空/非法/通配符/重复 host、`base_url` 主机不在 domains、未定义/未绑定证书、非法名称/zone/extra、SAN 超出 zone/超过 100/重复、单站点多个 `alb_default` 等；`site.json` 输出 `hosts` 与展开的 `certificates` 且无 `data`/DSN。
- 应用配置/站点证书聚合测试：`config.toml` 仅接受 `[sites]/[acme]/[alb]`，出现 `[[certificates]]` 报错提示迁移到 `site.toml`；多站点 `site.json` 聚合为 `SSLCertTarget`、复合标识 `siteID/certName`、listener 有/无默认证书规则、跨站点重复域名/站点 ID/证书名校验、无效/缺失 `site.json` 报错、无证书站点关闭自动 SSL；`resolveSSLConfig` 覆盖显式/自动发现配置、无配置时应用级参数 fallback、无效站点元数据报错。
- SSL 测试：`SSLCertTarget.ID()`/`CASPrefix()`、状态与 CAS 名使用 `siteID/certName` 与 `siteID-certName-时间戳`、旧裸状态 key 不匹配并触发重签；原有续期、ALB 默认/扩展证书同步、失败重试测试回归通过。
- 本地构建/冒烟：`go test ./... -count=1`（`ok xinfu.site 12.645s`）、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.8.0` 通过；`dist/sites/guizhouxinfu/site.json` 键含 `id/hosts/default/base_url/asset_version/databases/certificates`（`hosts` 两项，`certificates` 为 `website`、zone `guizhouxinfu.com`、domains `["guizhouxinfu.com","www.guizhouxinfu.com","*.guizhouxinfu.com"]`、`alb_default=true`），无 `data` 与 DSN 值；`dist/sites/guizhouxinfu/lib/` 含 `contact.js`、`pages.js`、`site-data.js`。本地临时 SQLite 冒烟（127.0.0.1:18090）：`/api/healthz` 返回 `version:1.8.0`；6 个页面均 200 且包含公司名称/ICP（来自 `lib/site-data.js`）；`/nope`、`/site.json`、`/lib/site-data.js` 均 404；`POST /api/contact` 返回 `XF-20261228-D115FF` 并写入临时 SQLite `contact_messages` 1 行（本地无 AK/SK 时按预期记录跳过自动 SSL 的提示）。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.8.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（SHA256 `DB4D8AAB7B0A21A5A93685C7655159CDE18C98A175D9F2D1D626B3160477E454`）；站点包上传解压至 `/mnt/app/website/sites/guizhouxinfu/`（SHA256 `BA75140A0221540CED992D11AF7CB45F2A657A48EED6D1F21E275F8583A33710`）；部署前备份原 `config.toml`、站点目录与 `ssl-state.json` 到 `/mnt/app/website/backups/v1.8.0/`。已将 `/mnt/app/website/config.toml` 的 `[[certificates]]` 移除（仅保留 `[sites]`、`[acme]`、`[alb]`）；`site.json` 含 `hosts` 与 `certificates`（`website`/zone `guizhouxinfu.com`/3 个域名/`alb_default=true`），无 `data` 字段；`lib/site-data.js` 已部署。`ssl-state.json` 原 `wildcard` 状态已备份并迁移为复合标识 `guizhouxinfu/website`（现有证书 SAN `*.guizhouxinfu.com` 已覆盖 `www`，状态域名列表同步为新目标；证书标识保持 `29367949-cn-hangzhou`）；`aliyun.env` 与 `data/contact.db` 保持不变。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.8.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`；`/mnt/app/website/xinfu-site -version` 输出 `1.8.0`；部署后 `journalctl` 警告级别无记录。
- 页面与静态安全：`https://guizhouxinfu.com/api/healthz` 200 且返回 `version:1.8.0`；`/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200 且包含公司名称与 ICP 备案号；`/nope` 404 自定义模板；`/lib/site-data.js` 与 `/site.json` 均 404。
- 线上数据：`/mnt/app/website/data/contact.db` 既有 4 条记录保留；线上 `POST /api/contact` 合法提交返回 200 `{"ok":true,"id":"XF-20261228-D4C873"}`，随后 `contact_messages` 共 5 行，新行 `上线验证`/`v1.8.0验证公司`/`13700137000`/`v18@example.com`/`软件定制与系统集成`/`consent=1`/`2026-12-28T02:09:08.149Z`。
- 自动 SSL：迁移后的状态被识别为有效，启动未重签或改动 ALB；`ssl-state.json` 为 0600，ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）。

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行（v1.7.0）：

- `go vet ./...`、`go test ./... -count=1` 通过；`CGO_ENABLED=0 go build ./...` 通过；`build.ps1 -Version 1.7.0` 构建三平台二进制并生成 `dist/sites/guizhouxinfu`（`site.json` 仅含 `id/hosts/default/base_url/asset_version/databases`，无 `data`、无 DSN 值；`lib/site-data.js` 随 JS 模块复制）。
- 内容数据与 Go 解耦测试：`site.toml` 顶层内容数据（如 `[Company]`）被生成器拒绝并提示放入站点 JS 模块；`site.json` 不再包含 `data`；`app.data` 移除（`typeof app.data === "undefined"`）；`lib/pages.js` 通过 `require("./site-data")` 合并内容数据后渲染全部页面/404；`/lib/site-data.js` 静态访问返回 404；Xinfu 页面渲染仍包含公司名称、统一社会信用代码、ICP 等站点数据。
- 生成器/配置测试：`[databases.<name>]` 多连接/`read_dsn_envs`/`default` 规则、单连接自动默认、显式 `default=false`、多连接无默认、旧 `[database]` 规范化、`[database]` 与 `[databases]` 互斥、非法/保留连接名、重复/非法只读 env、未知字段、`site.json` `databases` 脱敏且不泄露 DSN、`databases` 变化触发 registry 重扫；原有模板/static/public/JS 复制、`[[pages]]` 拒绝、模板安全、asset_version、输出保护测试保持通过。
- 多数据库/读写分离测试：多个命名 SQLite 文件连接隔离读写、`app.db` 可调用/属性/`app.db("name")`/默认与无默认错误、旧 `site.json.database` 兼容、只读轮询顺序、只读失败尝试下一个、全部只读失败回退主库并记录 WARN（不泄漏参数）、主库失败返回错误、读/写句柄路由与只读写拒绝、事务内读写走主库、超时取消只读重试、Stop/重载关闭全部池；原有 GORM/联系表单测试全部回归通过。
- 异步运行时测试：async 处理器返回对象/ctx.json/undefined、Promise reject→500 日志（含拒绝原因 toString/Proxy 抛错立即 500/定时任务失败日志）、async notFound（含 HEAD）、2 秒/短超时总超时（含 while 循环）、超时后忽略迟到宿主 DB 结果且下一次请求正常、getter 抛错→500、已结束操作的 DB 调用立即抛 `操作已结束`、共享 Promise 并发请求不串上下文（`AsyncContextTracker`）、async 定时任务成功/拒绝/超时日志后继续调度、Stop/热重载取消在途 async 请求与事务并关闭连接池；原有模板/热重载/超时握手/registry 测试保持通过。
- GORM/数据库测试（SQLite 真实文件集成 + MySQL/PostgreSQL 驱动选择/无网络打开单元测试）：链式 `where`（字符串/对象）/`select`/`order`/`limit`/`offset`/`find`/`first`/`count`/`pluck`/`create`（单条/数组）/`update`/`delete`/`raw`/`exec`、空结果/字段类型转换/持久化跨 runtime、参数化防注入、非法表名/列名、无 where 的 update/delete 拒绝、空 create 拒绝、`transaction` 提交/同步与异步回调/throw 回滚/DB 错误回滚/嵌套拒绝、并发请求、超时取消事务回滚、迟到大查询不执行 continuation、缺 env/不可写 DSN 时静态路由 200 且 DB Promise reject、加载阶段 DB 调用失败、Stop/重载关闭旧连接池。
- Xinfu 集成测试：6 页面 200 动态渲染；`/contact` 含“提交成功/保存/1 年/自动删除”，`/privacy` 含“保存期限/1 年/到期自动删除/查阅/更正/删除”，全站无旧版不持久化文案，metadata 同步更新；`/nope` 404 模板（HEAD 无 body）；sitemap/robots/静态安全保持。联系表单真实 SQLite 写入：合法提交 200 编号并保存清洗字段/consent/UTC 时间（不存 IP/UA）、8 个方向与仅手机/仅邮箱、蜜罐/422/400/413/405 不写库、并发提交唯一编号、SQLite 写锁导致初始化超时后陈旧 schema Promise 自愈并恢复写入、清理仅删除超过 1 年记录并保留新记录、表缺失时清理不崩溃、数据库失败/缺 env 返回 500 `提交失败，请稍后重试。` 且静态页面正常。
- 本地端到端冒烟（`dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18089 -sites-dir dist\sites -base-url https://guizhouxinfu.com -data <temp>`，`XINFU_DB_DSN=file:<temp>/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`）：
  - `/`、`/about`、`/contact`、`/privacy` 200 且包含公司名称/ICP 备案号（来自 `lib/site-data.js`）；`/nope` 404 自定义模板；`/api/healthz` 返回 `version:1.7.0`；
  - `dist/sites/guizhouxinfu/lib/` 含 `contact.js`、`pages.js`、`site-data.js`；`site.json` 无 `data` 字段。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.7.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（SHA256 `C9CD3E00FD89BBDEC5F78DD9ACE7229907470351A5A52D0CD248733F286A501E`）；站点包上传解压至 `/mnt/app/website/sites/guizhouxinfu/`（SHA256 `B989604362571BAC0EDFE988A7558F0D82CB8A295730B60246B47CAC2D1543B2`）；`site.json` 仅含 `id/hosts/default/base_url/asset_version/databases`（无 `data` 字段），`lib/site-data.js` 已随站点部署；`config.toml`、`aliyun.env`、`data/` 中 SSL 与 `contact.db` 保持不变。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.7.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`；`/mnt/app/website/xinfu-site -version` 输出 `1.7.0`；`journalctl` 警告级别无记录。
- 页面与解耦验证：`https://guizhouxinfu.com/api/healthz` 200 `{"ok":true,"service":"xinfu-site","version":"1.7.0",...}`；`/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200 且均包含公司名称与 ICP 备案号（来自 `lib/site-data.js` 经 `lib/pages.js` 渲染）；`/nope` 404 自定义模板；`/lib/site-data.js` 与 `/site.json` 均 404。
- 线上数据与证书：`/mnt/app/website/data/contact.db` 的 `contact_messages` 既有 4 条记录完整保留；ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.6.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（最终审查修复后重新构建部署的二进制 SHA256 `FBE51C65DAD444016BE56391B61C44102308B2FAE7723DAE4016A9C740B71130`；初始 v1.6.0 二进制 SHA256 `7CABD5B95E1CE6C825866FE6ED7A29B7E0FA31F3FC9B6B76BC5E00F6D2CC9B7F`）；站点包上传解压至 `/mnt/app/website/sites/guizhouxinfu/`（最终站点包 SHA256 `E29E5A72C4EA1121935E9440F19D430C9C93376C4C1CE5317275956F5BB096AE`；初始站点包 SHA256 `0FD93F2CD0F60490B564BF4BD79931412F5131AAD3EFF107FCADCB477718042B`），`site.json` 已迁移为脱敏 `databases.main={driver:"sqlite",dsn_env:"XINFU_DB_DSN",default:true,...}`、无旧 `database` 字段、`data` 不含数据库配置；`config.toml`、`aliyun.env`、`data/` 中 SSL 与 `contact.db` 保持不变。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.6.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`；`/mnt/app/website/xinfu-site -version` 输出 `1.6.0`；`journalctl` 警告级别无记录。最终审查修复（单连接显式 `default=false` 运行时不再自动提升为默认连接、WARN 错误摘要脱敏、运行时连接名/默认冲突防御、`app.db(undefined)` 仅无参默认、补充只读查询错误回退测试）重新构建后已再次部署，复验 `/api/healthz` 1.6.0、6 个页面 200、`/nope` 404、`/site.json` 404，SQLite 既有 4 条记录完整保留。
- 页面与静态安全：`https://guizhouxinfu.com/api/healthz` 200 `{"ok":true,"service":"xinfu-site","version":"1.6.0",...}`；`/`、`/contact`、`/privacy` 200，`/contact` 含“提交成功”且无旧版不持久化文案；`/nope` 404；`/index.js`、`/site.json`、`/templates/home.html`、`/static/` 均 404。
- 线上联系表单与 SQLite：`POST /api/contact` 合法 JSON → 200 `{"ok":true,"id":"XF-20261228-34AC3C"}`；Python `sqlite3` 查询 `/mnt/app/website/data/contact.db` 确认 `row_count 4`（原有 3 条记录保留，包括此前测试记录），最新行 `赵六`、`上线验证公司`、`13600136000`、`zhao@example.com`、`数字营销与广告传播`、`consent=1`、`created_at=2026-12-28T01:09:02.754Z`。
- 自动 SSL：ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`），证书配置与状态保持有效。

v1.5.0 历史记录：在 ECS + ALB 部署并验证联系表单 SQLite 持久化、隐私文案、1 年清理与最终审查修复；v1.6.0 起支持多命名连接与读写分离并统一为 `[databases.<name>]`。

2026-12-28 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.5.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（最终审查修复后重新构建部署的二进制 SHA256 `4CA095707D9898B05B54BF18F254E72F8C9E24D238149117F0A413396D533A59`）；站点包上传解压至 `/mnt/app/website/sites/guizhouxinfu/`（最终站点包 SHA256 `3527AD8A44F95AF75F21459019621FF7193AF1B32BFB7DDAF5F29C7AE1F83768`；初始部署站点包 SHA256 `74918827FDA048CD3A457A37046A277DBBBD8F6A637A52EDEDDE45455B9B5C3D`），包含 `site.json`（脱敏 `database={driver:sqlite,dsn_env:XINFU_DB_DSN,...}`、`data` 不含 `database`）、`index.js`、`lib/contact.js`、`lib/pages.js`、`templates/*.html`、`public/static/**`；`/mnt/app/website/config.toml`、`/mnt/app/website/data/ssl-state.json`、`acme-account.key` 保持不变。首次在 `/mnt/app/website/aliyun.env`（0600）追加 `XINFU_DB_DSN=file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`（未打印文件内容）。
- 服务：systemd `xinfu-site` active，启动日志 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.5.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`；`/mnt/app/website/xinfu-site -version` 输出 `1.5.0`；`journalctl --since` 警告级别无记录。最终审查修复（contact schema 缓存超时自愈、Promise 拒绝原因抛错处理、已结束操作 DB 调用拒绝、超时测试去抖）重新构建后已再次部署并复验 `/api/healthz` 1.5.0、页面/404 与线上表单写入正常。
- 页面与文案：`https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200，`/` 含 ICP 备案号且 `Cache-Control: no-cache`；全站 6 个页面均不含旧版不持久化文案；`/contact` 含“提交成功/保存/1 年/自动删除”，`/privacy` 含“保存期限/1 年/到期自动删除/查阅/更正/删除/办公地址/负责人”；`https://www.guizhouxinfu.com/` 200；`http://guizhouxinfu.com/` 返回 301 到 HTTPS。
- 404/sitemap/robots/静态安全：`/nope` 404 且含 `notfound-code`/`Cache-Control: no-cache`；`/sitemap.xml` 200 `application/xml; charset=utf-8`、6 个页面 URL 且不含 `/404`/`/api`；`/robots.txt` 200 含 `Disallow: /api/` 与 sitemap；`/static/css/site.css` 200 immutable；`/index.js`、`/lib/contact.js`、`/lib/pages.js`、`/templates/home.html`、`/site.json`、`/server/contact.js`、`/static/` 均 404。
- 接口与 SQLite 写入：`GET /api/healthz` 200 `{"ok":true,"service":"xinfu-site","version":"1.5.0",...}`；`POST /api/contact` 合法 JSON → 200 `{"ok":true,"id":"XF-20261228-59C8C7"}`；非法字段 → 422 且 `fields` 含 `phone`/`consent` 等；蜜罐 → 200 假成功编号；`GET /api/contact` 405 `Allow: POST`；`GET /api/unknown` 404 JSON。通过 ECS 上 Python `sqlite3` 查询 `/mnt/app/website/data/contact.db`：初始部署后 `contact_messages` 仅 1 条记录（`row_count 1`，蜜罐/非法请求未写入），列名为 `reference,name,company,phone,email,interest,message,consent,created_at`，值 `XF-20261228-59C8C7`、`张三`、`测试公司`、`13800138000`、`zhang@example.com`、`软件定制与系统集成`、需求描述、`consent=1`、`created_at=2026-12-28T00:32:56.162Z`。最终审查修复重新部署后再次 `POST /api/contact` → 200 `{"ok":true,"id":"XF-20261228-72B4FC"}`；查询确认 `row_count 2`，新行 `李四`、`验证公司`、`13900139000`、`li@example.com`、`数据服务与技术咨询`、`consent=1`、`created_at=2026-12-28T00:49:56.347Z`；`data/` 含 `contact.db`/`contact.db-wal`/`contact.db-shm`（服务停止时 WAL 会被检查点合并），全站未产生 `leads.jsonl` 或任何留言文件。
- 自动 SSL：ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`、`IsDefault: true`）；`openssl s_client` 以 `guizhouxinfu.com` 与 `www.guizhouxinfu.com` 作为 SNI 均返回 `CN=guizhouxinfu.com`，SAN `DNS:*.guizhouxinfu.com, DNS:guizhouxinfu.com`，有效期至 2027-03-27；证书配置与状态文件保持有效。

v1.4.0 历史记录：曾部署同一 ECS + ALB 并验证 JS 路由动态页面、模板热重载、404/sitemap/robots、静态安全、自动 SSL 与多站点发现；v1.5.0 起联系表单改为 SQLite 持久化并更新隐私/联系文案。

**尚未验证 / 需要上线前处理：**

- `api.guizhouxinfu.com` 的 DNS 解析记录与 ALB 按 Host 转发到 API 服务的规则尚未配置（API 服务部署时补充；泛域名证书已可覆盖该域名）。
- 独立证书（多 `[site.certificates.<name>]` + ALB 扩展 SNI 证书关联/解绑）由单元测试与客户端接口契约测试覆盖，尚未在线上监听实际挂载多张独立证书验证。
- 腾讯云 DNSPod provider、自定义 DNS endpoint / TTL / 多账号直接凭据与 `local` 部署驱动由单元测试/契约测试覆盖，尚未在生产环境实际触发签发或使用（生产当前为阿里云 Alidns 默认 endpoint + 直接写入 `site.toml` 的凭据 + `aliyun-alb`）。
- 反向代理 `app.proxy`、`app.settings`、`runtime_timeout` 与内置 `http`/`hash`/`crypto`/`jwt`/`url` 库已由单元测试、本地 httptest 服务与构建产物冒烟覆盖，但馨抚官网当前未启用反向代理或外部 HTTP 调用，尚未在线上真实流量验证这些可选功能与第三方上游的兼容性。
- Linux arm64 二进制仅交叉编译，未在 ARM 主机运行。
- 未在 Firefox、Safari 真机上测试（样式使用了 `text-wrap: balance`、`backdrop-filter` 等现代 CSS 特性，旧浏览器会平稳降级）。
- 高德地图搜索链接仅作为外部跳转，未验证具体坐标标注效果。
- 未配置真实电话、邮箱与邮件通知（原始资料未提供 / 需按实际主体补充）；ICP 备案号 `黔ICP备2026025921号-1` 已配置。
- MySQL/PostgreSQL 驱动已接入并通过配置/驱动选择/无网络打开单元测试与编译，但未在真实 MySQL/PostgreSQL 服务器上执行读写（SQLite 已真实集成测试并用于生产联系表单）。
- 联系表单无查看/导出/通知后台界面，数据通过 SQLite 文件维护与每日 cron 自动清理（1 年）；如需线索查看、通知或管理后台需另行设计合规方案。
- Let's Encrypt 证书有效期 90 天，需保持 ECS 时间准确与出网可达（程序每 12 小时检查、到期前 30 天自动续期）。
