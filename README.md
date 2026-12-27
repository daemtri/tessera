# 馨抚科技企业官网（Go 单二进制版）

贵州馨抚网络科技有限公司贵阳第二分公司企业官网。后端仅使用 Go 标准库，**模板、CSS、JavaScript、字体、图标与品牌图片全部通过 `go:embed` 编译进二进制**；部署时只需要一个可执行文件，不依赖 Node.js、数据库、Nginx 静态目录或外部 CDN。

> **登记信息与合规口径**
> - 网站中的企业名称、统一社会信用代码、类型、负责人、成立日期、经营场所与经营范围，均依据用户提供的营业执照（副本）整理。
> - 服务内容严格对应登记经营范围：**24 项一般项目 + 6 项许可项目**。许可项目仅标注“经相关部门批准后方可开展”，不宣称已取得相应许可。
> - 营业执照未提供电话、邮箱与网址，因此网站**没有编造**这些信息；联系渠道为“办公地址 + 负责人 + 在线留言表单 + 高德地图搜索链接”。上线前如需补充，请修改 `content.go` / 模板后重新编译。
> - ICP 备案号为 **黔ICP备2026025921号-1**（配置于 `content.go` 的 `ICPNumber`），在所有页面页脚显示并链接至工信部备案系统 `https://beian.miit.gov.cn/`。
> - 网站未虚构客户案例、成立年限、团队规模或资质证书。

---

## 1. 功能与技术特点

- **7 个页面**：首页、服务矩阵、关于我们、经营范围、联系我们、隐私说明、自定义 404。
- **Go 标准库实现**：`net/http`（Go 1.22+ 方法路由）、`html/template`、`embed`、`log/slog`，`go.mod` 零第三方依赖。
- **真正的单文件交付**：`//go:embed web` 嵌入全部页面模板与静态资源；启动时不读取外部模板、CSS、JS、字体。
- **内容与合规**：六大服务方向逐项映射经营范围；经营范围页包含分类展示、许可项目提示、营业执照登记原文与一键复制。
- **品牌视觉**：暖纸色、松柏绿与柿子橙的“山城质感 × 现代编辑设计”，全部插画、图标、Logo、OG 封面均由项目自行生成，运行时**不请求任何外部图片 / 字体 / 脚本**。
- **中文字体子集**：思源宋体 / 思源黑体（Noto Serif SC / Noto Sans SC）与 Instrument Serif 按站点实际用字分块生成 woff2，共约 610 KB，全部内嵌。
- **联系表单**：
  - 前端 + 服务端双重校验；
  - 蜜罐字段（`website`）拦截机器人，触发时返回成功但不落盘；
  - 每 IP 限流：10 分钟内最多 12 次提交，超限返回 `429` 与 `Retry-After`；
  - 请求体上限 16 KB；
  - 留言追加保存到 `<data-dir>/leads.jsonl`（权限 0600），返回形如 `XF-20261215-969F29` 的需求编号；
  - 日志仅记录编号与咨询方向，不记录姓名、电话、邮箱、留言正文。
- **SEO**：每页独立 `title` / `description` / `canonical` / Open Graph / Twitter Card；`Organization` JSON-LD；动态 `/sitemap.xml` 与 `/robots.txt`。
- **安全响应头**：CSP、X-Content-Type-Options、X-Frame-Options、Referrer-Policy、Permissions-Policy。
- **性能**：文本响应自动 gzip；静态资源内容指纹（`?v=...`）缓存；首屏字体预加载；图片 / 图标为轻量 SVG 与优化 PNG。
- **可访问性**：语义化 `header / nav / main / footer`、跳到主内容链接、可见焦点样式、表单标签与错误提示 `aria-live`、移动端导航 `aria-expanded`、`prefers-reduced-motion` 支持；axe-core（WCAG 2 A/AA + 2.1 A/AA + best-practice）桌面与移动端全部页面 **0 违规**。
- **运维**：优雅关闭（SIGINT / SIGTERM）、`/api/healthz` 健康检查、启动参数 / 环境变量配置、跨平台静态编译（`CGO_ENABLED=0`）。

---

## 2. 页面一览

| 路径 | 页面 | 说明 |
| --- | --- | --- |
| `/` | 首页 | 品牌 Hero、关于速览、六大服务 Bento 网格、工作方式、合作流程、合规经营、CTA |
| `/services` | 服务矩阵 | 粘性快速定位导航 + 六项服务详情（服务内容、常见场景、边界说明）+ 许可项目提示 |
| `/about` | 关于我们 | 公司简介、品牌释义（馨 / 抚 / 数）、价值观、营业执照登记信息卡 |
| `/scope` | 经营范围 | 24 项一般项目（按方向归类）、6 项许可项目、登记原文复制、免责声明 |
| `/contact` | 联系我们 | 办公地址、负责人、地图搜索、项目咨询表单、常见问题 |
| `/privacy` | 隐私说明 | 表单信息收集、使用、存储、共享、用户权利等说明 |
| 其他 GET 路径 | 404 | 自定义“山重水复，此路未通”页面（HTTP 404） |
| `/sitemap.xml`、`/robots.txt` | SEO | 动态生成，使用配置的对外地址 |
| `/api/healthz` | 健康检查 | 返回 `{"ok":true,"service":"xinfu-site","version":"...","time":"..."}` |
| `POST /api/contact` | 联系表单接口 | JSON 提交；`GET` 返回 405 |

---

## 3. 本地运行

要求：**Go 1.24 及以上**（开发与测试环境：Go 1.27.1，Windows 11）。无需 Node.js。

```powershell
# 在项目根目录执行
go run . -addr 127.0.0.1:8080 -data .\.tmp\data
```

打开 <http://127.0.0.1:8080>。首次运行会自动创建数据目录。若本机 8080 端口被系统保留，可改用其他端口，例如 `-addr 127.0.0.1:18080`。

---

## 4. 配置项

命令行参数优先于环境变量：

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-addr` | `XF_ADDR` | `:8080` | HTTP 监听地址 |
| `-data` | `XF_DATA_DIR` | `data` | 留言数据目录（自动创建，保存 `leads.jsonl`） |
| `-base-url` | `XF_BASE_URL` | 空 | 站点对外地址，例如 `https://www.example.com`。用于 canonical、Open Graph URL、JSON-LD 与 sitemap。为空时按请求的 Host / X-Forwarded-Proto 推导，**生产环境强烈建议显式设置** |
| `-trust-proxy` | `XF_TRUST_PROXY` | `false` | 信任反向代理的 `X-Real-IP` / `X-Forwarded-For` 作为限流来源 IP。同机回环代理（如本机 Nginx，`127.0.0.1` / `::1`）默认已信任，无需开启；反向代理位于其他主机或容器网络时开启 |
| `-version` | — | — | 打印版本后退出 |

查看版本：`./xinfu-site-linux-amd64 -version`

---

## 5. 构建

### 5.1 一键构建（推荐）

```powershell
# Windows PowerShell（在项目根目录执行）
.\build.ps1 -Version 1.0.0
```

生成三个目标（`CGO_ENABLED=0`，`-trimpath`，`-s -w`）：

| 文件 | 目标平台 |
| --- | --- |
| `dist/xinfu-site-windows-amd64.exe` | Windows x64 |
| `dist/xinfu-site-linux-amd64` | Linux x64（常见云服务器） |
| `dist/xinfu-site-linux-arm64` | Linux ARM64（ARM 云主机） |

### 5.2 手动构建单平台

```bash
# 当前平台
CGO_ENABLED=0 go build -trimpath -ldflags "-s -w -X main.version=1.0.0" -o xinfu-site .

# Linux amd64 交叉编译
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 \
  go build -trimpath -ldflags "-s -w -X main.version=1.0.0" -o dist/xinfu-site-linux-amd64 .
```

> 修改了模板、CSS、JS、字体或图片后，需要重新执行 `go build`，新资源才会进入二进制。

---

## 6. 部署（只需要一个二进制）

### 6.1 直接运行

```bash
# Linux 服务器：上传 dist/xinfu-site-linux-amd64 后
chmod +x xinfu-site-linux-amd64

sudo mkdir -p /opt/xinfu-site /var/lib/xinfu-site
sudo cp xinfu-site-linux-amd64 /opt/xinfu-site/xinfu-site
sudo chmod +x /opt/xinfu-site/xinfu-site

sudo XF_BASE_URL="https://www.example.com" \
  /opt/xinfu-site/xinfu-site \
  -addr 127.0.0.1:8080 \
  -data /var/lib/xinfu-site
```

### 6.2 systemd 示例

`/etc/systemd/system/xinfu-site.service`：

```ini
[Unit]
Description=Xinfu Technology official website
After=network.target

[Service]
Type=simple
WorkingDirectory=/opt/xinfu-site
ExecStart=/opt/xinfu-site/xinfu-site -addr 127.0.0.1:8080 -data /var/lib/xinfu-site -base-url https://www.example.com
Restart=on-failure
RestartSec=3
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/xinfu-site

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now xinfu-site
sudo systemctl status xinfu-site
curl http://127.0.0.1:8080/api/healthz
```

### 6.3 Nginx 反向代理示例（HTTPS 由 Nginx / Certbot 处理）

```nginx
server {
    listen 80;
    server_name www.example.com;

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

- 应用已内置 gzip、安全响应头与 404 页面；Nginx 只需转发。
- 应用识别 `X-Forwarded-Proto` 用于推导协议；**不信任 `X-Forwarded-Host`**，因此生产环境请通过 `-base-url` / `XF_BASE_URL` 设置对外域名。
- 限流来源 IP：当直接连接来自回环地址（本机 Nginx）或开启 `-trust-proxy` 时，优先取 `X-Real-IP`，其次取 `X-Forwarded-For` 的第一项；直连公网且未开启时只使用 TCP 来源地址，无法通过伪造请求头绕过限流。上方 Nginx 示例已设置 `X-Real-IP`，可保持每访客独立计数；若反向代理在其他主机 / 容器中，请加 `-trust-proxy`（或 `XF_TRUST_PROXY=1`）。

### 6.4 数据与备份

- 首次启动会在 `-data` 指定目录创建 `leads.jsonl`（目录 0700，文件 0600）。
- 每行一条 JSON 留言，例如：

```json
{"id":"XF-20261215-969F29","created_at":"2026-12-15T14:44:00+08:00","name":"张先生","company":"某某企业","phone":"13800138000","email":"","interest":"软件定制与系统集成","message":"我们希望升级企业官网……"}
```

- 查看最新留言（Linux）：

```bash
tail -n 20 /var/lib/xinfu-site/leads.jsonl
# 如已安装 jq：
tail -n 20 /var/lib/xinfu-site/leads.jsonl | jq -r '[.created_at, .id, .name, .phone, .email, .interest] | @tsv'
```

- Windows PowerShell：

```powershell
Get-Content .\data\leads.jsonl -Encoding UTF8 | Select-Object -Last 10 | ForEach-Object { $_ | ConvertFrom-Json }
```

- 留言只保存在本机文件中，**不会自动发送邮件或短信**。请将 `leads.jsonl` 纳入备份，并定期查看；如需邮件通知，可在 `handleContact` 成功保存后接入企业邮箱 / 消息队列。
- 升级：替换二进制并重启服务即可，数据目录独立保留。

---

## 7. 联系表单 API

`POST /api/contact`，`Content-Type: application/json`，请求体上限 16 KB：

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

- `phone` 与 `email` 至少填写一项；`message` 长度 10–2000 字；`interest` 必须为下拉选项之一；`consent` 必须为 `true`。
- `website` 为蜜罐字段，真实用户应留空。
- 成功：`200 {"ok":true,"id":"XF-YYYYMMDD-XXXXXX"}`。
- 校验失败：`422 {"ok":false,"error":"...","fields":{...}}`；格式错误 / 未知字段：`400`；请求体过大：`413`；限流：`429`（带 `Retry-After: 60`）；存储失败：`500`。
- `GET /api/contact`：`405`，`Allow: POST`。

---

## 8. 目录结构

```text
.
├── main.go                      # 入口：参数、embed、HTTP 服务、优雅关闭
├── app.go                       # 路由、模板渲染、页面元数据、JSON-LD、静态资源、gzip、安全头
├── contact.go                   # 表单 API、校验、限流、蜜罐、留言 JSONL 存储
├── content.go                   # 公司信息、六大服务、经营范围（24 + 6）、流程、原则、价值观
├── go.mod
├── build.ps1                    # 一键构建 Windows / Linux amd64 / Linux arm64
├── scripts/
│   └── fetch-fonts.mjs          # 按站点实际用字抓取并生成字体子集（需 Node 18+ 与外网）
├── web/
│   ├── templates/               # Go html/template 页面模板（内嵌）
│   │   ├── layout.html          # head、导航、CTA、页脚等公共片段
│   │   ├── home.html
│   │   ├── services.html
│   │   ├── about.html
│   │   ├── scope.html
│   │   ├── contact.html
│   │   ├── privacy.html
│   │   └── 404.html
│   └── static/                  # 全部内嵌静态资源
│       ├── css/site.css         # 设计系统与响应式样式
│       ├── css/fonts.css        # 自动生成的 @font-face 子集声明
│       ├── js/site.js           # 导航、滚动显现、FAQ、复制、定位高亮、表单
│       ├── fonts/*.woff2        # 22 个字体子集（约 610 KB）
│       └── img/                 # favicon.svg / favicon-32.png / apple-touch-icon.png / og-cover.png / icons.svg
├── dist/                        # 构建输出（单二进制）
└── README.md
```

---

## 9. 内容维护

- **修改 ICP 备案号**：编辑 `content.go` 中的 `ICPNumber`（如新增备案号或变更主体）；`ICPURL` 为工信部备案查询链接。
- **修改公司信息 / 服务 / 经营范围**：编辑 `content.go`。`generalScopeGroups` 是按方向归类的 24 项一般项目，`licensedScope` 是 6 项许可项目，`ScopeRaw` 是登记原文；若增删文字，请同步检查三者一致性。
- **修改页面文案**：编辑 `web/templates/*.html`。
- **修改颜色 / 间距 / 响应式**：`web/static/css/site.css` 顶部的设计令牌（`:root`）。主要色值：松柏绿 `#122C25`、暖纸 `#F4EFE5`、柿子橙 `#E2643C`、珊瑚橙深色文字 `#D65B36` / `#A63F1E`（用于小字号，保证对比度）。
- **新增页面**：在 `web/templates/` 添加模板 → 在 `app.go` 的 `routes()` 与 `buildPage()` 注册路径和元数据 → 加入 `handleSitemap` 的路径列表（如需要）→ 重新构建。
- **更新字体子集**：当页面新增了当前字体子集未覆盖的汉字时，在项目根目录执行：

  ```bash
  node scripts/fetch-fonts.mjs
  go build ...
  ```

  脚本会重新扫描 `web/templates/`、`web/static/js/` 与 `content.go` 的用字，访问 Google Fonts 下载新的 woff2 子集并重写 `web/static/css/fonts.css`。未重新生成时，缺失字符会自动回退到系统宋体 / 黑体，不会乱码。

- **字体许可**：Noto Serif SC、Noto Sans SC、Instrument Serif 均以 SIL Open Font License 1.1 发布，来自 Google Fonts；仅嵌入站点所需的字形子集。
- **素材**：站内所有插画、图标、Logo、favicon 与分享封面均由项目自身生成（SVG / PNG），无外部热链图片。若新增图片，放入 `web/static/img/` 后重新构建即可内嵌。

---

## 10. 已验证与未验证

以下检查在开发环境（Windows 11、Go 1.27.1、Chrome 无头模式、`http://127.0.0.1:18080`）实际执行：

- `gofmt` / `go vet ./...` / `go build` 通过；
- 7 个页面、静态资源、`sitemap.xml`、`robots.txt`、`/api/healthz` 状态码正常，404 返回自定义页面与 404 状态；
- 浏览器交互测试 19 项通过：空表单校验、非法邮箱 / 过短描述、错误随输入清除、字数统计、成功提交与编号、JSONL 持久化、重置、蜜罐、FAQ 手风琴、复制经营范围原文（剪贴板内容逐字比对）、服务页定位高亮、SEO 结构化数据；
- 接口边界测试：非法 JSON（400）、空对象（422）、未知字段（400）、超大请求体（413）、非法咨询方向（422）、蜜罐不落盘（200）、每 IP 限流（第 13 次提交返回 429 + `Retry-After: 60`）；
- 站内链接 / 锚点 / 静态资源 / sitemap 抓取检查 0 问题；
- axe-core 可访问性检查：桌面 1440×900 与移动 390×844 下全部页面均为 **0 违规**；
- 响应式检查：390px 宽度下无横向溢出；移动端菜单开合、Esc 关闭、跳转正常。

**尚未验证 / 需要上线前处理：**

- Linux amd64 / arm64 二进制由本机交叉编译生成，**未在 Linux 主机上实际启动验证**；Windows 二进制已实际运行并通过上述全部测试；
- 未在 Firefox、Safari 真机上测试（样式使用了 `text-wrap: balance`、`backdrop-filter` 等现代 CSS 特性，旧浏览器会平稳降级）；
- 未在真实公网域名与 HTTPS 反向代理后验证 canonical、访问日志与限流来源 IP；
- 高德地图搜索链接仅作为外部跳转，未验证具体坐标标注效果；
- 未配置真实电话、邮箱与邮件通知（原始资料未提供 / 需按实际主体补充）；ICP 备案号 `黔ICP备2026025921号-1` 已配置；
- 表单留言保存在本机 `leads.jsonl`，没有后台管理界面，请按第 6.4 节查看与备份。
