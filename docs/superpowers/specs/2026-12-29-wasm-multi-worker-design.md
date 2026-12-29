# Wasm 站点多 Worker 设计

**状态：** 设计草案（待用户确认）
**日期：** 2026-12-29
**相关设计：** `2026-12-29-shortlink-wasm-site-design.md`（短链站点与 `tessera:scheduler`）

**范围：** 为 Tessera Wasm 站点增加 `[wasm] workers` 配置，使单站点的 HTTP 请求可以并行使用多个 CPU 核心；`schedule_interval` 定时任务在 `workers > 1` 时由独立调度 worker 执行，不阻塞 HTTP 请求。同步适配 `shortlink` 站点，使其在多 worker 下保持一致并部署到馨抚服务器。

---

## 1. 目标与非目标

### 1.1 目标

- `site.toml` 的 `[wasm]` 新增 `workers = N`（默认 `1`，范围 `1–32`），仅 Wasm 站点可用。
- `workers = 1` 时行为与当前完全一致：单个 worker 线程串行处理 HTTP 请求与 `tick`。
- `workers > 1` 时：
  - 启动 `N` 个 HTTP worker 线程，每个持有独立的 Wasm Store / Component 实例，请求按轮询（round-robin）分发并行处理。
  - 若配置了 `schedule_interval`，额外启动 1 个独立调度 worker（独立实例/线程），只执行 `tick`，不处理 HTTP；HTTP worker 不再执行 tick。
  - 所有实例共享站点级 `DatabaseManager`（同一连接池、同一站点级并发限制）与已编译的 `Component`。
- 故障隔离：某个 HTTP worker 内组件 trap/超时只销毁并重建该 worker 的实例，不影响其它 worker；调度 worker 的 trap/超时只重建调度实例，不影响 HTTP。
- 兼容现有 `publish`/检查/热重载生命周期：`stop_background` 停止旧实例 tick，`shutdown` 停止所有 worker 与调度 worker；初始化失败时原子回滚已启动线程。
- 短链站点支持多 worker 一致运行：允许 `cache_capacity = 0` 关闭 per-instance 内存缓存（多 worker 推荐），样本配置启用 `workers = 4` 并部署验证。

### 1.2 非目标

- 不在单个 Wasm Component 内启用 `wasi:threads` / shared memory（组件模型线程能力尚不稳定）。
- 不实现跨 worker 共享的组件内内存缓存或进程内键值广播；短链多 worker 通过关闭 per-instance 缓存保持一致性（SQLite 为准）。
- 不实现跨 Tessera 进程/容器的水平扩展或 MySQL/PostgreSQL 迁移。
- 不改变 `runtime_timeout`、`max_memory_bytes`、`fuel`、请求/响应大小限制的语义（`max_memory_bytes` 按实例计算）。
- 不改变 `workers = 1` 的既有调度或故障恢复行为。

---

## 2. 配置

```toml
[wasm]
workers = 4               # 可选；默认 1；取值 1–32
schedule_interval = "60s"
```

- `tessera_config::WasmConfig` 增加 `pub workers: usize`，`Default` 为 `1`。
- `RawWasm` 增加 `workers: Option<i64>`（保留 `deny_unknown_fields`）；`None => 1`；`Some(value)` 必须为 `1..=32`，否则 `ConfigError::invalid("wasm.workers", ...)`；非整数类型由 TOML 反序列化报错。
- JS 站点出现 `[wasm]`（含仅 `workers`）仍报配置错误。
- 内存说明：`max_memory_bytes` 为每个 Store 的上限，总内存上界约为 `(workers + has_scheduler) × max_memory_bytes`（`workers=1` 时调度复用同一实例，不额外占实例）。

---

## 3. Wasm 运行时架构

### 3.1 共享站点资源

每次 `spawn` 在启动线程前完成一次：

1. 共享 Wasmtime `Engine`（现有全局单例）。
2. 读取 `index.wasm` 并调用一次 `compile_and_validate(engine, bytes, require_scheduler)`（`require_scheduler = schedule_interval.is_some()`）；校验失败立即返回原有 `Io/Compile/MissingExport/Load` 错误，不再在每个 worker 重复编译。
3. 解析挂载（`resolve_mounts`）一次，结果放入 `Arc<Vec<ResolvedMount>>` 共享。
4. 创建一个站点级数据库运行时（`tokio::runtime::Runtime`，单 worker 线程，名称 `tessera-wasm-db-{site}`）与一个 `Arc<DatabaseManager>`，由所有实例共享（连接池惰性初始化、每站点 64 个在途数据库操作限制仍为站点级）。
   - 定义 `struct SharedDatabases { manager: Arc<DatabaseManager>, _runtime: DbRuntimeGuard }`；`DbRuntimeGuard` 包装 `Option<tokio::runtime::Runtime>`，其 `Drop` 若检测到当前处于 Tokio 运行时上下文（`Handle::try_current().is_ok()`）则转交新建 OS 线程 drop runtime，避免在异步上下文中 drop Runtime panic；字段声明顺序保证 `manager` 先于 runtime guard 释放。
5. 每个 worker/调度 worker 线程用共享 `Component` 调用 `build_pre` 生成各自的 `HostPre`，再实例化独立 `Store<HostState>`；`HostState`（WASI ctx、settings、mounts、keyvalue、resource table）仍按实例独立。

### 3.2 Worker 池与请求分发

- `WasmHandle` 持有 `workers: Vec<mpsc::Sender<Command>>`、可选 `scheduler: Option<mpsc::Sender<SchedulerCommand>>`、`next: AtomicUsize`、共享 `Inner { site_id, shutdown, ticks_enabled }`。
- `SiteRuntime::handle`：入口检查 `shutdown`；按 `next.fetch_add(1, Relaxed) % workers.len()` 选择 worker，发送 `Command::Request { req, reply }` 并等待 oneshot 结果。
- 每个 HTTP worker 线程名 `tessera-wasm-{site}-{index}`（`workers=1` 可保持 `tessera-wasm-{site}`），各自拥有 current-thread Tokio runtime、`Loaded` 实例（懒重建）；同一 worker 内仍串行处理请求。
- `workers = 1`：单 worker 线程继续使用现有“HTTP + tick 同一循环”逻辑（`next_tick` 由 `schedule_interval` 驱动、受 `ticks_enabled` 控制），行为与原实现一致。
- `workers > 1`：HTTP worker 不运行 tick（`next_tick = None`），只处理 `Command::Request` / `Shutdown`。
- **过渡实现说明**：在引入独立调度 worker 前（Task 3 阶段），`workers > 1` 的 tick 仅在 0 号 HTTP worker 上执行；Task 4 改为独立调度 worker 并移除 HTTP worker 上的 tick。

### 3.3 独立调度 Worker（`workers > 1` 且配置 `schedule_interval`）

- 新线程 `tessera-wasm-sched-{site}`，单独 current-thread Tokio runtime 与 `Loaded` 实例；使用共享 `Component`、mounts、数据库管理器。
- 调度循环：首次 tick 在 `interval` 后触发；到期且 `ticks_enabled` 为真时执行 `process_tick`（复用现有 `invoke_tick`/`process_tick` 逻辑：重置 stdio/fuel/epoch、`runtime_timeout` 限制、trap/超时销毁实例并在下轮/下次调用重建、仅记录安全日志）；完成后 `next_due = now + interval`（错过不补跑）。
- 使用独立命令通道接收 `Shutdown`（`recv_timeout` 等待周期与关闭信号）；`ticks_enabled` 为假时置 `next_due = None` 并停止后续 tick，仅等待关闭/断开。
- `stop_background`：将 `ticks_enabled` 置 `false`（`workers=1` 停止单 worker tick；`workers>1` 停止调度 worker tick），HTTP worker 继续处理在途/排空请求。
- 调度 worker 不接收 HTTP 请求；其实例状态与 HTTP worker 隔离（短链健康检查通过共享 SQLite 生效）。

### 3.4 启动、失败与关闭

- `spawn` 启动全部 HTTP worker（及调度 worker，如需要），每个线程通过独立 `init` 一次性通道回报初始化结果；`spawn` 等待全部结果。
- 任意 worker/调度 worker 初始化失败：向已启动线程发送关闭信号并 join，返回第一个错误（保持原有 `WasmError` 变体语义），不留下后台线程。
- 运行期：某 HTTP worker 的 trap/timeout 只将该 worker 的 `loaded` 置 `None`，后续分配给它的请求/（单 worker 模式）tick 触发重建；其它 worker 不受影响。
- `shutdown`：设置 `shutdown=true`，向所有 HTTP worker 与调度 worker 发送 `Shutdown`（FIFO 保证此前已入队请求先被处理）；`handle` 在 shutdown 后返回 `Unavailable`。
- 热重载/移除：旧 `WasmHandle` 保持到在途请求完成；`stop_background` 先停止其调度 tick，最终 `shutdown` 停止全部旧 worker；新 `WasmHandle` 使用新配置。

---

## 4. 短链站点适配

- `LookupCache::new(0, ttl)` 视为禁用缓存：`get` 恒返回 `None`，`set`/`delete` 无操作，`len()==0`；`config.rs` 允许 `cache_capacity = 0`（其它仍须非负整数；`cache_capacity` 默认 2048；`cache_ttl_seconds`、`health_check_interval_seconds` 仍须 ≥1）。
- 多 worker 下每个 HTTP/调度实例各自持有 `thread_local` 的 AppState/数据库连接资源；共享 `DatabaseManager`/SQLite 文件（WAL + `busy_timeout(5000)`）保证数据一致；生产样本配置 `[wasm] workers = 4` 且 `[settings.shortlink] cache_capacity = 0`（关闭 per-instance 缓存，避免写操作/健康检查后其它 worker 读到旧缓存）。
- 单 worker 默认与原有缓存行为不变；README 说明：`workers > 1` 建议 `cache_capacity = 0`（或自行把 TTL 设很短，但跨 worker 不保证即时失效）。
- 样本 `sites/shortlink/site.toml` 更新：`[wasm] workers = 4`（保留 `schedule_interval = "60s"`），`cache_capacity = 0`。
- 现有多 worker 未启用时的一切集成测试保持通过；新增短链多 worker 集成测试（并发跳转计数、编辑即时生效、独立调度 tick 健康切换且仅检查一次）。

---

## 5. 测试与验证

### 5.1 `tessera-config`
- `[wasm] workers` 默认 1；合法 1/2/32；非法 0/-1/33/"four" 报错含 `wasm.workers`；JS 站点带 `[wasm] workers` 被拒绝。

### 5.2 `tessera-wasm`
- 现有全部测试保持通过（`workers` 默认 1）。
- 新集成测试 `tests/wasm_workers.rs`（使用现有 `wasi_http_guest.wasm`）：
  - `workers_two_round_robin_and_independent_instances`：`workers=2`；连续 4 次 `GET /counter` 返回 `["1","1","2","2"]`，再 2 次返回 `["3","3"]`（轮询且实例状态独立）。
  - `hung_worker_does_not_block_other_and_recovers`：`workers=2`，timeout 800ms；并发发起 `GET /hang`（worker0）与延迟后的 `GET /`（worker1），后者在 <500ms 内返回 200；`/hang` 返回 `Timeout`；下一次 `/` 由重建后的 worker0 返回 200。
  - `trap_isolated_to_one_worker`：`workers=2`：`/counter`→1(w0)、`/counter`→1(w1)、`/trap`(w0) 失败；`/counter`(w1)→2（未受影响）；`/counter`(w0)→1（已重建）。
  - `workers_share_database_manager`（SQLite 真实文件）：`workers=2`；轮询 `/db-open?slot=main` 两次（两个实例各自打开连接资源）→ `/db-exec` 建表（w0）→ `/db-exec` 插入（w1）→ `/db-query`（w0）可见数据。
- 调度 worker（扩展 `scheduler_guest` fixture，增加 WASI filesystem 挂载文件协议，保留现有内存 `/ticks`、`/trap-tick`、`/hang-tick` 行为以兼容 workers=1 测试）：
  - 新路由：`/file-ticks` 读取挂载 `/data/ticks` 文件并返回内容；`/file-trap` 写入 `/data/trap` 标记；`/file-hang` 写入 `/data/hang` 标记。
  - `tick`：若 `/data` 可访问，先检查 `/data/hang`（存在则删除并死循环）、`/data/trap`（存在则删除并 panic）；成功后自增实例计数器并写 `/data/ticks`（内容 `{count}:{now_ms}`）；若 `/data` 未挂载则跳过文件操作，保持现有 workers=1 测试。
  - 测试 `workers_two_scheduler_runs_on_dedicated_worker`：`workers=2`、`schedule_interval=100ms`、挂载 `data:` → `/data` 可写、timeout 400ms；轮询 HTTP `GET /file-ticks` 直到出现非空 tick 记录；确认 HTTP worker 自身 `/ticks` 计数保持 0（tick 不在 HTTP 实例执行）。
  - 测试 `scheduler_hang_does_not_block_http_and_recovers`：上述运行中 `GET /file-hang` 写入 hang 标记；随后 HTTP `GET /` 仍快速返回 200（调度 worker 阻塞不影响 HTTP workers）；等待超过 `runtime_timeout` 后轮询 `/file-ticks` 确认调度实例已重建并继续写入新的 tick。
  - 测试 `workers_two_scheduler_export_still_required`：`workers=2` + `schedule_interval` + 无 scheduler 导出的 `wasi_http_guest.wasm` → `spawn_wasm_runtime` 返回 `MissingExport`；`workers=2` 无 `schedule_interval` 可正常加载。
  - `workers_two_stop_background_stops_scheduler`：调度 worker 运行后调用 `stop_background`，等待 `/file-ticks` 不再变化且 HTTP 请求继续可用。
- `tessera-host`：现有 `host_core`/`host_reload` 测试通过；新增/扩展现有 test 验证 `[wasm] workers = 2` 的站点配置可加载并通过 `/counter` 观察到多实例（或由 `tessera-wasm` 测试覆盖配置传递；`host` 只透传 `WasmConfig`，如无需可省略）。

### 5.3 `shortlink` 项目
- 单元测试：`LookupCache::new(0, ttl)` 禁用行为；`config::parse_config` 允许 `cache_capacity=0`、拒绝负数（`-1` 仍报错）。
- 新集成测试 `tests/multi_worker.rs`（`tests/common` 增加 `spawn_runtime_with_workers` 辅助函数，`spawn_runtime` 委托为 workers=1；设置 `cache_capacity=0`、`workers=4`）：
  - `concurrent_redirects_count_all_hits_and_edits_visible`：创建 `mw1` target A；并发发起 16 次 `GET /s/mw1`（tokio 多任务）全部 302 到 A；dashboard `hits == 16` 且 `total-hits == 16`；管理员更新 target 为 B 后立即多次 GET（覆盖不同 worker）全部 302 到 B；删除后立即 404。
  - `health_tick_dedicated_worker_switches_targets_once`：`workers=4`、`schedule_interval=60ms`、`cache_capacity=0`、本地 `TestHttpServer`；创建目标 `[punish, ok]` 并访问一次；轮询 dashboard 直到 target0 banned、target1 active、currentUrl 为 ok；断言 `server.count("HEAD /punish") == 1` 且 `HEAD /ok == 1`（单一调度 worker，无重复检查）；随后 `GET /s/<code>` 302 到 ok。
- 现有单元/集成测试（包括单 worker 缓存失效测试、健康检查测试）保持通过。

### 5.4 文档
- 网站 `README.md`：
  - `[wasm]` 配置块增加 `workers = 4` 注释（默认 1、范围 1–32、每实例 `max_memory_bytes`、`workers>1` 时 HTTP 并行 + 独立调度 worker、`workers=1` 复用单 worker 兼做 tick、共享数据库管理器/连接池、trap/超时仅重建单 worker、热重载/关闭停止全部旧 worker/调度）。
  - Wasm 定时任务小节补充多 worker 调度语义。
- `shortlink/README.md`：说明多 worker 配置建议（`workers = 4`、`cache_capacity = 0` 的原因、SQLite WAL 并发写注意、内存按实例计算）；更新示例 `site.toml`。

### 5.5 馨抚服务器部署验证（实施后）
- 本地 `cargo zigbuild --release --locked --target x86_64-unknown-linux-gnu -p tessera`，上传替换 `/mnt/app/website/tessera`（先备份）。
- 短链项目 `build.sh` 生成新的 `index.wasm` 上传；服务器 `/mnt/app/website/sites/shortlink/site.toml` 更新为 `[wasm] workers = 4`、`cache_capacity = 0`；`tessera check --config` 通过后重启 `tessera.service`。
- 验证：`systemctl is-active tessera`、日志出现多 worker 正常启动；公网 `https://go.guizhouxinfu.com/` 200、登录/创建/跳转/删除冒烟；原站不受影响；ps/线程可见 `tessera-wasm-shortlink-0..3` 与 `tessera-wasm-sched-shortlink`、`tessera-wasm-db-shortlink`。

---

## 6. 风险与取舍

- **Node/内存成本**：每个 HTTP worker 一个实例和一个当前线程 runtime，调度 worker 在 `workers>1` 且配置 `schedule_interval` 时额外一个实例；`workers` 上限 32 控制资源滥用；文档说明总内存近似值。
- **短链缓存一致性**：不实现跨 worker 缓存失效；通过 `cache_capacity = 0` 关闭缓存保证一致性，读请求直接走 SQLite（WAL）；单 worker 默认仍可用缓存。
- **SQLite 写并发**：多 worker 并发 `hits+1` 在同一 SQLite 写锁上排队；`busy_timeout(5000)` + WAL 保证不立即失败；测试验证 16 并发跳转计数准确；若高并发下出现写锁等待，可后续演进为批量计数或独立数据库。
- **调度实例热重载**：旧 `WasmHandle` 的 `stop_background` 关闭 `ticks_enabled`，调度循环停止后续 tick；在途 tick 受 `runtime_timeout` 限制后结束。
