# 示例站点：guizhouxinfu

> 这是随 **Tessera** 提供的完整示例站点，不是程序本体。Tessera 的服务、配置与部署文档见根目录 [`README.md`](../../README.md)。

贵州馨抚网络科技有限公司贵阳第二分公司企业官网示例：演示 Tessera 的多页面模板渲染、JS 路由、SQLite 联系表单、`async`/`await`、定时清理与自动 SSL 配置（生产凭据不提交仓库）。

> **登记信息与合规口径**
> - 网站中的企业名称、统一社会信用代码、类型、负责人、成立日期、经营场所与经营范围，均依据用户提供的营业执照（副本）整理。
> - 服务内容严格对应登记经营范围：**24 项一般项目 + 6 项许可项目**。许可项目仅标注“经相关部门批准后方可开展”，不宣称已取得相应许可。
> - 营业执照未提供电话、邮箱与网址，因此网站**没有编造**这些信息；联系渠道为“办公地址 + 负责人 + 在线提交表单 + 高德地图搜索链接”。上线前如需补充，请修改站点配置/模板/页面模块后重新生成站点。
> - ICP 备案号为 **黔ICP备2026025921号-1**（配置于 `sites/guizhouxinfu/lib/site-data.js` 的 `Company.ICP`），在所有页面页脚显示并链接至工信部备案系统 `https://beian.miit.gov.cn/`。
> - 网站未虚构客户案例、成立年限、团队规模或资质证书。
> - 在线表单提交后会把您填写的咨询信息保存到本网站运行服务器上的 SQLite 数据库（路径由站点 `[databases.main].dsn` 配置，通常位于 `<data>/contact.db`），仅用于回应咨询与业务沟通；保存期限为 1 年，到期自动删除。联系页与隐私说明已同步披露收集字段、用途、保存期限及查阅/更正/删除权利，详见下文「联系表单接口」。

## 页面与接口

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


## 目录结构（站点源）

```text
sites/guizhouxinfu/
├── site.toml              # 站点唯一配置：域名/证书/settings/runtime_timeout/[databases.main]
├── index.js               # 服务端 JS 入口
├── lib/
│   ├── contact.js         # 联系表单 async 处理：校验、SQLite 持久化、每日清理
│   ├── pages.js           # 页面/404/sitemap/robots 路由处理器与元数据
│   └── site-data.js       # 页面内容数据（Company/Services/Interests 等）
├── templates/             # Go html/template 模板（layout + 各页面 + 404）
├── static/                # 前端静态资源（生成到 public/static）
└── README.md              # 本说明
```

## 联系表单接口（`index.js` + `lib/contact.js`）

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
- 存储表 `contact_messages`（SQLite，路径由站点 `[databases.main].dsn` 直接配置，通常为 `<data>/contact.db`）：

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

## 内容维护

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
- **新增站点**：新建 `sites/<id>/`（独立 `site.toml`、`index.js`、模板、静态资源、服务端模块）；纯静态站点只 `app.static`；动态站点按需注册路由/模板/定时任务；`build.ps1` 或 `-generate` 生成并上传；详见根目录 README 的多站点章节。
- **更新字体子集**：

  ```bash
  node scripts/fetch-fonts.mjs
  ```

  脚本会扫描 `sites/guizhouxinfu/templates/`、`sites/guizhouxinfu/static/js/` 与 `sites/guizhouxinfu/lib/` 的用字，访问 Google Fonts 下载 woff2 子集并重写 `sites/guizhouxinfu/static/css/fonts.css`。未重新生成时缺失字符会回退到系统宋体/黑体；生成字体会改变静态资源哈希，请随后重新生成站点。
- **字体许可**：Noto Serif SC、Noto Sans SC、Instrument Serif 均以 SIL Open Font License 1.1 发布，来自 Google Fonts；仅发布站点所需的字形子集。
- **素材**：站内所有插画、图标、Logo、favicon 与分享封面均由项目自身生成（SVG / PNG），无外部热链图片。若新增图片，放入 `sites/guizhouxinfu/static/img/` 后重新生成即可。
