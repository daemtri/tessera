# Wasm 数据库访问（tessera:database）设计

**状态：** 设计已确认
**日期：** 2026-12-29
**前置设计：**
- `2026-12-28-rust-rewrite-phase1-core-host-design.md`
- `2026-12-29-js-database-runtime-design.md`
- `2026-12-29-wasm-wasi-keyvalue-design.md`

**范围：** 将 JS 站点现有的数据库运行时抽成公共 crate `tessera-db`，为 Wasm Component 站点提供自定义 WIT 接口 `tessera:database@0.1.0`，支持 SQLite、MySQL、PostgreSQL 的连接、SQL 查询/执行与事务。

---

## 1. 目标与非目标

### 1.1 目标

- 新增公共数据库 crate `crates/tessera-db`，承载现有 SQLite（Turso）、MySQL（sqlx）、PostgreSQL（sqlx）驱动、连接池、查询渲染、值转换、错误分类、事务与取消逻辑。
- `tessera-js` 与 `tessera-wasm` 共用 `tessera-db`；JS 站点现有 `app.db` API、行为、错误信息、并发/超时/事务语义与热重载行为保持不变。
- Wasm 站点复用 `site.toml` 已有的 `[databases.<name>]` 配置，不修改配置格式；DSN 只存在于宿主内部。
- 通过 `wasmtime::component::bindgen!` 在 `tessera-wasm` 中实现并链接 `tessera:database@0.1.0` WIT 接口，guest 使用 `wit-bindgen` 生成的绑定调用。
- Wasm 侧提供 SQL 级查询/执行、默认/命名连接、`auto`/`read`/`write` 模式与事务；参数与结果使用强类型 WIT 值。
- 保持现有 Wasm WASI 能力、资源限制（`runtime_timeout`/epoch/fuel/内存/请求响应限制）、stdio 捕获、安全隔离与测试兼容。

### 1.2 非目标

- 不向 Wasm guest 暴露 JS 的链式 `table` 查询构建器（find/first/count/pluck/create/update/delete）；Wasm 接口为 SQL + 事务级。
- 不新增独立的 guest 辅助 crate；guest 直接使用 `wit-bindgen` 生成的绑定。
- 不新增 `site.toml` 字段、环境变量配置或数据库外部服务。
- 不支持跨站点数据库共享或跨站点访问其他站点配置的数据库；每个站点实例仅使用自己的 `[databases]`。
- 不实现 `wasi:sql` 标准提案接口；`tessera:database` 为项目自定义 WIT。
- 不新增真实 MySQL/PostgreSQL 联调基础设施；沿用当前项目“SQLite 真实集成测试、MySQL/PostgreSQL 编译与单元测试”的测试边界。
- 不改变现有 JS 数据库的错误文案、连接池配置校验或 DSN 约束。

---

## 2. 架构与公共 crate

### 2.1 `tessera-db` 边界

- 将 `crates/tessera-js/src/db/` 下的以下职责迁入 `crates/tessera-db`：
  - 驱动实现：`sqlite.rs`（Turso）、`mysql.rs`、`postgres.rs`、`sqlx_common.rs`
  - 基础设施：`pool.rs`、`query.rs`、`value.rs`、`error.rs`
  - 管理器与事务：`DatabaseManager`、事务 actor/句柄、连接选择、读写分离、结果大小检查
- `tessera-db` 不依赖 Boa、`tessera-js`、worker 事件模型或 HTTP 运行时。
- 公共配置类型：
  - `tessera-db` 定义运行时 `DatabaseConfig`（包含 `name`、`driver`、`dsn`、`read_dsns`、`default`、连接池参数），`Debug` 必须脱敏 `dsn`/`read_dsns`。
  - `tessera-config::DatabaseConfig` 保持配置解析与校验职责；`tessera-host` 在构造 JS 与 Wasm runtime 配置时映射为公共 `DatabaseConfig`。
  - `tessera-js` 保留 `JsDatabaseConfig` 对外名称（可重导出/别名到公共类型），使现有 `JsConfig` 构造与测试无需改动语义。
- 异步接口：
  - `DatabaseManager` 构造时接收站点 id、`DatabaseConfig` 映射和调用方的 `tokio::runtime::Handle`，不自行创建全局运行时。
  - 对外提供异步的查询、执行和事务操作；JS 侧在现有共享 runtime 上驱动并转换为 `WorkerEvent::DbComplete`，Wasm 侧在 worker 的 Tokio runtime 上直接 await。
  - 事务句柄提供异步查询/执行/提交/回滚；事务资源 drop 或取消时触发回滚并释放连接。
  - 内部继续沿用现有驱动结果到 `serde_json::Value` 的转换与限制检查，保持 JS 语义；Wasm WIT 适配层负责映射为强类型 WIT 值。
- 现有数据库单元测试随实现迁移到 `tessera-db`；`tessera-js` 的 `js_db.rs`、`js_db_named.rs`、`js_db_rw.rs` 等集成测试保持不变并通过。

### 2.2 JS 适配层

- `tessera-js` 只保留 `app.db` 的 Boa 桥接、Promise 完成事件和 JS 查询构建器到内部操作的转换。
- 现有 JS `HostState` 的在途操作计数、`runtime_timeout` 取消令牌、事务归属检查、热重载与关闭流程保持现有规则。
- JS 侧未来仍可使用共享 crate 提供的底层查询执行/事务能力，但 JS 专有的 `DbOperationSpec` 渲染与 `app.db` 动态 API 不进入 `tessera-wasm`。

### 2.3 Wasm 集成与配置

- `tessera-wasm::WasmConfig` 增加数据库配置字段（`BTreeMap<String, DatabaseConfig>`）。
- `tessera-host` 为 Wasm 站点传入 `loaded.config.databases` 的映射；`[databases]` 为空时仍链接 `tessera:database`，`open` 返回 `no-default-connection` 或 `not-found`。
- 站点 worker 在创建 Tokio current-thread runtime 后构造一个 `Arc<DatabaseManager>`，所有组件实例（包括 trap/超时/失败后的重建实例）共享该 manager 及惰性创建的连接池；连接池参数与 JS 一致。
- `HostState`/WIT 视图持有 `Arc<DatabaseManager>` 与共享 `ResourceTable`；`connection`、`transaction` 资源存入 `ResourceTable`。
- 组件 trap/超时/请求失败或其他原因销毁实例时，`ResourceTable` 丢弃资源，未提交事务自动回滚；worker 退出时管理器丢弃连接池。
- 不修改现有 `wasi:http`/`wasi:sockets`/`wasi:filesystem`/`wasi:config`/`wasi:keyvalue` 链接与行为。

---

## 3. WIT 接口

WIT 包为 `tessera:database@0.1.0`，接口 `database`，唯一来源放在 `crates/tessera-wasm/wit/`，测试 guest fixture 复制同一份 WIT 依赖。

```wit
package tessera:database@0.1.0;

interface database {
  enum mode { auto, read, write }

  variant value {
    null,
    boolean(bool),
    integer(s64),
    float(f64),
    text(string),
    json(string),      // JSON/JSONB 列中的数组/对象，值为紧凑 JSON 文本
  }

  record column {
    name: string,
    value: value,
  }

  type row = list<column>;

  variant error {
    invalid-argument,
    not-found,
    no-default-connection,
    read-only-connection,
    read-only-transaction,
    nested-transaction,
    transaction-closed,
    invalid-config,
    connection-failed,
    operation-failed,
    constraint-violation,
    too-many-requests,
    result-too-large,
    unsupported-value,
    canceled,
  }

  resource connection {
    query: func(sql: string, params: list<value>) -> result<list<row>, error>;
    exec: func(sql: string, params: list<value>) -> result<u64, error>;
    begin-transaction: func() -> result<transaction, error>;
  }

  resource transaction {
    query: func(sql: string, params: list<value>) -> result<list<row>, error>;
    exec: func(sql: string, params: list<value>) -> result<u64, error>;
    commit: func() -> result<(), error>;
    rollback: func() -> result<(), error>;
  }

  open: func(name: option<string>, mode: mode) -> result<connection, error>;
}
```

宿主侧 WIT world 通过 `wasmtime::component::bindgen!` 生成 host trait；测试 guest 通过 `wit_bindgen::generate!` 生成客户端绑定。

### 3.1 行为约定

- `open(name, mode)`：
  - `name = None`（`option::none`）打开默认连接；没有默认连接时返回 `no-default-connection`。
  - `name = Some("x")` 打开命名连接；名称不存在时返回 `not-found`。
  - 打开成功后返回 `connection` 资源，后续操作受该资源固定的 `mode` 约束。
- `query`：
  - 对应 JS 的 `raw` 读路径。
  - `auto` 模式在配置了 `read_dsns` 时轮询读连接池，读失败回退主库；`write` 模式强制主库；`read` 模式只允许读操作。
- `exec`：
  - 对应写/DDL 路径。
  - `auto`/`write` 模式使用主库；`read` 模式返回 `read-only-connection`。
  - 返回受影响行数。
- 事务：
  - 每个 `connection` 同时最多一个活动事务；重复 `begin-transaction` 返回 `nested-transaction`。
  - `read` 模式连接调用 `begin-transaction` 返回 `read-only-transaction`。
  - 事务内 `query`/`exec` 固定走主库（不受读副本路由影响）。
  - `commit`/`rollback` 成功后事务关闭；关闭后的任何事务操作（包括再次 commit/rollback）返回 `transaction-closed`。
  - 事务资源被 guest drop 或实例销毁时自动回滚；显式 `rollback` 后 drop 为无操作。
  - 事务操作受请求级超时/取消约束；取消或提交/回滚失败时事务关闭并丢弃连接。
- 资源使用约定：连接资源可跨请求复用，但组件实例重建后资源表重置，guest 需重新 `open`；底层连接池由 worker 管理器复用。`connection` 资源 drop 不关闭共享连接池。

### 3.2 值模型与类型映射

- 参数接受 `null`、`boolean`、`integer`、`float`、`text`。
  - `integer` 为完整 `s64`；`float` 必须为有限值。
  - `json` 参数与非有限浮点参数返回 `unsupported-value`。
  - 不支持 BLOB 参数（与当前 JS `app.db` 参数支持一致）。
- 查询结果沿用现有 JS 类型转换规则：
  - SQL NULL → `null`；布尔 → `boolean`；
  - 安全整数范围内的整数 → `integer`；超出 JS 安全范围的大整数、decimal/numeric、日期/时间/时间戳、BLOB（UTF-8 lossy 文本）→ `text`；
  - 非有限浮点（驱动层已转 NULL）→ `null`，有限浮点 → `float`；
  - 文本 → `text`；JSON/JSONB 列的数组或对象 → `json`（紧凑 JSON 文本）；JSON 标量按对应标量类型映射。
- 查询结果行以列名/值列表表示，列顺序由核心现有行映射决定（不保证 SQL 选择顺序）；列名重复时保持核心现有行对象的后写覆盖语义。
- 错误只映射为固定 `error` variant，不包含 DSN、SQL、参数值、行内容或驱动原始错误文本。

### 3.3 错误映射

- 现有 `DbErrorKind` 到 WIT `error` 的映射：
  - `InvalidArgument` → `invalid-argument`
  - `NotFound` → `not-found`
  - `NoDefault` → `no-default-connection`
  - `ReadOnlyWrite` → `read-only-connection`
  - `ReadOnlyTransaction` → `read-only-transaction`
  - `NestedTransaction` → `nested-transaction`
  - `TransactionClosed` → `transaction-closed`
  - `InvalidConfig` → `invalid-config`
  - `ConnectionFailed` → `connection-failed`
  - `OperationFailed` → `operation-failed`
  - `ConstraintViolation` → `constraint-violation`
  - `TooManyRequests` → `too-many-requests`
  - `ResultTooLarge` → `result-too-large`
  - `InvalidType`/`UnsupportedValue` → `unsupported-value`
  - `Canceled` → `canceled`
- JS 专用的 `UpdateRequiresWhere`/`DeleteRequiresWhere` 不适用于 WIT SQL 接口；`NotAvailable`/`OperationInactive` 在 Wasm 加载后请求路径中不暴露为独立 WIT 错误（绑定/请求结束错误按宿主 trap 或 `operation-failed` 处理）。

---

## 4. 限制、取消与安全

- 每个站点最多 64 个在途数据库请求（查询/执行及事务命令），满额返回 `too-many-requests`，不排队。
- 单次查询结果不超过 16 MiB（沿用现有结果大小检查，并在 WIT 值转换后复核），超出返回 `result-too-large`。
- 连接池参数、默认连接规则（唯一连接且未显式设置时自动成为默认）、README/现有配置校验保持不变。
- 每个 Wasm 请求持有取消令牌，受 `runtime_timeout` 约束；超时、请求失败或 worker 关闭时取消令牌触发：
  - 等待连接池与驱动执行的数据库 future 立即停止并丢弃连接；
  - 活动事务取消并回滚，事务句柄失效。
- 请求成功结束后，未提交的显式事务仍由 guest 持有并可在后续请求继续使用（同实例存活期间）；实例销毁时统一回滚。
- DSN 只存在于宿主 `DatabaseConfig`，不进入 Wasm memory、错误、日志或 `wasi:config/store` 设置；数据库日志仅包含站点、连接名、驱动和错误分类。
- 数据库操作复用现有连接池上限与结果限制，不绕过既有资源/超时保护。

---

## 5. 测试与文档

### 5.1 公共 crate 与 JS 回归

- 迁移现有 `tessera-js/src/db` 单元测试到 `tessera-db`，并补充公共异步 API 测试：
  - 查询/执行、受影响行数、结果大小限制；
  - 事务提交/回滚/嵌套/关闭/取消/drop 回滚；
  - 并发限制与安全错误；
  - 连接池取消与超时行为；
  - DSN 脱敏与错误消息不含敏感信息。
- 现有 `tessera-js` 测试保持通过：`js_db.rs`、`js_db_named.rs`、`js_db_rw.rs`、`event_loop.rs` 等；验证 `app.db` 无行为回归。

### 5.2 Wasm 集成测试

更新 `crates/tessera-wasm/tests/fixtures/guest`（加入 `tessera:database@0.1.0` WIT 依赖、world 与路由，重新编译 `wasi_http_guest.wasm`），并在 `crates/tessera-wasm/tests/wasi_caps.rs`（或新增测试文件）覆盖：

- 使用临时 SQLite 文件验证：默认/命名连接、缺失连接/缺失默认连接错误、建表、插入/查询/更新/删除、受影响行数。
- 值映射：NULL、布尔、整数、浮点、文本、超安全范围整数、BLOB、JSON 标量与 JSON 数组/对象映射（SQLite 真实执行；MySQL/PostgreSQL 映射由公共 crate 单元测试覆盖）。
- 模式与路由：`auto`/`read`/`write`；`read` 模式 `exec` 与事务报错；配置读 DSN 时读路径行为（SQLite 可通过只读连接/不可用读连接验证回退）。
- 事务：提交、显式回滚、drop 自动回滚、嵌套事务、事务关闭错误；跨请求事务/连接资源复用。
- 生命周期与隔离：
  - 数据库数据在跨请求和实例 trap 重建后保持（文件持久化）；
  - trap 时未提交事务被回滚；
  - 两个 Wasm runtime 配置不同 SQLite 文件时数据互不可见；
  - 未配置 `[databases]` 时 `open` 返回预期错误。
- 超时/取消：请求超时取消进行中的数据库操作并回滚未提交事务，实例重建后可正常处理后续请求。
- 安全：错误响应与日志不包含 DSN/SQL/参数；`wasi:config/store` 不暴露 DSN。

### 5.3 文档

- README 的 Wasm 章节补充：
  - `[databases.<name>]` 现在同样对 Wasm 站点生效，配置格式不变；
  - `tessera:database@0.1.0` 接口、`open`/`query`/`exec`/事务、模式与错误说明；
  - Wasm 接口为 SQL + 事务级，不提供 JS 链式查询构建器；
  - 连接池复用、资源生命周期、取消回滚、64 操作上限与 16 MiB 结果上限；
  - 给出最小 guest 使用示例（`wit-bindgen` 绑定调用）。
- 更新技术栈/功能概述中关于公共 `tessera-db` 与 Wasm 数据库能力的描述。

### 5.4 质量门槛

- `cargo test -p tessera-db -j 2`
- `cargo test -p tessera-js -j 2`
- `cargo test -p tessera-wasm -j 2`
- `cargo test --workspace -j 2`
- `cargo check --workspace --all-targets -j 2`
- 不修改未跟踪的 `sites/inkos/`；不改变现有 Wasm WASI 和其他非数据库站点行为。
