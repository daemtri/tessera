# JS 数据库运行时（完整 app.db）设计

**状态：** 设计已确认
**日期：** 2026-12-29
**前置设计：** `2026-12-28-rust-rewrite-phase1-core-host-design.md`、`2026-12-29-js-builtin-modules-design.md`
**范围：** 阶段 2 剩余的完整 `app.db`：SQLite/MySQL/PostgreSQL、连接池、完整查询/事务 API、命名连接与读写分离

---

## 1. 目标与非目标

### 1.1 目标

- 将现有同步 Turso 最小 `app.db` 升级为真正异步的完整数据库能力，接入站点单线程事件循环。
- 默认连接保持现有 `app.db.table/raw/exec/transaction` 用法兼容；命名连接与读写访问采用新的显式工厂 API：`app.db.connection(name?, { mode })`。
- 支持 SQLite（Turso）、MySQL（sqlx）、PostgreSQL（sqlx）三种驱动；按连接配置连接池 `max_open_conns`/`max_idle_conns`/`conn_max_lifetime`/`conn_max_idle_time`。
- 实现完整链式查询、`raw`/`exec`、事务、命名连接、只读连接轮询/回退主库、`auto`/`read`/`write` 模式。
- 操作绑定站点事件循环的取消令牌与截止时间；超时/关闭/热重载不泄漏连接、不继续提交事务、不执行迟到 JS 回调。
- 错误与日志不泄漏 DSN、SQL、参数值、行内容或原始驱动错误。

### 1.2 非目标

- 不修改 `tessera-wasm`、WASI 能力或 Wasm 站点配置；Wasm 站点没有 `app.db`，仍通过标准 WASI 网络/文件系统接口自行访问外部系统。
- 不引入环境变量读取；DSN 继续来自 `site.toml` 的 `[databases.<name>]` 配置，不写入 `app.settings` 或 JS。
- 本轮不连接真实 MySQL/PostgreSQL 服务器验证；SQLite 跑真实集成测试，MySQL/PostgreSQL 覆盖依赖编译、驱动适配单元测试与 SQL/类型/错误映射测试，真实库联调后续安排。
- 不实现 ORM 模型/hooks/关联加载/AutoMigrate、数据库管理后台、查询缓存或读写分离一致性等待。
- 不改变 Xinfu 现有联系表单逻辑、隐私文案或生产配置格式；现有 `app.db.exec`/`table(...).create`/`.where(...).delete` 调用保持可用。

---

## 2. 配置与 Host 集成

### 2.1 配置模型

- 复用 `tessera-config` 已解析校验的 `BTreeMap<String, DatabaseConfig>`：
  - `driver`：`sqlite` | `mysql` | `postgres`
  - `dsn`：主库/写库 DSN
  - `read_dsns`：只读 DSN 列表（可为空）
  - `default`：是否为默认连接
  - `max_open_conns`、`max_idle_conns`、`conn_max_lifetime`、`conn_max_idle_time`
- `JsDatabaseConfig` 扩展为单个命名连接的完整运行时配置（包含以上全部字段及 `name`）；`JsConfig.database: Option<JsDatabaseConfig>` 改为 `JsConfig.databases: BTreeMap<String, JsDatabaseConfig>`。
- `tessera-host` 的 `spawn_slot_runtime` 将站点全部 `[databases.<name>]` 映射传入 JS runtime，不再只取默认连接。
- 未配置任何数据库时 `app.db` 保持 `undefined`。
- `DatabaseConfig` 与 `JsDatabaseConfig` 的 `Debug` 脱敏：不输出 `dsn`/`read_dsns`。DSN 不出现在 JS、`app.settings`、日志或错误中。
- 热重载/配置变更重建 JS runtime 时使用新数据库配置；成功热重载后新请求使用新 runtime/新连接池，旧 runtime 仅为在途请求保留，最后引用释放后关闭其连接池；失败热重载保留旧配置与旧 runtime。

### 2.2 惰性初始化

- 站点加载/运行时创建不连接数据库、不建立连接池：不执行网络 I/O，不影响静态页面和其他路由。
- 首次针对某命名连接/池的数据库操作才惰性初始化连接池并建连；初始化失败不缓存失败结果，后续操作可重试。
- 单个命名连接、单个只读连接或单个池失败只影响使用它的操作，不影响站点加载、其他连接或静态页面。

---

## 3. 架构与模块边界

方案：数据库层放在 `crates/tessera-js/src/db/` 内，不新增 crate；与 Wasm 无关。

```text
crates/tessera-js/src/db/
├── mod.rs        # DatabaseManager、命名连接注册、操作调度、事务 actor、安全错误类型
├── pool.rs       # 轻量连接池：max_open/max_idle/lifetime/idle timeout、可取消获取、丢弃策略
├── sqlite.rs     # Turso 驱动、SQLite DSN/pragma、连接池、事务
├── mysql.rs      # sqlx MySQL 连接/事务适配
├── postgres.rs   # sqlx PostgreSQL 连接/事务适配
├── query.rs      # 查询构建 AST、标识符引用、占位符生成/校验、行与值转换
└── bridge.rs     # Boa native 函数、DB pending Promise 注册与事件桥接
```

- 移除当前 `module.rs` 中的同步 Turso 最小实现与 `HostState.db_runtime`/`block_on` 路径。
- `db` 模块不依赖 Boa 的 JS 对象构造（只在 `bridge.rs` 与 JS/prelude 交互），驱动/池/查询逻辑可用纯 Rust 单元测试覆盖。
- 复用 `tessera-js` 进程内共享 Tokio 运行时（与 HTTP 异步任务共用）及现有 operation 取消令牌/截止时间/当前操作归属机制。

### 3.1 异步事件桥接

- 新增 `WorkerEvent::DbComplete(DbCompletion)`：包含 `op_id`、`request_id` 与安全结果/错误。
- JS 侧每个终端/事务命令创建 pending Promise，按 `request_id` 保存 resolve/reject；Rust 验证并提交任务到共享 Tokio 运行时，任务完成后通过事件通道回传。
- worker 收到完成事件后：
  - 检查操作仍活动、pending 请求 id 仍属于该操作、未超过截止时间；否则直接丢弃迟到结果。
  - 在 JS 上下文 resolve/reject 对应 Promise，随后排空微任务并推进操作；沿用现有单事件处理与 Promise 续体操作归属机制。
- 操作总时限仍为 `runtime_timeout`：到期返回 504（请求）或记录定时任务超时，取消在途 DB 任务/事务并释放名额；后续定时任务继续调度。
- 数据库操作等待期间不阻塞同一站点其他请求/定时器。
- 每站点最多 64 个在途数据库请求（含查询/执行与事务 begin/commit/rollback 命令）；满额时新调用返回 rejected Promise `too many concurrent database operations`，不排队。
- 单次操作结果序列化后不超过 16 MiB，超出 reject `database result exceeds limit`。

### 3.2 事务 actor

- 事务由独立 Tokio task 持有主库连接与事务对象；worker 通过命令通道向该 task 串行发送绑定该事务的操作命令。
- `Begin`/`Commit`/`Rollback` 与事务内 `raw`/`exec`/table 终端均为命令；task 在同一主库连接上执行，保证事务期间连接不离开该 task。
- JS prelude 负责 Promise 链编排：begin → 调用回调（传入 `tx` 句柄）→ 回调 resolve 后 commit 并以回调结果 resolve；回调抛错/reject 时 rollback 并原样 reject 回调错误；commit/rollback 自身失败返回安全错误。
- 同一操作内再次调用任意连接的 `transaction` 立即返回 rejected Promise `nested transactions are not supported`；不同请求可并发持有各自事务。
- 操作超时/放弃、连接关闭或 `shutdown` 时：关闭事务命令通道、取消 task；事务回滚（尽力）且连接直接销毁不归还池；不会继续提交。
- 事务中所有操作（包括 `find/first/count/pluck/raw`）始终走主库事务连接，不经过只读池。

### 3.3 生命周期

- 每个 JS runtime 独占 `DatabaseManager`；连接池随 runtime 创建/释放。
- 成功热重载：新请求走新 runtime；旧 runtime 仅保留给在途请求完成（其定时器已停止），最后引用释放后取消剩余悬空任务、关闭连接池；失败热重载保留旧 runtime。
- 显式 `shutdown`：立即取消所有在途 DB 操作与活动事务、释放名额、丢弃 pending Promise/迟到结果并退出 worker；连接池随 engine 释放关闭。

---

## 4. JS API

### 4.1 `app.db` 对象

- 未配置任何数据库：`app.db === undefined`。
- 配置任意数据库：`app.db` 为冻结对象，包含：
  - `connection(name?, options?)` 工厂；
  - 默认连接快捷方法 `table(name)`、`raw(sql, ...args)`、`exec(sql, ...args)`、`transaction(callback)`（等价于默认连接 `auto` 句柄）。
- 默认连接快捷方法在无默认连接时同步抛 `default database connection is not configured`。
- 现有默认连接兼容用法 `app.db.exec`、`app.db.table(...).create`、`.where(...).delete` 保持可用；终端返回值升级为下表规定对象（旧代码忽略返回值不受影响）。

### 4.2 `app.db.connection(name?, options?)`

- `name`：省略/`undefined`/`null` 取默认连接；字符串按名称匹配；其他类型抛 `TypeError`。
- `options`：省略/`undefined`/`null` 视为 `{}`；必须是普通对象，仅允许字段 `mode`：
  - `"auto"`（默认）：读终端与 `raw` 走只读路由，写终端/`exec`/`transaction` 走主库。
  - `"read"`：读终端与 `raw` 走只读路由；写终端/`exec` 返回 rejected Promise `read-only connection does not support write operations`；`transaction` 返回 rejected Promise `transaction is not supported on read-only connection`。
  - `"write"`：所有操作（含读终端/`raw`/`transaction`）强制走主库。
- 无默认连接却省略名称、或名称不存在：同步抛 `default database connection is not configured` / `database connection not found`。
- 未知 option 字段或非法 `mode` 抛 `TypeError`。
- 返回冻结连接句柄，包含只读 `name`、`mode` 和 `table`/`raw`/`exec`/`transaction` 方法；同 `(name, mode)` 在 runtime 内缓存并返回同一句柄对象。

### 4.3 查询构建器

`handle.table(name)` 返回不可变查询构建器（每次链式调用返回新构建器，原对象不变）：

- `table(name)`：`name` 必须是合法标识符（`[A-Za-z_][A-Za-z0-9_]*`，可带一个 `schema.` 前缀）；非法同步抛 `Error`。
- `where(clause, ...args)` 或 `where(object)`：
  - 字符串形式：`clause` 非空，否则抛 `Error`；占位符使用驱动原生风格：
    - SQLite/MySQL：`?`；该次调用的 `?` 数量必须等于 `args.length`。
    - PostgreSQL：该次调用使用 `$1..$n` 连续编号且 `n == args.length`；构建器合并多个 `where` 或与 `update` 的 SET 参数拼接时自动按偏移重新编号。
    - 占位符扫描跳过字符串字面量、引用标识符与 SQL 注释。
    - 参数个数/占位符不匹配、非法参数类型同步抛 `TypeError`/`Error`。
  - 对象形式：`{ column: value }` 生成按列等值条件；`null` 生成 `IS NULL`；空对象忽略；列名必须合法标识符；值必须是标量（`null`、布尔、有限数字、字符串），否则同步抛 `TypeError`/`Error`。
  - 多次 `where` 以 AND 累积；字符串与对象形式可混用。
- `select(...columns)`：字符串参数，可多个或单个逗号分隔；只允许合法列标识符、`*`、`table.*`；调用替换之前的选择；未设置时为 `*`；非法同步抛 `Error`。
- `order(expr)`：非空 SQL 排序片段（如 `"created_at desc"`），按调用顺序累积；非法类型/空串抛 `TypeError`/`Error`。
- `limit(n)` / `offset(n)`：非负有限整数，替换之前值；非法抛 `TypeError`。
- 标识符按驱动引用：SQLite/PostgreSQL 双引号，MySQL 反引号；`where`/`order` 原始 SQL 片段由站点负责，用户输入必须通过参数传入。

**终端方法**（均返回 Promise；除显式同步抛出的工厂/构建器校验外，所有校验/运行错误都以安全 `Error` reject，支持 `.catch`）：

| 方法 | 语义 | 结果 |
| --- | --- | --- |
| `find()` | 按 select/where/order/limit/offset 查询 | `Promise<Array<Object>>`，空结果 `[]` |
| `first()` | 查询首行；未设置 limit 时追加 `LIMIT 1` | `Promise<Object|null>` |
| `count()` | `COUNT(*)`；只应用 where，忽略 select/order/limit/offset | `Promise<number>` |
| `pluck(column)` | 只取一列；列名必须合法；应用 where/order/limit/offset | `Promise<Array<scalar>>` |
| `create(rowOrRows)` | 单个非空对象执行一条 INSERT；非空对象数组在主库事务中逐条 INSERT，全成或全滚 | `Promise<{ rowsAffected: number }>` |
| `update(values)` | `values` 非空对象；必须已设置至少一个 where 条件，否则 reject `update requires a where condition` | `Promise<{ rowsAffected: number }>` |
| `delete()` | 必须已设置至少一个 where 条件，否则 reject `delete requires a where condition` | `Promise<{ rowsAffected: number }>` |

### 4.4 连接级终端

- `raw(sql, ...args)` → `Promise<Array<Object>>`：原样执行原生占位符的 SQL 行查询，返回行对象数组；空结果 `[]`。
- `exec(sql, ...args)` → `Promise<{ rowsAffected: number }>`：执行单条 DDL/DML/写 SQL（原生占位符）；多语句脚本分成多次调用。
- `raw`/`exec` 的 SQL 必须是字符串且非空；`args` 仅支持标量参数；类型/空 SQL/参数校验失败 reject Promise。
- 加载阶段调用任何数据库终端/事务方法：返回 rejected Promise `database is only available after load`（保持 `.then(..., reject)` 行为，不导致站点加载失败）。

### 4.5 事务

`handle.transaction(callback)` → `Promise<any>`：

- `callback` 必须为函数，否则 reject `TypeError`；`read` 模式 reject `transaction is not supported on read-only connection`。
- 回调接收冻结 `tx` 对象，提供 `table`、`raw`、`exec`（无 `transaction`），全部绑定主库事务连接；`tx.table` 的读写终端、`raw`、`exec` 均在事务内执行。
- 回调返回值（同步值或 Promise 结果）作为外层 Promise resolve 值；回调抛错/reject 时回滚并原样 reject 该错误；commit/rollback 自身失败 reject 安全 `Error`。
- 同一操作内已处于事务时再次调用任意连接 `transaction` 返回 rejected Promise `nested transactions are not supported`。
- 事务结束（commit/rollback/取消）后继续调用旧 `tx` 方法返回 rejected Promise `transaction is no longer active`。
- 回调可同步或 async；事务操作等待期间不阻塞同一站点普通请求。

---

## 5. 驱动、SQL 与数据转换

### 5.1 占位符与 SQL 生成

- `raw`/`exec` 的 SQL 原样传给驱动，不重写占位符：
  - SQLite：Turso 使用 `?`。
  - MySQL：sqlx 使用 `?`。
  - PostgreSQL：sqlx 使用 `$1`、`$2`…。
- 查询构建器自动生成 SQL 时使用驱动对应占位符：
  - 对象 `where`、`create` 列值、`update` 的 SET 值自动编号/生成 `?` 或 `$n`。
  - PostgreSQL `where` 字符串子句按该调用内 `$1..$n` 校验并偏移重编号；`update` 中 where 的编号在 SET 参数之后偏移。
  - `limit`/`offset` 以非负整数文本写入，不通过参数绑定。
- 参数值支持：`null`、布尔、有限数字（整数/浮点）、字符串。SQLite 布尔绑定为整数 0/1；其他驱动按驱动布尔类型绑定；`NaN`/无穷、数组、对象、函数、symbol、bigint、undefined 等 reject 安全 `TypeError`/`Error`。
- 结果行转换：
  - `NULL` → `null`
  - 布尔 → `boolean`
  - 整数：在 JS 安全整数范围（±(2^53−1)）内 → `number`；超出 → 十进制字符串
  - 浮点 → `number`；非有限值 → `null`
  - decimal/numeric → 十进制字符串
  - 文本/字符 → 字符串
  - 二进制/bytes/BLOB → UTF-8 替换解码字符串
  - 日期/时间/时间戳 → ISO-8601 字符串
  - JSON/JSONB → 解析后的 JSON 值
  - 其他不支持类型 → reject `unsupported database value`
- 行对象为普通对象；列名通过安全自有属性写入，不触发原型 setter，`__proto__` 等列名作为普通自有键处理。
- `count()` 的计数结果统一为 JS number（在安全整数范围内）。

### 5.2 连接池

- 每种驱动均使用统一轻量连接池语义：
  - `max_open_conns`：单池最大连接数；获取连接通过可取消信号量等待，受当前操作截止时间约束。
  - `max_idle_conns`：空闲队列上限；归还时若空闲已满直接关闭多余连接。
  - `conn_max_lifetime`：连接自创建后的最大存活时间；过期不复用。
  - `conn_max_idle_time`：连接自归还空闲队列后的最大空闲时间；过期不复用。
- 每次获取连接时丢弃已关闭/已过期连接；操作成功完成才归还空闲队列；操作出错、超时、取消或 future 被丢弃时直接销毁连接（`Drop` 默认丢弃而非归还），避免协议/事务状态污染。
- 连接池初始化/建连失败不缓存失败池，后续操作可重试；单个池的配置/连接错误不影响其他连接。
- SQLite 使用 Turso `Database`/`Connection`：
  - `dsn` 支持可选 `file:` 前缀与本地路径；支持查询参数 `mode=ro` 和重复 `_pragma=<name>(<value>)`（至少支持 `busy_timeout(...)`、`journal_mode(WAL)`）；支持生产 DSN `file:/path.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`。
  - 每个新连接建立后按顺序应用 pragma；未知/非法参数/非法 pragma 返回安全错误 `invalid database configuration`。
  - 只读池连接启用只读：`mode=ro` 打开并使用 `PRAGMA query_only = ON`；设置失败视为该只读连接不可用。
  - SQLite DSN 路径 `:memory:` 等本地特殊路径按 Turso 支持处理；每个池独立持有 Turso `Database` 与连接。
- MySQL/PostgreSQL 使用 sqlx 单连接 API（`MySqlConnection`/`PgConnection`）纳入同一连接池：
  - 使用 sqlx 的 rustls TLS 支持（DSN 中的 TLS 参数由 sqlx 解析）；不启用 sqlx 默认的 migrations/macros/sqlite 等无关特性。
  - 只读池连接建立后设置会话只读（MySQL `SET SESSION TRANSACTION READ ONLY`；PostgreSQL `SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`）；设置失败视为该只读连接不可用。
  - 本仓库本轮不启动真实 MySQL/PostgreSQL 服务；驱动适配、SQL 生成、占位符校验、参数/行类型转换、错误映射用单元测试覆盖，真实库联调后续单独进行。

### 5.3 读写分离

- 每个命名连接维护写池（`dsn`）与按 `read_dsns` 顺序排列的只读池列表；每个只读池独立惰性初始化。
- 只读路由（`auto`/`read` 模式的 `find/first/count/pluck/raw`，事务外）：
  - 无 `read_dsns`：直接使用写池。
  - 有 `read_dsns`：使用连接级原子 round-robin 起点，按循环顺序逐个尝试只读池；某只读池建连或查询失败时尝试下一个。
  - 取消/操作超时立即停止尝试，不再继续。
  - 所有只读尝试失败：记录安全 WARN（site、连接名、驱动、错误分类；不含 DSN/SQL/参数/行值/原始驱动文本），然后回退写池执行同一读操作；写池失败则 reject 安全错误。
  - 只读成功即返回结果（空结果也算成功），不再回退。
- 写操作（`create`/`update`/`delete`/`exec`/`transaction`）以及 `write` 模式全部走写池；事务内所有操作走该事务的主库连接。
- `read` 模式只限制写操作，不禁止读操作在只读全部失败时回退主库。

---

## 6. 超时、取消、错误与日志

### 6.1 超时与取消

- 数据库请求/事务命令使用所属 operation 的取消令牌与截止时间；等待连接池、建连、查询/执行、begin/commit/rollback 都可通过取消信号中止。
- 操作超时：请求返回 504、定时任务记录超时并继续调度；取消该操作全部在途 DB 任务（包括事务 actor），丢弃迟到完成事件，不执行已结束操作的 JS 回调。
- 显式 `shutdown` 抢占式清理：不启动新 DB/事务操作，不再执行旧 JS 回调；取消所有操作令牌/活动事务并丢弃 pending 请求；连接池随 runtime 释放关闭。
- 取消/出错的连接直接销毁，不归还池；事务被中止时不提交，优先回滚/丢弃连接。

### 6.2 安全错误

错误信息为固定安全摘要，不含 DSN、用户名、密码、SQL 文本、参数值、行内容或原始驱动错误：

- `default database connection is not configured`
- `database connection not found`
- `database is only available after load`
- `read-only connection does not support write operations`
- `transaction is not supported on read-only connection`
- `nested transactions are not supported`
- `transaction is no longer active`
- `update requires a where condition`
- `delete requires a where condition`
- `database connection failed`
- `database operation failed`
- `database constraint violation`
- `database operation is no longer active`
- `too many concurrent database operations`
- `database result exceeds limit`
- `unsupported database value`
- `invalid database configuration`

- 参数/选项类型/结构错误使用 `TypeError`；连接/标识符/SQL/约束/运行时错误使用 `Error`；工厂/构建器链式校验同步抛出，终端/事务命令一律返回 Promise 并 reject。
- 驱动错误分类仅用于安全错误与 WARN 日志分类（如连接失败、约束冲突、只读、其他）；不记录原始驱动错误文本、SQL、参数或 DSN。

### 6.3 日志与 Limits

- 数据库日志仅允许：只读全部失败回退主库的 WARN（site、connection、driver、安全错误分类），以及未捕获错误经现有处理器错误路径记录的安全摘要。
- 不在日志中记录 SQL、参数、行数据、DSN、结果内容或请求体。
- 资源限制：每站点最多 64 个在途数据库请求；单次操作结果序列化后 ≤16 MiB；操作总时长受 `runtime_timeout` 约束；连接数受各池配置约束。
- 数据库模块不提供动态 SQL 标识符拼接之外的额外权限；站点代码属于受信配置，但表名/列名/pluck 列必须通过标识符校验，参数通过绑定传入，错误不泄漏敏感配置。

---

## 7. 测试与验收

### 7.1 单元测试（无外部服务）

- `query.rs`：
  - 三种驱动的标识符引用（含 schema 前缀、MySQL 反引号、`select *`/`table.*`）、占位符生成、对象 where、`null` → `IS NULL`、limit/offset、update/delete/create SQL、多 where 累积。
  - PostgreSQL where `$1..$n` 校验与偏移重编号、`update` SET 参数后偏移；SQLite/MySQL `?` 数量校验；字符串/引用标识符/注释中的 `?` 与 `$` 不误计数。
  - 非法标识符、空 clause、占位符不匹配、非标量/非有限参数、update/delete 缺 where、空 create 行拒绝。
  - 行值转换（整数安全范围/大整数字符串、decimal、float 非有限、bytes 替换解码、日期时间、JSON、不支持类型、`__proto__` 列名安全写入）。
- 连接池单元测试（SQLite 真实本地连接）：
  - max_open/max_idle 限制、空闲超时/生命周期过期不复用、获取取消、操作失败/取消连接不复用。
- SQLite DSN：
  - `file:` 前缀、`mode=ro`、多个 `_pragma`（busy_timeout/journal_mode）、未知/非法参数报安全错误；只读池 `PRAGMA query_only = ON` 生效。
- 安全错误映射/配置 Debug 脱敏：不含 DSN/SQL/参数/行内容。
- MySQL/PostgreSQL 驱动适配单元测试：SQL 占位符原样传递、只读会话 SQL、类型转换/错误分类（不需要真实服务器）。

### 7.2 SQLite 真实集成测试

- 兼容与完整 API：
  - 现有 `exec`/`table.create`/`where.delete` 流程回归；新增 `select/order/limit/offset/find/first/count/pluck/raw/update/where object/where null`、`rowsAffected` 返回值。
  - 多行 `create` 原子性（重复主键导致整体回滚）；无 where 的 `update`/`delete` reject；加载阶段 `.then` reject 且不建库；错误不泄漏路径/SQL/参数。
- 多命名连接与句柄：
  - 两个 SQLite 文件独立读写、默认连接规则、多连接无默认时 `connection("a")` 可用而默认快捷方式报错；未配置时 `app.db` 为 `undefined`。
  - `connection(name, {mode})` 缓存/冻结/`name`/`mode`；`auto`/`read`/`write` 模式行为；`read` 写终端/`exec`/`transaction` reject；`write` 读也走主库。
- 读写分离：
  - 用三个 SQLite 文件（主 + 两个只读副本）验证 round-robin 顺序；一个只读 DSN 无效时尝试下一个；全部只读无效/失败时回退主库并记录安全 WARN（日志不含 DSN/SQL/参数）；写操作/事务始终主库；`read` 句柄读仍可回退主库；取消/超时停止重试。
- 事务：
  - 同步/async 回调 commit、返回值传递、抛错/reject 回滚并保留回调错误；commit/rollback 失败安全错误；嵌套事务 reject；旧 tx 失效；不同请求并发事务互不干扰；事务内读走主库；超时/shutdown 回滚并销毁连接；多行 create 失败回滚。
- 事件循环与生命周期：
  - 数据库等待期间（SQLite 锁等待或事务挂起）普通请求与定时器继续推进；操作超时 504/定时任务超时后继续调度；迟到 DB 结果不执行 JS 回调；每站点 64 并发上限；结果超 16 MiB reject；`shutdown` 取消在途 DB/事务。
- Host 集成测试：
  - `site.toml` 多命名连接与全部池字段传入 JS runtime；热重载切换数据库配置时新请求用新库、旧在途事务/操作优雅完成，失败重载保留旧 runtime；显式 `host.shutdown()` 取消挂起 DB 操作并返回安全不可用响应。

### 7.3 文档与质量门槛

- README 增加完整 `app.db` 文档：默认连接兼容、`app.db.connection(name?, {mode})`、查询构建器/终端、`raw`/`exec`、事务、三驱动占位符与类型、SQLite DSN/pragma、连接池配置、读写分离/回退、安全错误与限制；删除“完整 `app.db`/MySQL/PostgreSQL 尚未提供”描述，标注真实 MySQL/PostgreSQL 联调待后续安排。
- `cargo test --workspace`、`cargo check --workspace --all-targets` 通过；Xinfu 联系表单相关测试回归通过。
- 现有 Wasm 测试与行为保持不变。
