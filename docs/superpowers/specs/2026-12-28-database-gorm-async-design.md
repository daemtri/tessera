# 数据库（GORM）+ JS async/await 设计（v1.5.0）

## 背景与目标

馨抚官网目前是完全由站点 JS 路由 + 运行时 Go 模板引擎驱动的多站点托管平台，站点 JS 处理器是同步的（2 秒总超时）。本次改动：

1. 在宿主中引入 GORM，支持 MySQL、PostgreSQL、SQLite 三种方言，并保持 `CGO_ENABLED=0` 可构建；
2. 将数据库能力以 GORM 风格链式 ORM API 暴露给站点 JS（`app.db`），所有终端操作返回 Promise；
3. 站点事件循环支持原生 Promise / `async` / `await`，请求处理器、`app.notFound`、定时任务回调都可以是 `async` 函数或返回 Promise；
4. 馨抚官网联系表单改为 async 写入生产 SQLite（`/mnt/app/website/data/contact.db`），保留 1 年并每日自动清理，同步更新隐私说明与页面文案；
5. 版本号升至 `1.5.0`，完成构建、部署与线上验证。

### 非目标

- 不暴露 Go struct 模型、GORM hooks、关联加载、AutoMigrate/Migrator API。
- 不替换现有每站点单 goja runtime、单事件循环、模板渲染、热重载/重扫、自动 SSL 架构。
- 不引入 Node.js 或 `goja_nodejs` 事件循环。
- 不提供数据库管理后台、留言查看后台或导出接口。
- 不把站点 `site.toml` 中的 DSN 直接提交到仓库；不把 DSN 写入生成的 `site.json`。
- 不支持 `index.js` 顶层 `await`、加载阶段数据库操作、嵌套事务。
- 不改变联系表单已有字段校验规则、请求大小限制、蜜罐语义和错误码（除数据库失败新增的 500 响应外）。

## 1. 架构方案

### 1.1 选型

采用 **在现有事件循环上接入 goja 原生 Promise**：

- goja 运行时本身支持 Promise、`async`/`await`，并在 Go 侧进入/离开 runtime 时自动排空微任务队列（`jobQueue`）。
- 保留当前每站点一个 `runtimeInstance`、一个 `jobs` 事件循环 goroutine；所有 JS 字节码仍只在该 goroutine 执行，不允许并发访问 `vm`。
- 数据库 I/O 在 Go worker goroutine 中执行，完成后投递到站点事件循环，在事件循环 goroutine 中 resolve/reject goja Promise 并驱动 async continuation。
- 这样同一站点的 JS 执行仍是串行的，但等待数据库期间事件循环可处理其他请求、静态资源和定时任务；不同请求可同时存在多个在途数据库查询。

### 1.2 异步处理器与 Promise 生命周期

- 处理器（`app.get/post/put/patch/delete/head/options/any`、`app.notFound`）调用后：
  - 若返回值是原生 goja Promise，宿主挂接 fulfillment/rejection 处理，等待其 settled；
  - 否则按当前同步规则立即转换响应；
  - `resolve` 的值继续走现有 `responseFromValue` 规则（`ctx.render`/`ctx.json`/`ctx.text` 响应对象、普通对象/数组/字符串 → 200 JSON、`undefined`/`null` → 204、非法状态码/序列化失败 → 500），`reject` 或未捕获异常 → 记录 ERROR 并返回 500 JSON `{"ok":false,"error":"接口处理失败"}`。
  - `app.notFound` 使用相同的异步等待和响应语义（由现有 `handleRoute` 统一处理）。
- 定时任务（`app.every`、`app.cron`）回调同样支持 Promise：
  - 同步回调保持原行为；
  - Promise 完成（resolve 或 reject）后才安排下一次调度（与现有串行语义一致，不重叠）；
  - reject/异常记录 `定时任务执行失败`，超时记录 `定时任务执行超时`，之后仍安排下一次调度；`Stop`/热重载时取消任务且不再调度。
- `index.js` 与 `require` 模块的加载阶段保持同步，`app` 注册仍只允许在加载阶段；顶层 `await` 和不支持的加载期数据库终端调用会失败/抛错。
- 支持返回 Promise 的处理器示例：

```js
app.get("/api/async", async function (ctx) {
  await Promise.resolve();
  return ctx.json(200, { ok: true });
});

app.get("/api/data", async function (ctx) {
  var rows = await app.db.table("contact_messages")
    .where("interest = ?", "其他合作")
    .order("created_at desc")
    .limit(20)
    .find();
  return { ok: true, items: rows };
});
```

### 1.3 超时、取消与生命周期

- 现有 **2 秒总超时**保持：同步处理器、async 处理器整个 Promise 生命周期（包含所有 `await` 与数据库查询）、`notFound`、定时任务回调均限 2 秒。
- 单段 JS 执行仍用 goja `vm.Interrupt` 保护（每段不超过剩余总时限；无剩余时间则不再执行该 continuation）。
- 每个异步操作创建 `context.WithTimeout(..., 2s)`；数据库查询使用该操作 context，超时自动取消。
- 超时行为：
  - HTTP 路由/notFound：返回 504 JSON `{"ok":false,"error":"接口处理超时"}`（与现有超时响应一致）；宿主注册的 Promise 结算回调（响应转换/事务提交/回滚）在操作已结束后不再执行，不写旧响应；站点代码自行创建的 JS Promise 在超时后被 JS 代码 resolve 时，goja 可能仍运行其 JS continuation，但宿主操作已标记结束，不能写响应，且其中的数据库终端操作立即被拒绝（`操作已结束`）；
  - 定时任务：记录超时日志，继续正常安排下一次调度；
  - 数据库查询 goroutine 在 context 取消后尽快退出；宿主数据库结果晚到时若操作已完成则丢弃，不再 resolve/reject 旧 Promise，不触发 JS continuation。
- 热重载/Stop：
  - 停止旧 runtime 时取消全部在途异步操作与数据库查询，停止定时器，`vm.Interrupt`，等待在途 HTTP 请求引用释放（沿用现有 ref 计数与 `waitRefsClosed`），最后关闭该 runtime 的数据库连接池；
  - 旧 runtime 被替换前先停止，新 runtime 使用自己的 `runtimeDB`/连接池；
  - 模板/JS/`site.json` 热重载成功替换、失败保留旧 runtime 的规则不变。
- 事件循环仍不并发执行 JS：Promise continuation 通过事件循环 job 执行；数据库完成事件只投递 job，不直接访问 `vm`。

## 2. 数据库配置与生成器

### 2.1 `site.toml` 的 `[database]`

在 `site.toml` 新增可选独立配置段（不再作为模板数据，也不进入 `site.json.data`）：

```toml
[database]
driver = "sqlite"          # mysql | postgres | sqlite，必填
dsn_env = "LEGACY_DB_DSN"   # 可选，默认 LEGACY_DB_DSN
max_open_conns = 10        # 可选，默认 10
max_idle_conns = 5         # 可选，默认 5
conn_max_lifetime = "30m"  # 可选，默认 30m
conn_max_idle_time = "5m"  # 可选，默认 5m
```

- `driver`：仅接受 `mysql`、`postgres`、`sqlite`（大小写不敏感，存储为小写）。
- `dsn_env`：环境变量名，需匹配 `^[A-Za-z_][A-Za-z0-9_]*$`；缺省为 `LEGACY_DB_DSN`。
- `max_open_conns`：正整数，默认 10；`max_idle_conns`：非负整数且不大于 `max_open_conns`，默认 5。
- `conn_max_lifetime`、`conn_max_idle_time`：Go duration 字符串（如 `30m`、`5m`），非负，默认 `30m`/`5m`。
- `[database]` 出现未知字段、非法值、非字符串/整数/布尔类型时报错；`site.toml` 顶层其余键仍按现有站点数据处理并应用保留字段冲突检查。
- 实际 DSN 只从环境变量读取，不写入 `site.toml` 生成物、`site.json`、日志。未配置 `[database]` 的站点不创建 `app.db`。
- `site.json` 增加脱敏后的 `database` 对象（含规范化默认值后的字段，无 DSN 值），生成器不读取环境变量、不连接数据库。
- 运行期 watcher 与站点重扫继续监视 `site.json`；`SiteRuntimeMeta.Database` 变化时重建 runtime（关闭旧连接池，使用新配置）；DSN 环境变量本身变化需重启服务生效。

### 2.2 运行期初始化与失败语义

- runtime 创建时只保存数据库配置，**不执行网络连接/数据库 I/O**，避免数据库不可用影响站点加载、静态页面和其他路由。
- 首次数据库操作时在 worker goroutine 中惰性创建 GORM 连接池并缓存；失败返回 rejected Promise，不缓存失败句柄，后续操作可重试；环境变量缺失/DSN 非法按操作错误返回。
- 驱动：
  - MySQL：`gorm.io/driver/mysql v1.6.0`
  - PostgreSQL：`gorm.io/driver/postgres v1.6.0`（保持 Go 1.24 兼容；不使用要求 Go 1.25 的更高版本）
  - SQLite：`github.com/glebarez/sqlite v1.11.0`（纯 Go，保持 `CGO_ENABLED=0`）
  - GORM：`gorm.io/gorm v1.31.2`
  - 保持 `go.mod` 的 `go 1.24.0`；任何依赖升级不得抬高 Go 版本要求。
- GORM 日志使用 Silent/Discard，不把 SQL 变量/表单内容写入日志；错误通过 rejected Promise 暴露，由处理器或宿主按既有错误语义记录（记录 site、route、错误信息，不记录请求体）。
- 连接池应用配置的 `SetMaxOpenConns`/`SetMaxIdleConns`/`SetConnMaxLifetime`/`SetConnMaxIdleTime`。
- SQLite DSN 支持现代 SQLite URI 参数，例如 `file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`；测试使用临时文件 DSN。

## 3. 暴露给 JS 的 GORM 风格 API

未配置 `[database]` 时 `app.db` 不存在（`undefined`）；配置后 `app.db` 在 `index.js` 加载阶段可见，但数据库终端操作只能在请求处理器/定时任务执行期调用，加载期调用抛错。

### 3.1 链式查询构造器

`app.db.table(name)` 返回不可变查询构造器（每个链式调用返回新对象，不修改原对象）：

- `where(query, ...args)`：`query` 为带 `?` 占位符的字符串（参数通过 `args` 传入，参数值不拼接 SQL），或对象 `{ column: value }`（等值 AND 条件，空对象忽略）；可多次调用累积 AND 条件。
- `select(...columns)`：选择列，字符串参数；可传多个参数或单个逗号分隔字符串。
- `order(expr)`：排序表达式（如 `"created_at desc"`），可多次调用按顺序累积。
- `limit(n)`、`offset(n)`：非负整数。
- 终端方法（均返回 Promise）：
  - `find()` → `Promise<Array<Object>>`，空结果返回 `[]`；
  - `first()` → `Promise<Object|null>`，无结果返回 `null`；
  - `count()` → `Promise<number>`；
  - `pluck(column)` → `Promise<Array<value>>`；
  - `create(record)` / `create(records)` → `Promise<{ rowsAffected: number }>`，支持单个 JS 对象或非空 JS 对象数组；空对象/空数组/非对象报错；
  - `update(values)` → `Promise<{ rowsAffected: number }>`，要求已设置至少一个 `where` 条件，否则 reject（防止全表更新）；
  - `delete()` → `Promise<{ rowsAffected: number }>`，要求已设置至少一个 `where` 条件，否则 reject（防止全表删除）。
- 查询条件中的表名/`pluck` 列名必须是简单标识符（字母/数字/下划线，可带一段 schema 前缀，例如 `main.contact_messages`），非法标识符报错；`where`/`order`/`select` 中的原始 SQL 片段由站点代码负责，用户输入必须通过参数或对象条件传入。
- 行结果转换为普通 JS 对象（列名 → 值）：`nil` → `null`，`bool`、`string`、整数/浮点数值、`time.Time` 转为 ISO8601 字符串、`[]byte` 转为字符串；不暴露 Go 类型方法。

### 3.2 根对象终端方法与事务

- `app.db.raw(sql, ...args)` → `Promise<Array<Object>>`：执行 SELECT/返回结果集的 SQL（GORM Raw + Scan）。
- `app.db.exec(sql, ...args)` → `Promise<{ rowsAffected: number }>`：执行 INSERT/UPDATE/DELETE/DDL 等非查询 SQL（GORM Exec）。
- `app.db.transaction(async function (tx) { ... })` → `Promise<any>`：
  - 回调参数 `tx` 提供 `table`、`raw`、`exec`（与根对象相同的查询/执行能力，但不含 `transaction`）；
  - 回调返回 Promise（或同步值）resolve 后提交事务，并以回调结果 resolve 外层 Promise；
  - 回调 throw/reject、数据库错误或超时则回滚并 reject 外层 Promise（保留原始错误信息）；
  - 不支持嵌套事务（`tx` 无 `transaction`，且根对象上的 transaction 不可重入）；
  - 事务内查询使用操作 context；操作超时/Stop 时事务由 driver/context 回滚并释放连接。
- 数据库错误以 JS `Error`（可 catch，含可读 `message`）reject；参数化查询不拼接参数值。

## 4. 馨抚官网联系表单与隐私文案

### 4.1 配置与表结构

- `sites/guizhouxinfu/site.toml` 添加：

```toml
[database]
driver = "sqlite"
dsn_env = "LEGACY_DB_DSN"
```

- 生产默认 DSN：`LEGACY_DB_DSN=file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`（写入服务器环境文件，保持 0600），数据库文件位于已有可写数据目录 `/mnt/app/website/data/`。
- 联系表单使用表 `contact_messages`（SQLite DDL，`CREATE TABLE IF NOT EXISTS`）：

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
CREATE INDEX IF NOT EXISTS idx_contact_messages_created_at
  ON contact_messages (created_at);
```

- 表初始化在首次成功写入时惰性执行（Promise 缓存，成功复用；失败清除缓存允许后续请求立即重试；若初始化 Promise 因宿主超时被遗弃而长期未结算，后续请求在超过超时窗口（约 2.1 秒）后丢弃陈旧缓存并重新初始化，避免联系接口永久卡死），不在 `index.js` 加载阶段执行。
- 每次保存写入清洗后的字段、参考编号（`reference`，即返回给用户的 `id`）、`consent = 1`、`created_at` 为 UTC ISO 字符串；不保存 IP、User-Agent 或请求头。
- 参考编号沿用现有 `XF-YYYYMMDD-XXXXXX` 格式；主键冲突视为写入失败（不生成重复记录）。

### 4.2 接口行为

- `POST /api/contact` 保持现有请求格式、大小限制（脚本 16KB UTF-8、宿主 64KB）、400/413/422/405、所有字段校验规则和成功响应格式 `200 {"ok":true,"id":"XF-YYYYMMDD-XXXXXX"}`。
- 字段校验与清洗后，async handler 通过 `app.db.table("contact_messages").create(...)` 写库；成功后返回参考编号。
- 在请求格式/字段类型检查通过后，蜜罐字段 `website` 非空时直接返回成功编号（不进行业务校验），**不写库**。
- 校验失败（422）或格式错误（400/413）**不写库**。
- 数据库写入/初始化失败时：记录不含表单内容的错误日志（例如经 `console.error`，仅记录错误摘要），返回 `500 {"ok":false,"error":"提交失败，请稍后重试。"}`，不返回虚假成功编号；前端沿用现有错误展示。
- 保留期限 1 年：在 `index.js` 注册每日 cron（例如 `"17 3 * * *"`）async 任务，删除 `created_at` 小于当前时间减 365 天的记录；删除失败记录日志，不影响下一次调度。实现使用 `new Date().toISOString()` 等 UTC ISO 字符串保证字典序比较一致。
- 隐私/联系页面文案、`lib/pages.js` 元数据与 README 全部删除“表单不保存 / 仅即时校验 / 不会后续联系”描述，改为准确说明：
  - 联系页：表单提交后会安全保存咨询内容并用于业务沟通；保留期限 1 年、到期自动删除；可通过办公地址/负责人要求查阅、更正或删除；成功面板文案改为“提交成功”并展示参考编号；蜜罐/校验语义不变。
  - 隐私说明：列明收集字段（称呼、公司/机构（选填）、手机或邮箱（至少一项）、咨询方向、需求描述、同意记录、提交时间）、处理目的（回应咨询与业务沟通、安全防护）、存储方式与地点（用于本网站运行的中国境内服务器数据库）、保存期限（1 年，到期自动删除）、共享/披露规则、个人信息权利（查阅、复制、更正、删除，通过办公地址或负责人联系）、未成年人保护及更新日期（2026 年 12 月 28 日）。
  - 测试必须断言所有页面不再包含“不会保存”“不保存留言”“仅用于提交时的即时校验”等旧表述，并包含新保留期限/权利说明。

## 5. 安全、错误处理与兼容性

- `app.db` 仅对配置了 `[database]` 的站点存在；每个站点独立数据库配置/连接池，站点间不共享句柄。
- 参数化：`where` 参数、对象条件、`create`/`update` 值由 GORM 参数化绑定；仅 `table`/列名做标识符校验；`raw`/`exec`/`where` 的 SQL 片段由站点代码负责。
- `update`/`delete` 无 `where` 拒绝执行；不提供 `AllowGlobalUpdate`。
- GORM 日志静默；错误日志不得包含请求体、表单字段值、DSN 或密码。
- 现有同步处理器、纯静态站点（未配置 `[database]`）、模板渲染、热重载失败保留旧 runtime、未知 Host 重扫、静态安全、`app.notFound` 优先级与响应规则保持兼容。
- 异步处理器超时不得污染下一个请求（沿用并扩展现有 `runJS` 超时握手/`vm.Interrupt`/`ClearInterrupt` 机制）；超时/Stop 后宿主数据库结果不再 resolve/reject 或执行 continuation；已结束操作中调用数据库终端方法立即抛错 `操作已结束`；Promise 拒绝原因（包括 toString/Proxy 抛错）必须安全转换为错误并立即完成 500/失败日志，不得让操作挂到超时。
- 未配置数据库时站点 JS 不调用 `app.db`；馨抚站点页面路由不访问数据库，只在 `/api/contact` 写库，因此数据库不可用时静态页面、sitemap、robots、404 均正常。
- 运行期日志：数据库错误由处理器/reject 路径记录，包含 `site`、`route`/`task`、错误信息，不记录表单内容或 DSN。

## 6. 测试要求

- **配置/生成器**：`[database]` 解析与默认值、driver 限制、dsn_env 名称校验、连接池/时长校验、未知字段报错、`database` 不进入 `site.json.data`/模板、`site.json` 只含脱敏 `database` 配置且无 DSN、无 `[database]` 站点保持兼容、`SiteRuntimeMeta` 变更触发 registry/watcher 重建。
- **异步运行时**：同步处理器回归；async 处理器 resolve 响应对象/普通值/undefined/throw/reject（含 toString/Proxy 抛错的拒绝原因立即 500/失败日志，不延迟为超时）；`app.notFound` async；async 定时任务（等待完成、拒绝/超时日志、停止后不再调度）；2 秒总超时（测试用短超时配置）及超时后宿主迟到数据库结果不执行、不污染后续请求；已结束操作中的数据库调用立即拒绝；共享 Promise 并发请求不串上下文；多请求/多查询并发时 JS 仍串行且事件循环不阻塞；热重载/Stop 取消在途操作与查询、关闭连接池；加载阶段数据库操作失败。
- **GORM JS API（SQLite 真实集成）**：`table/where(字符串与对象)/select/order/limit/offset/find/first/count/pluck/create(单条/数组)/update/delete/raw/exec`、返回值与类型转换、空结果、参数化、非法表名/列名、`update`/`delete` 无 where 拒绝、commit/rollback、嵌套事务拒绝、错误对象可 catch、SQL 注入字符按参数处理。
- **驱动配置**：三种 driver 的配置校验/选择的单元测试；SQLite 使用临时文件真实跑通；确保 `CGO_ENABLED=0` 构建（Go 1.24 兼容）；MySQL/PostgreSQL 至少覆盖 dialector 选择/错误路径，不依赖真实外部服务器。
- **联系表单/站点**：更新 `contact_test.go` 为真实 SQLite 写入测试（成功写入并返回编号、字段清洗、蜜罐/422/400/413/405 不写库、唯一参考编号、数据库写入失败返回 500 文案且静态页仍 200、无 env 时静态页正常而接口 500、初始化超时后陈旧 schema 缓存自愈恢复写入、1 年清理删除旧记录保留新记录、非法/无 where 不经由站点 API 传入）；更新 `xinfu_test.go` 隐私/联系文案断言与元数据断言；确保生成产物 `dist/sites/guizhouxinfu` 与源码一致（`site.json` 含脱敏 database）。
- **文档/构建**：`build.ps1` 默认版本 `1.5.0`；README 更新配置、API、async、联系表单持久化/隐私、测试与部署验证记录。

## 7. 交付与部署

- 版本 `1.5.0`，构建三平台二进制与 `dist/sites/guizhouxinfu`。
- 部署 ECS：上传新二进制与站点包，保持 `config.toml` 与 SSL 状态不变；在 `/mnt/app/website/aliyun.env`（或等价 0600 环境文件）追加 `LEGACY_DB_DSN`；重启 `tessera`。
- 线上验证：`/api/healthz` 版本 1.5.0；页面/404/sitemap/robots/静态资源/证书不变；`POST /api/contact` 返回 200 编号并在 SQLite 中查到对应记录（字段一致、无 IP 等额外数据）；蜜罐/非法请求不落库；SQLite 文件权限与 `data/` 目录可写；数据库不可用（或 env 缺失）时静态页面仍 200 而联系接口返回 500 文案；清理任务不会删除新记录；更新 README 验证记录并提交推送 `main`。
