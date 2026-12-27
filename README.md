# 馨抚科技企业官网（Go 静态多站点 + goja 服务端 JS）

贵州馨抚网络科技有限公司贵阳第二分公司企业官网。项目采用**全静态生成 + Go 多站点静态托管**架构：

- 每个站点拥有独立的源码目录 `sites/<id>/`（`site.toml`、`templates/`、`static/`、`server/`），不共享模板；
- 构建期由同一个 Go 二进制生成静态产物 `public/`、`server/`、`site.json`；
- 运行时 Go 二进制按请求 `Host` 选择站点，只从 `public/` 提供静态文件（clean URL、缓存、安全头、gzip、HTTPS 重定向、自定义 404）；
- 站点 `server/*.js` 提供 HTTP 接口，由内置 **goja** 引擎执行（CommonJS 模块约定）；
- 多个站点只需在站点根目录下放置不同的生成目录即可上线，**无需为新增站点修改或重新编译 Go 二进制**；
- 自动 SSL 证书管理（ACME DNS-01 + 阿里云 DNS/CAS/ALB，多证书/通配符）保持不变。

> **登记信息与合规口径**
> - 网站中的企业名称、统一社会信用代码、类型、负责人、成立日期、经营场所与经营范围，均依据用户提供的营业执照（副本）整理。
> - 服务内容严格对应登记经营范围：**24 项一般项目 + 6 项许可项目**。许可项目仅标注“经相关部门批准后方可开展”，不宣称已取得相应许可。
> - 营业执照未提供电话、邮箱与网址，因此网站**没有编造**这些信息；联系渠道为“办公地址 + 负责人 + 在线提交表单 + 高德地图搜索链接”。上线前如需补充，请修改站点配置/模板后重新生成站点。
> - ICP 备案号为 **黔ICP备2026025921号-1**（配置于 `sites/guizhouxinfu/site.toml` 的 `[Company].ICP`），在所有页面页脚显示并链接至工信部备案系统 `https://beian.miit.gov.cn/`。
> - 网站未虚构客户案例、成立年限、团队规模或资质证书。
> - 在线表单仅做即时校验并返回参考编号，**不保存任何留言、不写磁盘**，详见第 9、10 节。

---

## 1. 功能与技术特点

- **多站点静态托管**：按 `Host`（小写、去端口）匹配 `sites/<id>/site.json` 的 `hosts`；未匹配时使用 `default = true` 的站点，没有默认站点则返回 404。
- **站点源码独立**：馨抚官网源位于 `sites/guizhouxinfu/`；新增站点只需新增 `sites/<id>/` 目录并生成上传，不需要改 Go 代码。
- **静态生成器**：`xinfu-site -generate <siteDir> -out <outDir>` 生成 `index.html`、`<path>/index.html`、`404.html`、`static/**`、`sitemap.xml`、`robots.txt`、`site.json`，并原样复制 `server/**`；生成模式不加载配置/凭证、不启动 HTTP、不访问网络。
- **7 个页面（馨抚站点）**：首页、服务矩阵、关于我们、经营范围、联系我们、隐私说明、自定义 404。
- **goja 服务端 JS**：`server/<path>.js` → `/api/<path>`（`server/index.js` 映射 `/api`）；提供 `ctx` 请求上下文与响应助手，每请求新 runtime、2 秒超时、请求体上限 64KB、异常/超时/方法不支持等统一 JSON 错误。
- **联系表单不落盘**：`sites/guizhouxinfu/server/contact.js` 复刻前端/旧服务端校验规则，返回 `XF-YYYYMMDD-XXXXXX` 参考编号；无留言文件、无服务端限流。
- **安全与性能**：CSP 等安全响应头；文本响应自动 gzip；HTML 不缓存；带内容指纹的 CSS/JS 长期缓存；静态路径禁止目录列表，`/server/` 与 `/site.json` 永不作为静态文件暴露。
- **SEO**：每页独立 `title` / `description` / `canonical` / Open Graph / Twitter Card / `Organization` JSON-LD；构建期生成 `/sitemap.xml` 与 `/robots.txt`（`/404` 不进入 sitemap）。
- **品牌视觉与可访问性**：暖纸色、松柏绿与柿子橙的“山城质感 × 现代编辑设计”；语义化结构、跳到主内容、可见焦点、表单错误 `aria-live`、移动端导航、`prefers-reduced-motion`；运行时**不请求任何外部图片 / 字体 / 脚本**。
- **中文字体子集**：思源宋体 / 思源黑体（Noto Serif SC / Noto Sans SC）与 Instrument Serif 按站点实际用字分块生成 woff2，约 610 KB，随站点静态目录发布。
- **自动 SSL**：使用 `golang.org/x/crypto/acme` 与阿里云接口完成 DNS-01 签发、CAS 上传、ALB 默认/扩展（SNI）证书维护与自动续期。
- **运维**：优雅关闭（SIGINT / SIGTERM）、`/api/healthz` 健康检查、跨平台静态编译（`CGO_ENABLED=0`）。

---

## 2. 页面与接口一览（`guizhouxinfu` 站点）

| 路径 | 类型 | 说明 |
| --- | --- | --- |
| `/` | 静态页面 | 首页：品牌 Hero、关于速览、六大服务 Bento 网格、工作方式、合作流程、CTA |
| `/services` | 静态页面 | 服务矩阵：粘性快速定位导航 + 六项服务详情（服务内容、常见场景、边界说明）+ 许可项目提示 |
| `/about` | 静态页面 | 关于我们：公司简介、品牌释义（馨 / 抚 / 数）、价值观、营业执照登记信息卡 |
| `/scope` | 静态页面 | 经营范围：24 项一般项目（按方向归类）、6 项许可项目、登记原文复制、免责声明 |
| `/contact` | 静态页面 | 联系我们：办公地址、负责人、地图搜索、项目咨询表单、常见问题 |
| `/privacy` | 静态页面 | 隐私说明：表单仅用于提交时的即时校验处理，不会保存或用于其他用途 |
| 其他路径 | 自定义 404 | 返回 `public/404.html`，HTTP 状态码 404 |
| `/sitemap.xml`、`/robots.txt` | 生成静态文件 | 构建期生成，使用 `site.toml` 的 `base_url` |
| `/api/healthz` | 宿主保留接口 | 返回 `{"ok":true,"service":"xinfu-site","version":"...","time":"..."}`，HTTPS 重定向豁免 |
| `/api/*` | 站点 `server/*.js` | 由 goja 执行；馨抚站点提供 `POST /api/contact` |

---

## 3. 目录结构

### 3.1 仓库源目录

```text
.
├── main.go                      # 入口：参数（含 -generate/-out/-sites-dir）、HTTP 服务、SSL 协程、优雅关闭
├── sitegen.go                   # 静态生成器：site.toml 校验、模板渲染、静态/服务端复制、sitemap/robots/site.json
├── server.go                    # 多站点服务器：Host 路由、registry 重扫、静态文件、404、healthz
├── jsapi.go                     # goja 服务端 JS 运行时：路由/缓存/ctx/响应/超时/限制/console
├── middleware.go                # 安全响应头、gzip、HTTP→HTTPS 重定向、JSON 输出等共享中间件
├── config.go                    # config.toml 解析、多证书配置、[sites].root、SSL/Root 解析
├── aliyun.go / aliyun_test.go   # 阿里云 RPC 客户端（DNS/CAS/ALB）及测试
├── acme.go / acme_test.go       # ACME DNS-01 证书签发及测试
├── ssl.go / ssl_test.go         # SSL 状态机、多证书续期与 ALB 默认/扩展证书同步及测试
├── *_test.go                    # 生成器、静态服务器、goja、联系表单、配置与重定向测试
├── go.mod / go.sum
├── build.ps1                    # 一键构建三平台二进制并生成所有站点到 dist/sites/<id>
├── scripts/
│   └── fetch-fonts.mjs          # 按站点实际用字抓取并生成字体子集（需 Node 18+ 与外网，仅维护字体时使用）
├── sites/
│   └── guizhouxinfu/            # 独立站点源（不与其他站点共享模板）
│       ├── site.toml            # 站点元数据 + 顶层数据（公司、服务、经营范围等）+ [[pages]]
│       ├── templates/           # 页面模板（layout.html 与各页面模板）
│       ├── static/              # css/js/fonts/img（复制到 public/static）
│       └── server/
│           └── contact.js       # 联系表单接口（goja 执行，不落盘）
├── docs/superpowers/            # 设计文档与实现计划
├── dist/                        # 构建输出（三平台二进制 + dist/sites/<id> 站点产物）
└── README.md
```

> 旧版的 `web/`、`content.go`、`contact.go` 已移除：模板/静态资源/内容配置全部迁入 `sites/guizhouxinfu/`，联系表单改由 `sites/guizhouxinfu/server/contact.js` 处理。

### 3.2 运行时站点目录

```text
<mnt/app/website>/                 # 部署根目录示例
├── xinfu-site                     # Go 二进制
├── config.toml                    # 应用配置（与二进制同目录，默认自动读取；不要放 /etc）
├── aliyun.env                     # 阿里云 AK/SK（0600，仅自动 SSL 需要）
├── data/                          # 仅自动 SSL 数据（ssl-state.json、acme-account.key）
└── sites/
    └── guizhouxinfu/
        ├── site.json              # 运行时元数据：id / hosts / default
        ├── public/                # 唯一对外静态目录
        │   ├── index.html
        │   ├── services/index.html
        │   ├── about/index.html
        │   ├── scope/index.html
        │   ├── contact/index.html
        │   ├── privacy/index.html
        │   ├── 404.html
        │   ├── sitemap.xml
        │   ├── robots.txt
        │   └── static/...
        └── server/
            └── contact.js         # 不通过静态路径暴露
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

打开 <http://127.0.0.1:18086>。也可以使用构建产物 `dist\xinfu-site-windows-amd64.exe`：

```powershell
.\build.ps1 -Version 1.2.0
.\dist\xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir .\dist\sites -base-url https://guizhouxinfu.com
```

> 运行模式会创建 `-data` 指定的目录（默认 `data`），当前仅保存自动 SSL 的证书状态与 ACME 账户密钥，不保存留言。

### 4.2 生成器行为

- 输出结构：`public/`（页面、`static/**`、`sitemap.xml`、`robots.txt`）、`server/`（原样复制站点源 `server/**`）、`site.json`（`id`/`hosts`/`default`）。
- 页面路径映射：`/` → `public/index.html`；`/404` → `public/404.html`（不进入 sitemap）；其他路径 `<path>` → `public/<path>/index.html`。
- 模板可用字段：`Title`、`Desc`、`Path`、`Canonical`、`BaseURL`、`AssetVersion`（静态资源内容哈希，用于 `?v=` 缓存失效）、`BodyClass`、`JSONLD`、`Year`、`OGImage`，以及 `site.toml` 中除 `[site]`/`[[pages]]` 外的顶层数据键（字段名区分大小写）。
- 校验失败（缺少模板、Host 非法/重复、`base_url` 非法或末尾 `/`、页面路径重复/穿越、保留字段冲突、TOML 未知字段、模板执行失败等）返回错误并非零退出；输出采用临时目录原子替换，不会留下半成品。
- 生成模式不读取 `config.toml`、不读取凭证、不启动 HTTP、不访问网络。

---

## 5. 站点源格式 `site.toml`

每个站点独立维护 `site.toml`。示例（节选）：

```toml
[site]
id = "guizhouxinfu"                 # ^[a-z0-9][a-z0-9_-]{0,31}$
hosts = ["guizhouxinfu.com", "www.guizhouxinfu.com"]
base_url = "https://guizhouxinfu.com"   # 以 http(s):// 开头，不能以 / 结尾
default = true                      # 未知 Host 的兜底站点；多个站点时最多一个 true

[Company]
Name = "贵州馨抚网络科技有限公司贵阳第二分公司"
ICP = "黔ICP备2026025921号-1"
# ... 其他公司字段、Services、Steps、ScopeRaw、Interests 等顶层数据

[[pages]]
path = "/"
template = "home.html"
title = "馨抚科技 · 让技术有温度，让增长有回响 | 贵阳企业数字化服务"
description = "……"
body_class = "page-home"
jsonld = '''{"@context":"https://schema.org","@type":"Organization",...}'''
```

约束说明：

- `[site]` 只允许 `id`、`hosts`、`base_url`、`default`；未知字段报错。
- `hosts` 至少一项，必须是不带协议/端口/通配符的合法域名，自动转小写并去末尾 `.`，重复报错。
- `[[pages]]` 至少一项；`path` 唯一，必须以 `/` 开头、不能含 `..`/反斜杠/查询/锚点，非根路径不能以 `/` 结尾；`template` 必须是 `templates/` 下存在的 `.html` 文件名；`title`、`description`、`body_class` 必填；`jsonld` 可选。
- `[[pages]]` 只允许 `path`、`template`、`title`、`description`、`body_class`、`jsonld`。
- 顶层数据键不能与模板保留字段冲突：`Title, Desc, Path, Canonical, BaseURL, AssetVersion, BodyClass, JSONLD, Year, OGImage`。
- 生成结果在模板中通过 `{{.Company.Name}}`、`{{range .Services}}` 等访问顶层数据；新增/修改数据只需改 `site.toml` 后重新生成，无需改 Go 代码。

---

## 6. 构建

### 6.1 一键构建（推荐）

```powershell
# Windows PowerShell（在项目根目录执行）
.\build.ps1 -Version 1.2.0
```

脚本会：

1. 以 `CGO_ENABLED=0`、`-trimpath`、`-s -w` 构建三个平台二进制；
2. 遍历 `sites\*` 中含 `site.toml` 的目录，使用 `dist\xinfu-site-windows-amd64.exe -generate sites\<id> -out dist\sites\<id>` 生成每个站点（先清空旧 `dist\sites`）。

| 文件 | 目标平台 |
| --- | --- |
| `dist/xinfu-site-windows-amd64.exe` | Windows x64 |
| `dist/xinfu-site-linux-amd64` | Linux x64（常见云服务器） |
| `dist/xinfu-site-linux-arm64` | Linux ARM64（ARM 云主机） |
| `dist/sites/<id>/` | 每个站点的运行产物（`site.json`、`public/`、`server/`） |

### 6.2 手动构建与生成

```bash
# 当前平台二进制
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -X main.version=1.2.0" -o xinfu-site .

# Linux amd64 交叉编译
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 \
  go build -trimpath -ldflags "-s -w -X main.version=1.2.0" -o dist/xinfu-site-linux-amd64 .

# 生成站点
./xinfu-site -generate sites/guizhouxinfu -out dist/sites/guizhouxinfu
```

> 只修改模板、样式、JS、字体、图片或 `site.toml` 时：重新执行 `-generate`（或 `build.ps1`）并上传站点目录即可，**不需要重新编译/上传二进制**。修改 Go 代码（服务器、生成器、goja 运行时、SSL 等）时才需要重新构建二进制。

---

## 7. 配置项

命令行参数优先于环境变量：

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-addr` | `XF_ADDR` | `:8080` | HTTP 监听地址 |
| `-data` | `XF_DATA_DIR` | `data` | 自动 SSL 数据目录（保存 `ssl-state.json`、`acme-account.key`；不保存留言） |
| `-base-url` | `XF_BASE_URL` | 空 | 对外访问地址，例如 `https://guizhouxinfu.com`。以 `https://` 开头时会启用 HTTP→HTTPS 重定向；生产环境建议显式设置 |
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

### 7.1 `config.toml`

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

## 8. 多站点运行行为

- **站点发现**：启动时扫描 `<sites-root>/*/site.json`；读取/解析失败或缺少 `public/` 的站点记录 ERROR 并跳过。重复 Host 以先扫描到的为准；多个 `default=true` 只保留第一个并记录 ERROR。
- **Host 匹配**：请求 `Host` 规范化为小写、去端口、去末尾 `.` 后匹配 `site.json.hosts`。
  - 匹配成功：服务对应站点；
  - 未匹配：触发一次站点目录重扫（无需重启即可发现新上传的站点），仍无匹配则使用 `default = true` 站点；
  - 没有默认站点：静态请求返回纯文本 404，`/api/*` 返回 404 JSON。
- **静态文件规则**：只从站点 `public/` 读取；`/server/...` 与 `/site.json` 不可访问；拒绝 `..`、编码穿越、反斜杠、目录列表；`/` → `public/index.html`；`/services` 与 `/services/` → `public/services/index.html`；未命中返回该站点 `public/404.html`（HTTP 404，缺失则纯文本 404）。
- **缓存策略**：HTML `Cache-Control: no-cache`；CSS/JS `public, max-age=31536000, immutable`；`sitemap.xml`/`robots.txt` `public, max-age=3600`；图片/字体等 `public, max-age=604800`。
- **方法限制**：静态路径只允许 `GET`/`HEAD`，其他方法返回 405 与 `Allow: GET, HEAD`。
- **共享中间件**：所有响应带安全头（CSP、`X-Content-Type-Options`、`X-Frame-Options`、`Referrer-Policy`、`Permissions-Policy`）；可压缩文本响应在客户端支持时 gzip；`-base-url` 为 `https://` 且 `X-Forwarded-Proto: http` 时，除 `/api/healthz` 外的请求 301（GET/HEAD）或 308（其他方法）跳转 HTTPS。
- **健康检查**：`GET/HEAD /api/healthz` 由宿主处理（站点目录下的 `server/healthz.js` 不会覆盖它）；其他方法 405。

### 8.1 新增/部署一个站点

无需修改 Go 二进制，流程如下：

1. 在仓库新增独立目录 `sites/<id>/`，包含 `site.toml`、`templates/`、`static/`、`server/`；填写唯一 `hosts`、`base_url` 等。若希望作为兜底站点设置 `default = true`（全站最多一个）。
2. 生成产物：
   ```powershell
   .\build.ps1 -Version 1.2.0
   # 或仅生成该站点：
   go run . -generate sites\<id> -out dist\sites\<id>
   ```
3. 上传 `dist/sites/<id>/` 下的 `site.json`、`public/`、`server/` 到服务器 `<sites-root>/<id>/`（线上为 `/mnt/app/website/sites/<id>/`）。
4. 域名与证书：将新域名解析到 ALB，并在 `config.toml` 的 `[[certificates]]` 中补充域名（或新建证书目标）以覆盖新 Host；等待自动 SSL 检查或重启服务。
5. 新站点目录上传后，未知 Host 的首次请求会自动重扫站点根目录即可访问，无需重启；如希望立即生效或遇到缓存，也可重启 `xinfu-site`。
6. 验证：`curl -H 'Host: <新域名>' http://127.0.0.1:8080/api/healthz` 与首页；移除站点时删除 `<sites-root>/<id>/` 即可（如证书已不需要，同步调整 `config.toml`）。

---

## 9. 服务端 JS 接口（goja）

站点 `server/` 目录提供 HTTP 接口，由宿主 goja 引擎执行；脚本视为受信任的站点文件，但**不暴露文件系统、网络或持久化 API**（无 `require`、`process`、fs、网络模块）。

### 9.1 路由映射与模块约定

- `server/contact.js` → `/api/contact`
- `server/foo/bar.js` → `/api/foo/bar`
- `server/index.js` → `/api`；`server/foo/index.js` → `/api/foo`
- `/api/<rel>` 优先使用 `server/<rel>.js`，其次 `server/<rel>/index.js`；两者同时存在时记录 ERROR 并使用 `.js`。
- 脚本以 `(function(module, exports){ ... })` 包装执行，使用 CommonJS 风格：

```js
module.exports = {
  post: function (ctx) {
    var body = ctx.body || {};
    return ctx.json(200, { ok: true, received: body });
  },
  get: function (ctx) {
    return ctx.json(200, { ok: true });
  }
};
```

- 支持的方法键：`get`、`post`、`put`、`patch`、`delete`、`head`、`options`，以及未匹配具体方法时兜底的 `any`（均为小写）。
- 请求方法没有对应导出且没有 `any`：返回 405 JSON，并带 `Allow` 头列出模块导出的方法（如 `Allow: GET, POST`）。
- 路由不存在：404 JSON `{"ok":false,"error":"接口不存在"}`。
- 每次请求创建全新 `goja.Runtime`；脚本编译结果按绝对路径缓存，文件修改时间或大小变化时自动重新编译（热重载，无需重启）；模块顶层变量不会跨请求共享。

### 9.2 `ctx` 对象

| 字段 | 说明 |
| --- | --- |
| `method` | 大写请求方法，如 `GET`、`POST` |
| `path` | 请求路径，如 `/api/contact` |
| `host` | 规范化 Host（小写、去端口） |
| `headers` | 小写键 → 字符串；同名多值以 `, ` 连接 |
| `query` | 查询参数键 → 首个值字符串 |
| `body` | `Content-Type` 为 `application/json` 且解析成功时为解析后的 JS 值；空体、非 JSON 或解析失败时为 `null` |
| `bodyText` | 原始请求体文本（受宿主 64KB 上限约束） |
| `bodyError` | JSON 解析失败时的错误字符串，否则为空字符串 |
| `ctx.json(status, value[, headers])` | 返回 JSON 响应；默认 `Content-Type: application/json; charset=utf-8`、`Cache-Control: no-store`；`headers` 为可选 JS 对象，可补充/覆盖响应头 |
| `ctx.text(status, text[, headers])` | 返回文本响应；默认 `Content-Type: text/plain; charset=utf-8`、`Cache-Control: no-store`；`headers` 可补充/覆盖 |

处理器返回值：

- 返回 `ctx.json` / `ctx.text` 响应对象 → 按该响应发送；
- 返回普通 JS 对象/数组/字符串/数字/布尔 → 作为 200 JSON 发送；
- 返回 `undefined` / `null` → 204 No Content。

### 9.3 限制、错误与日志

- 请求体上限：宿主 64KB（超过返回 413 JSON `{"ok":false,"error":"请求内容过大"}`）；站点脚本可设置更小限制（如联系表单 16KB 字节级逻辑）。
- 单请求执行超时 2 秒：goja 中断执行并返回 504 JSON `{"ok":false,"error":"接口处理超时"}`。
- 未捕获脚本异常、编译失败、序列化失败或 Go panic：记录 ERROR（含站点、路由、错误信息；不记录请求体/响应体），返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。
- 提供 `console.log/info/warn/error`，映射到宿主 `slog`（带 `site`、`route` 与消息字段）。
- 所有接口响应默认 `Cache-Control: no-store`（脚本可通过响应头覆盖）。

---

## 10. 联系表单接口（`sites/guizhouxinfu/server/contact.js`）

`POST /api/contact`，`Content-Type: application/json`，脚本自身上限 16KB（宿主总上限 64KB）：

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
  - `name` 必填，1–40 字；
  - `company` ≤ 100 字；
  - `phone` 仅允许 `0-9 + ( ) 空格 -`，含 6–20 位数字，长度 ≤ 24；
  - `email` 合法邮箱格式，长度 ≤ 120；
  - `phone` 与 `email` 至少填写一项（错误键为 `contact`）；
  - `interest` 必须为表单下拉选项之一（`软件定制与系统集成`、`数据服务与技术咨询`、`数字营销与广告传播`、`数字文创与内容服务`、`企业咨询与教育培训`、`会展活动与综合策划`、`许可项目咨询`、`其他合作`）；
  - `message` 10–2000 字；
  - `consent` 必须为 `true`。
- `website` 为蜜罐字段：非空时直接返回成功编号（不校验其他字段、不落盘）。
- 成功：`200 {"ok":true,"id":"XF-YYYYMMDD-XXXXXX"}`。
- 校验失败：`422 {"ok":false,"error":"请检查表单中标出的内容。","fields":{...}}`。
- 请求格式错误 / 非法 JSON / 非对象 / 未知字段 / 字段类型错误：`400 {"ok":false,"error":"请求格式有误，请刷新页面后重试。"}`。
- 超过 16KB：`413 {"ok":false,"error":"提交内容过长，请精简后重试。"}`。
- 非 POST 方法（如 `GET /api/contact`）：宿主返回 `405`，`Allow: POST`。
- **不保存任何留言，不写入磁盘**；没有 `leads.jsonl`、没有存储失败与提交限流（接口无状态）。如需防刷，可在 ALB/WAF 或接入层处理。
- 隐私说明页已同步更新为：表单内容仅用于提交时的即时校验处理，不会保存或用于其他用途。

---

## 11. 自动 SSL 证书（ACME + 阿里云 DNS/CAS/ALB）

程序内置多证书自动管理（`config.go` / `acme.go` / `ssl.go` / `aliyun.go`）：使用 Let's Encrypt ACME DNS-01 签发证书，调用阿里云接口增删验证 TXT 记录、上传证书到 CAS，并自动维护 ALB HTTPS 监听的**默认证书**与**扩展（SNI）证书**；后台协程每 12 小时检查一次，每张证书到期前 30 天独立自动续签。不需要外部脚本或 cron。

业务配置（`[sites]`、`[acme]`、`[alb]`、`[[certificates]]`）见第 7.1 节；字段说明：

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

- **共用证书（SAN）**：一个 `[[certificates]]` 写多个域名：
  ```toml
  [[certificates]]
  name = "shared"
  domains = ["guizhouxinfu.com", "www.guizhouxinfu.com", "api.guizhouxinfu.com"]
  zone = "guizhouxinfu.com"
  default = true
  ```
- **不共用证书**：写多个 `[[certificates]]`；`default = true` 的目标作为默认证书，其余自动绑定为 ALB 443 扩展（SNI）证书：
  ```toml
  [[certificates]]
  name = "website"
  domains = ["guizhouxinfu.com", "www.guizhouxinfu.com"]
  zone = "guizhouxinfu.com"
  default = true

  [[certificates]]
  name = "api"
  domains = ["api.guizhouxinfu.com"]
  zone = "guizhouxinfu.com"
  default = false
  ```
- **泛域名证书**：`*.` 不包含主域，需要一起写：
  ```toml
  [[certificates]]
  name = "wildcard"
  domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
  zone = "guizhouxinfu.com"
  default = true
  ```

**证书生命周期与状态**

1. 启动时与每 12 小时逐证书检查；单张失败不影响其他证书与网站运行。
2. 需要签发/续期时：生成 ACME 订单（该目标全部域名，含 `*.` 通配符）→ 经 Alidns 添加 `_acme-challenge` TXT（主域与 `*.` 会以多条 TXT 共存）→ 查询所有权威 NS 确认生效 → 完成 DNS-01 验证并清理 TXT → 生成 ECDSA P-256 私钥与 CSR → 完成订单。
3. 将新证书（完整链）与私钥上传到阿里云 CAS（名称 `<name>-<UTC时间>`），获得全局证书 ID，按目标原子写入 `data/ssl-state.json`（v2 格式，权限 0600）后再同步 ALB。
4. **默认证书目标**：调用 ALB `UpdateListenerAttribute` 切换默认证书。
5. **扩展（SNI）证书目标**：先调用 `AssociateAdditionalCertificatesWithListener` 关联新证书，并轮询监听证书列表确认状态为 `Associated`（有界超时）后，再调用 `DissociateAdditionalCertificatesFromListener` 解绑该目标的旧证书并轮询确认旧证书已从监听移除；查询监听证书会自动处理 `NextToken` 分页。旧证书 ID 保存在状态 `previous_cert_identifier` 中，旧证书确认移除后才清空——若关联/解绑/等待状态失败，下周期只重试同步而不重复签发，且永远不会解绑默认证书或其他目标正在使用的证书。
6. 旧版 v1 单证书状态文件会被视为无状态并重新签发为 v2；CAS 历史证书不自动删除。
7. `acme-account.key`（ACME 账户私钥）与 `ssl-state.json` 均保存在 `-data` 目录（0600），证书私钥不落盘。

**凭证与 RAM 权限**

- AK/SK 只通过环境变量 `ALIBABA_CLOUD_ACCESS_KEY_ID` / `ALIBABA_CLOUD_ACCESS_KEY_SECRET` 提供，建议放在二进制同目录的 `aliyun.env`（0600），不写入 `config.toml` 或仓库。
- RAM 自定义策略所需动作：
  - 云解析 DNS：`alidns:AddDomainRecord`、`alidns:DeleteDomainRecord`、`alidns:DescribeDomainInfo`
  - 数字证书管理服务：`yundun-cert:UploadUserCertificate`
  - 应用型负载均衡：`alb:ListListenerCertificates`、`alb:UpdateListenerAttribute`、`alb:AssociateAdditionalCertificatesWithListener`、`alb:DissociateAdditionalCertificatesFromListener`
  - 说明：ALB 动作的资源目前为 `*`（实测将 `UpdateListenerAttribute` 限定到监听/实例 ARN 会返回 403 `Forbidden.Listener`），动作集合保持最小。

**HTTP→HTTPS 跳转**

当 `-base-url` 以 `https://` 开头且请求头 `X-Forwarded-Proto: http`（由 ALB 监听开启注入）时，程序返回 301（GET/HEAD）或 308（其他方法）跳转到 `-base-url` 下的同一路径与查询串；`/api/healthz` 豁免，避免健康检查被重定向。ALB 需开启 `X-Forwarded-Proto` 与 `X-Forwarded-For`。

**测试（Let's Encrypt Staging）**

使用临时配置（`directory` 指向 Staging、不配置 `listener_id`）、临时数据目录与临时端口，避免影响线上监听与正常数据：

```bash
set -a; . /mnt/app/website/aliyun.env; set +a
/mnt/app/website/xinfu-site -addr 127.0.0.1:18081 -data /tmp/xinfu-ssl-staging \
  -config /tmp/xinfu-staging-config.toml
```

验证后清理临时目录（Staging 证书也会上传到 CAS 一条测试记录，可手动删除）。

**说明**

- Let's Encrypt 证书有效期 90 天，续期阈值为 30 天；Let's Encrypt 要求每域名每周签发次数有限，请避免频繁删除 `ssl-state.json` 触发重签。
- 证书由 Let's Encrypt 免费签发；阿里云「个人测试证书（免费版）」目前没有公开的自动下单接口，因此未采用。
- `go.mod` 中 `golang.org/x/crypto` 固定为 `v0.48.0`（兼容 Go 1.24）；TOML 解析使用 `github.com/BurntSushi/toml v1.6.0`；goja 固定为 `github.com/dop251/goja v0.0.0-20250630131328-58d95d85e994`（模块 Go 1.20，兼容 Go 1.24 主模块，间接依赖 `golang.org/x/text v0.34.0`）。

---

## 12. 部署（二进制 + 站点目录）

### 12.1 部署目录与步骤

服务器布局（线上路径）：

```text
/mnt/app/website/
├── xinfu-site
├── config.toml
├── aliyun.env
├── data/
└── sites/guizhouxinfu/{site.json,public/,server/}
```

部署/升级步骤：

1. 本地执行 `.\build.ps1 -Version 1.2.0`，确认 `dist/sites/guizhouxinfu/{site.json,public/,server/}`。
2. 上传 `dist/xinfu-site-linux-amd64` 与站点包到服务器，替换二进制并将站点产物放到 `/mnt/app/website/sites/<id>/`。
3. 如首次启用 `[sites]`：在 `/mnt/app/website/config.toml` 增加 `[sites] root = "sites"`（保留原有 `[acme]`、`[alb]`、`[[certificates]]` 不变）。
4. `systemctl restart xinfu-site`，确认服务 active、日志无配置/站点/SSL 错误。
5. 验证：
   - `https://guizhouxinfu.com/api/healthz` 返回 `version:1.2.0`；
   - `/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 为 200；`/nope` 为自定义 404；HTTP 返回 301 到 HTTPS；
   - `/static/css/site.css` 200 且长期缓存；`/server/contact.js`、`/site.json`、`/static/` 返回 404；
   - `POST /api/contact` 合法 JSON 返回 200 编号，非法字段 422，`GET /api/contact` 405 `Allow: POST`，`/api/unknown` 404 JSON；
   - 请求表单后服务器不产生 `leads.jsonl` 或任何留言文件。

### 12.2 systemd 示例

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

> 程序自动读取 `/mnt/app/website/config.toml`（与二进制同目录）；如配置在别处可加 `-config /path/to/config.toml`。站点目录只读即可运行，SSL 状态写入 `-data`。

### 12.3 Nginx 反向代理示例（可选）

程序本身已内置多站点 Host 路由、安全头、gzip、404 与 HTTPS 重定向；如前置 Nginx，仅需透传 Host 与 `X-Forwarded-Proto`：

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

### 12.4 数据与备份

- 运行数据目录 `-data` 只保存自动 SSL 相关文件：`ssl-state.json`（多证书状态，0600）、`acme-account.key`（ACME 账户私钥，0600）。
- **联系表单不保存留言**，没有 `leads.jsonl`、没有留言导出/备份步骤；如需收集线索，请在上线前自行设计合规的独立后端或第三方表单服务。
- 升级：替换二进制与站点产物、重启服务即可；`data/` 内的 SSL 状态保持不动。
- 备份：备份 `config.toml`、`data/ssl-state.json`、`data/acme-account.key`（注意权限，不要提交到仓库）及站点目录（站点产物可由源码重新生成）。

---

## 13. 内容维护

- **修改 ICP 备案号 / 公司信息 / 服务 / 经营范围 / 页面元数据**：编辑 `sites/guizhouxinfu/site.toml`。`Company` 为登记信息；`Services`、`Steps`、`Principles`、`Values`、`BrandChars`、`ScopeGroups`、`Licensed`、`Interests`、`ScopeRaw` 等为顶层数据；`[[pages]]` 为页面路径、模板、标题、描述、`body_class` 与 JSON-LD。修改后重新执行 `-generate`（或 `build.ps1`）并上传站点。
- **修改页面文案/结构**：编辑 `sites/guizhouxinfu/templates/*.html`（`layout.html` 为公共片段，`head`/`footer` 等）。模板字段见第 4.2 节。
- **修改颜色 / 间距 / 响应式**：`sites/guizhouxinfu/static/css/site.css` 顶部设计令牌（`:root`）。主要色值：松柏绿 `#122C25`、暖纸 `#F4EFE5`、柿子橙 `#E2643C`、珊瑚橙深色文字 `#D65B36` / `#A63F1E`（用于小字号，保证对比度）。
- **修改前端交互/表单校验**：`sites/guizhouxinfu/static/js/site.js`；服务端表单规则在 `sites/guizhouxinfu/server/contact.js`，两端需保持一致。
- **新增页面**：在 `sites/guizhouxinfu/templates/` 添加模板 → 在 `sites/guizhouxinfu/site.toml` 的 `[[pages]]` 增加对应条目（`path`、`template`、`title`、`description`、`body_class`，可选 `jsonld`）→ 重新生成。非 `/404` 页面会自动进入 `sitemap.xml`。
- **新增接口**：在站点源 `server/` 下新增 `.js` 文件（如 `server/foo/bar.js` → `/api/foo/bar`），按第 9 节约定导出方法；重新生成并上传站点即可，无需重启（修改已存在接口文件会自动热重载）。
- **更新字体子集**：当页面新增了当前字体子集未覆盖的汉字时，在项目根目录执行：

  ```bash
  node scripts/fetch-fonts.mjs
  ```

  脚本会扫描 `sites/guizhouxinfu/templates/`、`sites/guizhouxinfu/static/js/` 与 `sites/guizhouxinfu/site.toml` 的用字，访问 Google Fonts 下载新的 woff2 子集并重写 `sites/guizhouxinfu/static/css/fonts.css`。未重新生成时，缺失字符会自动回退到系统宋体 / 黑体，不会乱码。生成字体会改变静态资源哈希，请随后重新生成站点。
- **字体许可**：Noto Serif SC、Noto Sans SC、Instrument Serif 均以 SIL Open Font License 1.1 发布，来自 Google Fonts；仅发布站点所需的字形子集。
- **素材**：站内所有插画、图标、Logo、favicon 与分享封面均由项目自身生成（SVG / PNG），无外部热链图片。若新增图片，放入 `sites/guizhouxinfu/static/img/` 后重新生成即可。
- **服务器端 JS 注意**：`server/*.js` 运行在无 fs/网络/持久化能力的 goja 环境，推荐 ES5 语法；不要依赖 Node.js 内置模块。接口时限 2 秒、请求体上限 64KB。

---

## 14. 已验证与未验证

以下检查在开发环境（Windows 11、Go 1.27.1）实际执行：

- `gofmt` / `go vet ./...` / `go test ./... -count=1` 通过；`build.ps1 -Version 1.2.0` 构建三平台二进制并生成 `dist/sites/guizhouxinfu`（含 `site.json`、`public/`、`server/`）。
- 生成器测试通过：输出结构/clean URL/404/sitemap/robots/site.json；馨抚站点 7 个页面、静态资源与 ICP 备案号；非法配置/模板/保留字段/路径穿越等错误处理；重复生成会清理旧输出。
- 静态多站点服务器测试通过：Host 匹配（大小写/端口）、默认站点、未知 Host 重扫新站点、无默认站点 404、clean URL、自定义 404、自定义 404 状态码、缓存头、gzip、安全响应头、HTTPS 重定向、`/api/healthz`、`/server/` 与 `/site.json` 阻断、编码路径穿越。
- goja 接口测试通过：文件路由与 `.js` 优先、方法与 `any` 分发、405 `Allow`、404 JSON、`ctx` 字段与非法 JSON `bodyError`、`ctx.json`/`ctx.text`/普通返回/204、异常 500、无限循环超时 504、超 64KB 请求 413、语法错误/循环对象 500、每请求全新 runtime、脚本热重载、HEAD。
- 联系表单测试通过：合法提交 200 编号、8 个咨询方向、手机/邮箱单独提交、蜜罐、422 各字段错误、未知字段/非法 JSON/类型错误 400、超 16KB 413、非 POST 405 `Allow: POST`、不产生新文件/留言文件。
- 配置测试通过：`[sites].root`、无证书关闭自动 SSL、`findConfigFile`、`resolveSitesRoot`（覆盖/显式配置/exe 同目录/无配置/错误）。
- 本地端到端冒烟（`dist/xinfu-site-windows-amd64.exe -addr 127.0.0.1:18086 -sites-dir dist/sites -base-url https://guizhouxinfu.com`）：`/` 与 `/services` 200、`/` 含 ICP 备案号、`/nope` 404 且内容与 `public/404.html` 一致、`/static/css/site.css` 200 且 `immutable` 缓存、`/api/healthz` 返回 1.2.0、`POST /api/contact` 合法 200 编号/非法 422 `fields`、`GET /api/contact` 405 `Allow: POST`、`/api/unknown` 404 JSON、`/server/contact.js` 与 `/site.json` 404。

2026-12-27 在阿里云 ECS（Alibaba Cloud Linux 4、cn-hangzhou）+ ALB 上部署 **v1.2.0** 并验证：

- 部署：`dist/xinfu-site-linux-amd64` 上传替换 `/mnt/app/website/xinfu-site`（SHA256 `5B37C5DAEE8BE0D320E01F25DA26997F3C1AD9CB0D2078B04BE1EACA15177340`）；站点产物位于 `/mnt/app/website/sites/guizhouxinfu/{site.json,public/,server/contact.js}`；`/mnt/app/website/config.toml` 增加 `[sites] root = "sites"`，原有 `[acme]`、`[alb]`、`[[certificates]]` 保持不变。
- 服务：systemd `xinfu-site` active，启动日志为 `静态站点服务已启动 addr=0.0.0.0:8080 version=1.2.0 sites_root=/mnt/app/website/sites data_dir=/mnt/app/website/data`，无 warning/error；`xinfu-site -version` 输出 `1.2.0`。
- 页面：`https://guizhouxinfu.com/`、`/services`、`/about`、`/scope`、`/contact`、`/privacy` 均 200；`/` 与页脚含 ICP 备案号；`/privacy` 含“表单内容仅用于提交时的即时校验处理”；`https://www.guizhouxinfu.com/` 200；`/nope` 返回 404 且内容与生成的 `public/404.html` 逐字节一致；`http://guizhouxinfu.com/` 返回 301 跳转到 `https://guizhouxinfu.com/`。
- 静态安全：`/server/contact.js`、`/site.json`、`/static/` 均返回 404（无源码/目录列表泄露）；`/static/css/site.css` 返回 200、`Content-Type: text/css`、`Cache-Control: public, max-age=31536000, immutable`；HTML 返回 `Cache-Control: no-cache`。
- 接口：`POST https://guizhouxinfu.com/api/contact` 合法 JSON → 200 `{"ok":true,"id":"XF-20261227-1E9BEE"}`（编号格式 `XF-YYYYMMDD-XXXXXX`）；非法字段 JSON → 422 且 `fields` 含 `name/phone/email/interest/message/consent`；`GET /api/contact` → 405 且 `Allow: POST`；`GET /api/unknown` → 404 JSON `{"ok":false,"error":"接口不存在"}`；提交前后 `/mnt/app/website/data/` 仅含 `ssl-state.json` 与 `acme-account.key`，全站未产生 `leads.jsonl` 或任何留言文件。
- 自动 SSL：ALB `ListListenerCertificates --ListenerId lsn-5rt44j9d9ib4xkqjse` 返回默认证书 `29367949-cn-hangzhou`（`Status: Associated`, `IsDefault: true`）；`openssl s_client` 以 `guizhouxinfu.com` 与 `www.guizhouxinfu.com` 作为 SNI 均返回 `CN=guizhouxinfu.com`，SAN `DNS:*.guizhouxinfu.com, DNS:guizhouxinfu.com`，有效期至 2027-03-27。
- 多站点（本机回环）：临时创建 `/mnt/app/website/sites/tmp-test/`（`hosts=["tmp-test.local"]`、`default=false`），`curl -H 'Host: tmp-test.local' http://127.0.0.1:8080/` 返回 200 `tmp-test-ok`，`/api/unknown` 返回 404 JSON；删除临时目录并触发重扫后 `sites/` 仅保留 `guizhouxinfu`，无需重启服务发现站点。

v1.1.1 历史验证（自动 SSL 能力在 v1.2.0 保持）：Let's Encrypt Staging 与生产环境 DNS-01 自动签发成功，生产泛域名证书 SAN 覆盖 `guizhouxinfu.com` 与 `*.guizhouxinfu.com`，验证 TXT 自动清理；模拟续期可自动重新签发、上传 CAS 并切换 ALB 默认证书；状态文件 v2 位于 `/mnt/app/website/data/ssl-state.json`（0600），凭证位于 `/mnt/app/website/aliyun.env`（0600）；ECS 8080 仅对 VPC 网段放行。

**尚未验证 / 需要上线前处理：**

- `api.guizhouxinfu.com` 的 DNS 解析记录与 ALB 按 Host 转发到 API 服务的规则尚未配置（API 服务部署时补充；泛域名证书已可覆盖该域名）。
- 独立证书（多 `[[certificates]]` + ALB 扩展 SNI 证书关联/解绑）由单元测试与客户端接口契约测试覆盖，尚未在线上监听实际挂载多张独立证书验证。
- Linux arm64 二进制仅交叉编译，未在 ARM 主机运行。
- 未在 Firefox、Safari 真机上测试（样式使用了 `text-wrap: balance`、`backdrop-filter` 等现代 CSS 特性，旧浏览器会平稳降级）。
- 高德地图搜索链接仅作为外部跳转，未验证具体坐标标注效果。
- 未配置真实电话、邮箱与邮件通知（原始资料未提供 / 需按实际主体补充）；ICP 备案号 `黔ICP备2026025921号-1` 已配置。
- 表单不保存留言、无后台管理界面；如需线索留存/通知需另行设计合规方案。
- Let's Encrypt 证书有效期 90 天，需保持 ECS 时间准确与出网可达（程序每 12 小时检查、到期前 30 天自动续期）。
