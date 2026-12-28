# 多数据库连接与读写分离设计（v1.6.0）

## 目标

在 v1.5.0 单站点单 `[database]` / `app.db` 基础上增加：

1. 统一的多命名连接配置 `[databases.<name>]`（旧 `[database]` 保留向后兼容），每个连接独立驱动/主库 DSN/只读 DSN 列表/连接池/生命周期；
2. 每个连接可选配置多个只读 DSN 环境变量实现读写分离：读操作轮询只读连接，全部只读失败自动回退主库；写操作与事务始终走主库；
3. JS API 同时支持默认连接向后兼容、命名连接 `app.db("name")` / `app.db.name`、显式 `read` / `write` 句柄；
4. 馨抚站点迁移到新配置格式并部署 v1.6.0。

## 1. 配置格式

统一新格式：

```toml
[databases.main]
  driver = "sqlite"
  dsn_env = "LEGACY_DB_DSN"                 # 主库/写库 DSN 环境变量
  read_dsn_envs = ["LEGACY_DB_READ_1_DSN", "LEGACY_DB_READ_2_DSN"]  # 可选；只读连接 DSN 环境变量列表
  default = true                            # 可选；多连接时指定 app.db 默认连接（最多一个 true）
  max_open_conns = 10
  max_idle_conns = 5
  conn_max_lifetime = "30m"
  conn_max_idle_time = "5m"

[databases.analytics]
  driver = "sqlite"
  dsn_env = "ANALYTICS_DB_DSN"
```

规则：

- `[database]` 旧格式继续支持（字段同原 `[database]`，可额外使用 `read_dsn_envs`；允许字段为 `driver`、`dsn_env`、`read_dsn_envs`、`max_open_conns`、`max_idle_conns`、`conn_max_lifetime`、`conn_max_idle_time`），等价于名为 `default` 的默认连接（`default = true`），不允许 `default` 字段。
- `[database]` 与 `[databases]` 不允许同时出现（生成器报错）。
- `[databases]` 必须是表且非空；连接名须匹配 `^[a-z][a-z0-9_]{0,31}$`；禁止与 JS 方法/函数属性冲突的保留名：`table`、`raw`、`exec`、`transaction`、`read`、`write`、`connection`、`name`、`length`、`prototype`、`constructor`、`call`、`apply`、`bind`、`arguments`、`caller`、`toString`、`valueOf`、`hasOwnProperty`、`__proto__`。
- 每个连接字段：`driver`（必填：`mysql|postgres|sqlite`，大小写不敏感规范小写）、`dsn_env`（可选默认 `LEGACY_DB_DSN`，环境变量名校验）、`read_dsn_envs`（可选字符串数组，每项为合法环境变量名，非空、无重复）、`max_open_conns`（正整数默认 10）、`max_idle_conns`（非负整数默认 5，不大于 `max_open_conns`）、`conn_max_lifetime`（默认 30m）、`conn_max_idle_time`（默认 5m）、`default`（仅新格式，可选布尔；最多一个 true）。
- 默认连接规则：`[database]` 为默认；`[databases]` 仅一个连接且未设置 `default` 时该连接自动成为默认；多个连接时按 `default = true` 指定；多个 `true` 报错；多个连接且均未设置 default 允许存在（此时 `app.db` 无默认连接，只能按名称访问）。
- 生成 `site.json` 使用新字段 `databases`（映射 name → 脱敏配置，包含 `default`、`dsn_env`、`read_dsn_envs` 等，不含 DSN 值）；不再写旧 `database` 字段。运行时继续兼容读取旧 `site.json` 的 `database` 字段（映射为 `default` 默认连接）；两者同时存在时优先 `databases`。
- `siteRuntimeMeta` / `runtimeConfig` 传递 `databases`；watch `site.json` 与 registry 重扫比较 `databases`（及兼容旧字段）变化后重建 runtime、关闭旧连接池。
- 生成器不读取环境变量、不连接数据库。DSN 环境变量变化仍需要重启服务生效。

## 2. 连接池与读写分离

- 每个命名连接独立管理主库（写）池与只读池：首次操作时在 worker goroutine 中惰性打开（不进行网络 I/O 的驱动配置，GORM 日志静默，失败不缓存）；每个池应用该连接的连接池参数；`Stop`/热重载关闭该连接全部分配的主库/只读连接池。
- 每个连接的主库 DSN 从 `dsn_env` 读取；只读 DSN 从 `read_dsn_envs` 逐项读取。环境变量缺失/DSN 非法/打开/查询失败只影响该连接/该次操作，不影响站点加载、其他连接或静态页面。
- 读操作：`find`、`first`、`count`、`pluck`、`raw`（约定 `raw` 用于 SELECT/只读查询）。若配置了只读池：
  - 按轮询（round-robin，每次操作原子递增起点）选择只读连接；依次尝试全部只读连接（连接失败或查询失败都尝试下一个）；
  - 如果有只读成功，返回其结果；
  - 全部只读失败时记录 WARN 日志（site、连接名、只读错误摘要；不记录 SQL 参数/请求体），然后回退主库执行同一只读操作；主库失败则向 JS reject 主库错误；
  - 未配置 `read_dsn_envs` 时读操作直接走主库。
- 写操作：`create`、`update`、`delete`、`exec` 与 `transaction` 始终走主库；`transaction` 内全部操作（含读/raw/exec）都使用该事务的主库连接。
- 操作使用所属请求/定时任务的 2 秒总超时 context；context 取消后终止重试/回退，不继续尝试。
- 显式句柄：每个连接对象提供 `read` 与 `write` 句柄：
  - `read`：暴露 `table`（仅读终端 `find/first/count/pluck`；写终端 `create/update/delete` 返回 rejected Promise `只读连接不支持写操作`）与 `raw`；无 `exec`、无 `transaction`；读操作走上述只读轮询/回退逻辑。
  - `write`：暴露 `table`（全部终端，读终端也强制主库）、`raw`、`exec`、`transaction`，全部走主库。
- 默认连接对象（未显式 `read`/`write`）自动路由：读终端/`raw` 走只读逻辑，写终端/`exec`/`transaction` 走主库。
- `transaction` 仅存在于连接对象/`write` 句柄/默认连接；使用主库 `Begin`，回调 `tx` 提供 `table/raw/exec`（全部绑定该事务连接），不支持嵌套事务（跨连接也不允许，事务中调用任何 `transaction` reject）。

## 3. JS API `app.db`

- 未配置任何数据库时 `app.db` 仍为 `undefined`。
- 配置了数据库时 `app.db` 是一个可调用函数对象，同时保留对象属性访问，向后兼容旧代码：
  - 默认连接存在时：`app.db.table(...)`、`app.db.raw(...)`、`app.db.exec(...)`、`app.db.transaction(...)`、`app.db.read`、`app.db.write` 等价于默认连接对象上的同名访问；`app.db` 自身也可作为默认连接对象。
  - 命名访问：`app.db("main")` / `app.db.main` 返回名为 `main` 的连接对象；连接对象提供 `table`、`raw`、`exec`、`transaction`、`read`、`write`。
  - `app.db()`（无参数）返回默认连接；未配置默认连接时抛错 `未配置默认数据库连接，请使用 app.db("名称") 或 app.db.<名称> 访问`；访问不存在的名称抛错 `数据库连接不存在: <name>`；无默认时 `app.db.table` 等代理方法调用抛同样错误，`app.db.read`/`app.db.write` getter 抛同样错误。
  - 连接名/调用名转换：`app.db(name)` 将参数转字符串匹配连接名；`app.db.<name>` 为自有可枚举属性（通过 getter 返回连接对象）。
- 现有 `app.db` 链式 API、参数化、`where`/`select`/`order`/`limit`/`offset`、终端返回 Promise、已结束操作 `操作已结束` 拒绝、GORM 静默日志、Promise 拒绝原因安全转换、事务提交/回滚/超时/Stop/热重载行为保持。
- 馨抚站点（当前仅 SQLite 主库、无只读）迁移 `site.toml` 到 `[databases.main]`（`default = true`、`dsn_env = "LEGACY_DB_DSN"`）；联系表单逻辑不变，继续使用默认连接 `app.db`。

## 4. 测试要求

- 配置/生成器：`[databases.<name>]` 多连接、`read_dsn_envs`、`default` 规则（唯一/单连接自动/多连接无默认）、非法名称/保留名/空表/同时含 `[database]` 与 `[databases]`/非法 read env/重复 read env/未知字段、`site.json` 输出 `databases` 且无 DSN、旧 `[database]` 解析为 `default` 默认连接、旧 `site.json` 的 `database` 字段运行时兼容、registry/watcher 在 `databases` 变化时重建并关闭旧池。
- 连接管理（SQLite 多文件真实集成）：多个命名连接独立读写不同数据库文件、操作互不影响、缺某个连接 env 时仅该连接报错而其他连接/静态路由正常、每个连接独立连接池/延迟打开/Stop 关闭全部池。
- 读写分离（SQLite 多文件模拟）：轮询只读（顺序确定）、某个只读失败尝试下一个、全部只读失败回退主库并记录 WARN（日志不含 SQL 参数）、主库失败返回主库错误、无只读时读走主库、`raw` 走只读、`exec`/`create/update/delete`/`transaction` 走主库、事务内读也走主库、`read` 句柄写操作拒绝且无 `exec`/`transaction`、`write` 句柄读强制主库、context 超时取消不继续重试。
- JS API：`app.db` 可调用对象与属性/方法兼容、`app.db("name")` 与 `app.db.name` 同一连接对象、无默认时调用/代理报错、单连接自动默认、`typeof app.db === "undefined"`（未配置）、多连接并发/共享 Promise 上下文保持、事务跨连接嵌套拒绝。
- Xinfu：迁移到 `[databases.main]` 后联系表单写入/清理/隐私文案/db 测试全部回归通过；旧 `[database]` 兼容测试保留；生成产物 `dist/sites/guizhouxinfu` 含新 `databases` 配置。
- 文档/构建：版本 `1.6.0`，`build.ps1` 默认版本更新；README 更新多连接/读写分离配置、JS API、测试与部署验证记录；部署 ECS 验证线上；最终审查及合并 `main`/推送。

## 5. 交付

- 版本 `1.6.0`，构建三平台二进制与站点产物，更新 README。
- 部署 ECS：替换二进制与站点包，保留 `LEGACY_DB_DSN`/`data/`/`config.toml`/SSL；验证 `/api/healthz` 1.6.0、页面/404/sitemap/robots/静态安全/文案、线上联系表单写入 SQLite、ALB 证书不变；更新 README 线上验证记录并提交推送 `main`。
