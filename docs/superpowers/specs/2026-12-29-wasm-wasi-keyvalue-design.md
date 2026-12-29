# Wasm WASI 能力扩展（wasi:keyvalue）设计

**状态：** 设计已确认
**日期：** 2026-12-29
**前置设计：** `2026-12-28-rust-rewrite-phase1-core-host-design.md`
**范围：** 在现有 Wasm WASI Preview 2 能力基础上接入 `wasi:keyvalue@0.2.0-draft`（`store` / `atomics` / `batch`），补充 clocks/random 等能力验证并明确未支持协议的边界

---

## 1. 目标与非目标

### 1.1 目标

- 使用官方 `wasmtime-wasi-keyvalue = "52.0.1"` 直接为 Wasm 站点组件提供 `wasi:keyvalue@0.2.0-draft` 的 `store`、`atomics`、`batch` 接口。
- 每个 Wasm 站点实例拥有独立的内存 keyvalue 上下文与资源表，不同站点之间不共享数据。
- 在同一个 Wasm 实例存活期间，guest 通过一次 `open("")` 获得 bucket 资源并跨请求复用，即可在同一实例空间内持久读写；实例因 trap、超时、热重载或进程重启重建后数据清空。
- 保留并验证现有 WASI Preview 2 能力：`wasi:http`（incoming/outgoing）、`wasi:sockets`、`wasi:random`、`wasi:io`、`wasi:filesystem`、`wasi:clocks`、`wasi:cli`、`wasi:config/store`。
- 在 README 中明确当前支持的 WASI 接口、`wasi:keyvalue` 的 guest 使用约定与生命周期，以及 `wasi:crypto` / `wasi:url` / `wasi:threads` 暂不支持的原因。

### 1.2 非目标

- 不实现跨站点 bucket 共享或按名称访问其他站点 bucket；不新增 bucket 配置项或白名单。
- 不实现 keyvalue 的文件/数据库/Redis 持久化；数据只存在于 Wasm 实例内存。
- 不实现 `wasi:keyvalue/watch` 导出服务。
- 不实现 `wasi:crypto`、`wasi:url`、`wasi:threads`：
  - `wasi:crypto` 的 WASI 0.2 WIT（`wasi:crypto@0.12.0`）仍处于不稳定阶段，Wasmtime 52 没有对应组件级 host crate（社区适配仅覆盖旧 preview1 witx ABI）。
  - `wasi:url` 上游提案仓库尚无标准 WIT 接口定义。
  - `wasi:threads` 属于 preview1 核心线程 ABI；`wasmtime-wasi-threads` 最新仅支持到 Wasmtime 46，且官方明确声明不适合多租户嵌入场景；组件模型线程能力尚未上游稳定。
- 不修改 `site.toml` 配置模型、站点热重载/调度语义或其他非 Wasm 运行时行为。

---

## 2. 架构与集成

### 2.1 依赖与链接

- 在 workspace `Cargo.toml` 增加 `wasmtime-wasi-keyvalue = "52.0.1"`，并在 `crates/tessera-wasm/Cargo.toml` 引入。
- `crates/tessera-wasm/src/host.rs` 的 `build_linker` 在现有 `wasi_p2`、`wasmtime_wasi_http::p2::add_only_http_to_linker_async`、`wasmtime_wasi_config::add_to_linker` 之后注册：
  - `wasmtime_wasi_keyvalue::add_to_linker(&mut linker, keyvalue_view)`。
- 组件仍需导出 `wasi:http/incoming-handler@0.2.<numeric>`，现有导出校验与 `wasi:http/proxy` ABI 检查不变。

### 2.2 HostState 扩展

- `crates/tessera-wasm/src/wasi.rs` 的 `HostState` 增加字段 `keyvalue: WasiKeyValueCtx`，在 `build_host_state` 中通过 `WasiKeyValueCtxBuilder::new().build()` 创建（空初始数据，每个 store 独立一份）。
- 提供视图函数：
  ```rust
  fn keyvalue_view(state: &mut HostState) -> WasiKeyValue<'_> {
      let HostState { keyvalue, table, .. } = state;
      WasiKeyValue::new(keyvalue, table)
  }
  ```
  与 `wasi:http`/`wasi:config` 共用同一个 `ResourceTable`。
- 不修改 `WasiCtx` 的网络、文件系统、环境、stdio 配置；不新增日志或敏感信息输出。

### 2.3 生命周期与隔离

- 每个 Wasm 站点 worker 内的持久 `Store<HostState>` 对应一个 `HostState`，其中 `keyvalue` 与 `table` 随实例存在。
- 不同 `spawn_wasm_runtime` 站点各自创建独立 `HostState`/`Store`/`ResourceTable`，KV 数据完全隔离。
- guest 在组件实例初始化或首次需要时对 `open("")` 调用一次，将返回的 `bucket` 资源句柄保存在组件自己的持久状态中，后续请求复用同一 `bucket` 资源，从而读写同一份内存 `HashMap`。
- 当实例因 trap、超时、请求失败、热重载或进程重启被销毁并重建时，新的 `HostState` 和 `WasiKeyValueCtx` 重新创建，KV 数据为空。
- 上游 `wasmtime-wasi-keyvalue` 语义：仅 bucket 标识 `""` 有效，其他标识返回 `no-such-store`；`open("")` 每次返回一个从初始上下文数据快照复制的 bucket 资源。因此 guest 不得在每个请求重新 `open("")` 或提前 `drop(bucket)`，否则写入不会跨 `open` 保留。该约定写入 README；本轮不引入自定义 host 实现来改变上游语义。

### 2.4 已知限制

- `increment` 仅支持 u64 十进制文本值，溢出返回 `other` 错误（上游行为）。
- KV 数据只驻留内存；大小受 guest 使用和进程内存限制，没有额外持久化或配额配置。
- `wasi:keyvalue/watch` 未链接。

---

## 3. 测试设计

### 3.1 Guest fixture

更新 `crates/tessera-wasm/tests/fixtures/guest`（使用 `wasm32-wasip2` 重新编译并提交 `wasi_http_guest.wasm`）：

- 在 fixture WIT 中增加 `wasi:keyvalue@0.2.0-draft` 依赖与 `world keyvalue-imports { include wasi:keyvalue/imports@0.2.0-draft; }`；通过 `wit-bindgen` 生成 guest bindings。
- guest 保持单个持久 bucket（首次调用时 `open("")` 并保存，跨请求复用）。
- 新增路由：
  - `/kv-open?bucket=...`：尝试 `open(bucket)`，成功返回 `ok`，`NoSuchStore` 返回 404 `no-such-store`，其他错误返回 500 `err`。
  - `/kv-set?key=...&value=...`：写 key（body 或 query 值）。
  - `/kv-get?key=...`：读取 key，不存在返回空正文。
  - `/kv-exists?key=...`：返回 `true`/`false`。
  - `/kv-delete?key=...`：删除 key。
  - `/kv-list`：返回排序后的 key 列表。
  - `/kv-inc?key=...&delta=...`：执行 `atomics.increment` 并返回新值或错误。
  - `/kv-batch-set?pairs=k1:v1,k2:v2`、`/kv-batch-get?keys=k1,k2`、`/kv-batch-delete?keys=...`：验证批量接口。
  - `/clock`：读取 `wasi:clocks/wall-clock` 与 `monotonic-clock` 返回非空结果。
  - `/random?bytes=N`：调用 `wasi:random/random` 返回指定长度十六进制字符串。
- 使用 `thread_local!`/组件持久状态保存 bucket 句柄，避免每次请求重新 `open`。

### 3.2 集成测试（`crates/tessera-wasm/tests/wasi_caps.rs`）

- `keyvalue_is_per_instance_and_persists_across_requests`：
  - 同一 runtime 连续请求：`/kv-set` 写值，后续 `/kv-get` 读回；`exists`、`list`、`delete` 正确；`open` 非空标识（如 `"other"`）返回 `no-such-store`。
  - `increment` 与批量读写按上游语义工作。
  - 两个独立 Wasm runtime（不同 `site_id`）KV 隔离：A 写入后 B 读取为空，B 写入不影响 A。
  - 实例重建后清空：写入 key 后请求 `/trap`（runtime 返回失败并销毁实例），下一次 `/kv-get` 为空且实例可正常服务。
- `clocks_and_random_are_available`：`/clock` 返回合法数值、`/random?bytes=16` 返回 32 位十六进制字符串且长度正确。
- 其余 WASI 能力继续由现有 `wasi_caps.rs` / `wasm_core.rs` 测试覆盖，不得回归。

### 3.3 文档检查

- 更新根 `README.md` 的 Wasm 章节：列出当前链接的 WASI Preview 2 接口、`wasi:keyvalue@0.2.0-draft` 的 `store`/`atomics`/`batch` 支持、bucket 仅 `""`、guest 一次 `open` 复用约定、数据随实例重建清空的限制。
- 明确说明 `wasi:crypto` / `wasi:url` / `wasi:threads` 暂不支持及原因。
- 执行 `rg -n "wasi:keyvalue|wasi:crypto|wasi:url|wasi:threads" README.md` 确认文档与实现一致。

### 3.4 质量门槛

- `cargo test -p tessera-wasm -j 2` 通过。
- `cargo test --workspace -j 2` 与 `cargo check --workspace --all-targets -j 2` 通过。
- 不修改 `sites/inkos/`；不改变现有 Wasm 站点的请求/响应/超时/重建行为。
