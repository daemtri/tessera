# Wasm Database Access Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Extract the JS database runtime into a shared `tessera-db` crate and expose strong-typed SQL + transaction access to Wasm Component sites through `tessera:database@0.1.0`.

**Architecture:** `crates/tessera-db` owns drivers (SQLite/Turso, MySQL/PostgreSQL sqlx), pools, query rendering, values, errors, operations and transaction actors; JS and Wasm adapt it to their own runtimes. `tessera-wasm` links a `wasmtime::component::bindgen!` host implementation backed by one per-worker `Arc<DatabaseManager>` and `HostState` resources; the guest fixture uses `wit-bindgen` and real SQLite files in tests.

**Tech Stack:** Rust edition 2024, Wasmtime 52.0.1, Wasmtime component bindgen, `async-trait`, Tokio, `turso` (SQLite), sqlx (MySQL/PostgreSQL), `wit-bindgen` 0.57.1 on `wasm32-wasip2`.

**Spec:** `docs/superpowers/specs/2026-12-29-wasm-database-design.md`

## Global Constraints

- Branch `wasm-database`; do not commit or modify untracked `sites/inkos/`.
- Pure Rust, no `unsafe`; no new environment-variable config and no `site.toml` fields; reuse `[databases.<name>]`.
- Keep Wasmtime crates at `52.0.1`; WIT package/version is exactly `tessera:database@0.1.0`.
- JS `app.db` API, error messages, query builder, 64 in-flight limit, 16 MiB result limit, timeout/cancel/transaction/hot-reload behavior must not regress.
- Wasm WIT exposes SQL + default/named connections + `auto`/`read`/`write` modes + transactions; no JS chainable query builder.
- WIT values: params accept null/bool/i64/f64/text (json and non-finite float rejected as `unsupported-value`); results follow JS conversion rules (big ints/decimal/date/BLOB text, JSON arrays/objects in `json(string)`).
- Errors are fixed WIT `error` variants only; never expose DSN, SQL text, params, rows, or raw driver text in errors/logs/guest config.
- Per site: max 64 concurrent database operations (reject with `too-many-requests`, no queue), max 16 MiB query result (`result-too-large`).
- Requests use a cancellation token; timeout/failure cancels in-flight DB work; trap/rebuild/store-drop rolls back uncommitted transactions; `DatabaseManager` pools persist across component instance rebuilds within one worker.
- Final verification: `cargo test -p tessera-db -j 2`, `cargo test -p tessera-js -j 2`, `cargo test -p tessera-wasm -j 2`, `cargo test --workspace -j 2`, `cargo check --workspace --all-targets -j 2`.

## Review Focus

1. **JS behavior through the new adapter** — async completion ordering, tx IDs, nested/closed transactions, cancellation, query-builder operations and fixed error messages still match existing JS tests.
2. **Type conversion edge cases** — safe vs unsafe integers, decimals/dates/BLOB, JSON scalars vs arrays/objects, rejected `json`/NaN params, duplicate/unknown columns, result size re-check after WIT conversion.
3. **Resource lifecycle across requests** — connection/tx resources survive successful requests within an instance, `connection` drop does not close the pool, tx drop/commit/rollback/nested/closed behavior, active-tx tracking clears so a new tx can begin, instance trap/timeout clears resources and rolls back.
4. **Timeout/cancel of in-flight DB work** — a slow query and a timeout while a transaction is open must cancel promptly, return `Timeout`, rebuild cleanly, and leave no committed rows.
5. **Security/isolation boundaries** — DSN/SQL/params absent from errors/logs/config store, read mode prevents writes/tx, two Wasm runtimes use only their own SQLite databases, host `[databases]` actually reaches Wasm runtime.

---

### Task 1: Extract `tessera-db` and Migrate JS `app.db`

**Files:**
- Create: `crates/tessera-db/Cargo.toml`
- Create: `crates/tessera-db/src/lib.rs`
- Create: `crates/tessera-db/src/error.rs`
- Create: `crates/tessera-db/src/value.rs`
- Create: `crates/tessera-db/src/query.rs`
- Create: `crates/tessera-db/src/pool.rs`
- Create: `crates/tessera-db/src/sqlite.rs`
- Create: `crates/tessera-db/src/mysql.rs`
- Create: `crates/tessera-db/src/postgres.rs`
- Create: `crates/tessera-db/src/sqlx_common.rs`
- Create: `crates/tessera-db/src/manager.rs` (operation manager, config, value/error/result conversions, moved manager tests)
- Create: `crates/tessera-db/src/transaction.rs` (transaction commands/actor and transaction methods)
- Create: `crates/tessera-db/tests/public_api.rs`
- Modify: root `Cargo.toml`, `crates/tessera-js/Cargo.toml`
- Modify: `crates/tessera-js/src/lib.rs`, `src/context.rs`, `src/module.rs`, `src/worker.rs`, `src/db/bridge.rs`
- Delete: old core files under `crates/tessera-js/src/db/{error,value,query,pool,sqlite,mysql,postgres,sqlx_common}.rs`; replace `crates/tessera-js/src/db/mod.rs` with the JS adapter module (`bridge` + `DbCompletion`)

**Interfaces:**
- Consumes: existing `crates/tessera-js/src/db/*` implementation and JS tests.
- Produces (public `tessera_db` API used by JS/Wasm):
  - `pub const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;`
  - `pub struct DatabaseConfig { pub name: String, pub driver: String, pub dsn: String, pub read_dsns: Vec<String>, pub default: bool, pub max_open_conns: u32, pub max_idle_conns: u32, pub conn_max_lifetime: Duration, pub conn_max_idle_time: Duration }` with redacted `Debug`.
  - `pub enum DbMode { Auto, Read, Write }` (serde-compatible as before), `pub enum DbErrorKind`, `pub struct DbError { pub kind: DbErrorKind }`, `pub enum DbValue { Null, Bool(bool), Int(i64), Float(f64), Text(String) }`.
  - Public query spec types used by JS bridge: `DbOperationSpec`, `QuerySpec`, `WhereSpec`.
  - `DatabaseManager`:
    - `pub fn new(site_id: String, configs: BTreeMap<String, DatabaseConfig>, runtime: tokio::runtime::Handle) -> Self`
    - `pub fn has_connection(&self, name: &str) -> bool`, `has_default()`, `connection_names()`, `default_connection_name()`
    - `pub fn resolve_connection_name(&self, connection: Option<&str>) -> Result<String, DbError>` (`None` -> default or `NoDefault`; `Some` -> existence or `NotFound`)
    - `pub async fn execute_operation(&self, connection: &str, mode: DbMode, spec: &DbOperationSpec, cancel: &CancellationToken) -> Result<JsonValue, DbError>`
    - `pub async fn query(&self, connection: Option<&str>, mode: DbMode, sql: &str, params: Vec<DbValue>, cancel: &CancellationToken) -> Result<Vec<Map<String, JsonValue>>, DbError>`
    - `pub async fn exec(&self, connection: Option<&str>, mode: DbMode, sql: &str, params: Vec<DbValue>, cancel: &CancellationToken) -> Result<u64, DbError>`
    - `pub fn allocate_tx_id(&self) -> u64`
    - `pub async fn begin_transaction(&self, connection: &str, tx_id: u64, op_id: u64, cancel: &CancellationToken) -> Result<(), DbError>`
    - `pub async fn transaction_operation(&self, tx_id: u64, spec: &DbOperationSpec, cancel: &CancellationToken) -> Result<JsonValue, DbError>`
    - `pub async fn commit_transaction(&self, tx_id: u64, cancel: &CancellationToken) -> Result<(), DbError>`
    - `pub async fn rollback_transaction(&self, tx_id: u64, cancel: &CancellationToken) -> Result<(), DbError>`
    - `pub fn cancel_transaction(&self, tx_id: u64)`, `cancel_operation_transactions(&self, op_id: u64)`, `cancel_all_transactions(&self)`
  - `tessera_js` re-exports `pub use tessera_db::DatabaseConfig as JsDatabaseConfig;`; `JsConfig.databases` keeps the same field type/fields.

- [ ] **Step 1: Write the failing public API integration tests**

Create `crates/tessera-db/tests/public_api.rs` with SQLite temp-file helpers and these tests (use `tokio::runtime::Handle::current()` as the manager runtime):

```rust
#[tokio::test]
async fn query_exec_connections_and_value_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.db");
    let dsn = format!("file:{}", path.display());
    let mut cfg = DatabaseConfig { name: "main".into(), driver: "sqlite".into(), dsn,
        read_dsns: vec![], default: true, max_open_conns: 4, max_idle_conns: 2,
        conn_max_lifetime: Duration::from_secs(60), conn_max_idle_time: Duration::from_secs(60) };
    let manager = DatabaseManager::new("site".into(),
        BTreeMap::from([("main".into(), cfg.clone())]), tokio::runtime::Handle::current());
    let cancel = CancellationToken::new();
    assert_eq!(manager.query(None, DbMode::Auto, "SELECT 1", vec![], &cancel).await.unwrap().len(), 1);
    assert_eq!(manager.exec(None, DbMode::Auto,
        "CREATE TABLE items (id TEXT PRIMARY KEY, name TEXT, n INTEGER)", vec![], &cancel).await.unwrap(), 0);
    let inserted = manager.exec(None, DbMode::Auto,
        "INSERT INTO items (id, name, n) VALUES (?, ?, ?)",
        vec![DbValue::Text("a".into()), DbValue::Null, DbValue::Int(7)], &cancel).await.unwrap();
    assert_eq!(inserted, 1);
    let rows = manager.query(None, DbMode::Auto,
        "SELECT id, name, n, 9007199254740992 AS big FROM items WHERE id = ?",
        vec![DbValue::Text("a".into())], &cancel).await.unwrap();
    assert_eq!(rows[0]["id"], json!("a"));
    assert!(rows[0]["name"].is_null());
    assert_eq!(rows[0]["n"], json!(7));
    assert_eq!(rows[0]["big"], json!("9007199254740992"));
    assert_eq!(manager.resolve_connection_name(None).unwrap(), "main");
    assert_eq!(manager.query(Some("missing"), DbMode::Auto, "SELECT 1", vec![], &cancel).await.unwrap_err().kind, DbErrorKind::NotFound);
    let no_default = DatabaseManager::new("site".into(), BTreeMap::new(), tokio::runtime::Handle::current());
    assert_eq!(no_default.resolve_connection_name(None).unwrap_err().kind, DbErrorKind::NoDefault);
}
```

Add `transactions_commit_rollback_cancel_and_closed_errors` covering: begin tx10 insert a, `transaction_operation` query sees row, commit -> row visible, later op/commit on tx10 -> `TransactionClosed`; begin tx11 insert b then rollback -> row absent; begin tx12 insert c then `cancel_transaction(12)` and wait until write pool idle/query shows row absent; unknown tx -> `TransactionClosed`; `cancel_operation_transactions(op_id)` cancels active txs owned by that op; pre-cancelled token begin -> `Canceled`; `transaction_operation` with a cancelled token returns `Canceled` and closes/rolls back tx. Add `config_debug_redacts_dsn` asserting `DatabaseConfig` Debug shows `<redacted>` and not secret text. Add `in_flight_limit_rejects_65th_operation` in manager tests (or public test) by reserving 64 manager operation permits/starting 64 blocked operations and asserting the next call returns `TooManyRequests`; keep existing JS `js_db.rs` 64-limit test as end-to-end proof.

- [ ] **Step 2: Run tests and verify RED**

Run: `cargo test -p tessera-db --test public_api -j 2`
Expected: FAIL because `crates/tessera-db` has no library/API yet.

- [ ] **Step 3: Extract modules and implement public API**

Move `error.rs`, `value.rs`, `query.rs`, `pool.rs`, `sqlite.rs`, `mysql.rs`, `postgres.rs`, `sqlx_common.rs` from `crates/tessera-js/src/db/` into `crates/tessera-db/src/`; change needed items from `pub(crate)` to `pub` only for the exported API. Move root DB runtime into `manager.rs` + `transaction.rs`, removing `WorkerEvent`, `DbCompletion`, `op_id/request_id` completion plumbing from transaction commands; commands carry `oneshot::Sender` replies and a cancellation token.

Implementation requirements:
- `DatabaseConfig`/`JsDatabaseConfig` alias; move `bigdecimal`/`sqlx` dependency declarations to workspace or `tessera-db`; remove DB-only `sqlx`/`bigdecimal`/`turso` deps from `tessera-js`.
- Keep existing pool/driver/query behavior and error messages/kinds identical; keep `execute_operation` query-builder support and result conversions unchanged.
- `DatabaseManager::new` stores `site_id`, connections, default, transaction map, `tokio::runtime::Handle`, atomic tx id generator (starts at 1), and `Arc<Semaphore>::new(64)` in-flight permit gate. Acquire a permit with `try_acquire_owned()` (no waiting; `TooManyRequests` if exhausted) at the start of `execute_operation`, every transaction operation and begin/commit/rollback; release when the call/guard drops.
- `query`/`exec`: resolve connection name, convert params to JSON scalar args without turning full `i64` into strings (reject non-finite floats as `InvalidType`), build `DbOperationSpec::Raw`/`Exec`, call `execute_operation`, extract array-of-objects rows / `rowsAffected` with safe `OperationFailed` on shape mismatch. `query` in `Write` mode must force primary; `exec` in `Read` mode must return `ReadOnlyWrite` (existing renderer does this).
- Transaction actor: spawn on supplied `runtime` handle; begin waits for acquisition/start reply with cancel; custom tx closure/error behavior: pre-cancel -> `Canceled`, duplicate tx id -> `InvalidArgument`, operation commands reply through oneshot and keep tx open on ordinary SQL error, commit/rollback remove tx handle from map, close and drop connection on cancel/terminal failure, reply `Canceled`/mapped error; cancel transaction/operation/all tokens cancel actors; dropping a cancelled actor drops the pooled connection and rolls back.
- Add `Drop for DatabaseManager` calling `cancel_all_transactions()`.
- JS adapter (`tessera-js/src/db/mod.rs` keeps only `bridge` + `DbCompletion`):
  - `bridge.rs` uses `tessera_db::{DatabaseManager, DbMode, DbOperationSpec, DbErrorKind}` and `super::DbCompletion`.
  - Replace `start_operation`/`start_transaction`/`send_tx_command` with spawning a future on `crate::runtime::shared()` that awaits the matching manager method and sends `WorkerEvent::DbComplete(DbCompletion { op_id, request_id, result })`; map begin success to `json!({"txId": request_id})` and commit/rollback success to `JsonValue::Null`; preserve sync reservation/error paths and `state.track_transaction`/`untrack_transaction`/`cancel_*` calls. If the shared runtime is unavailable, send an `OperationFailed` completion/release reservation as before.
  - `module.rs`/`context.rs` switch `Rc<DatabaseManager>` to `Arc<DatabaseManager>` and construct it with `config.site_id`, cloned `config.databases`, and `crate::runtime::shared()?.handle().clone()` (if no databases configured keep `None`, so `app.db === undefined` unchanged). `handle_terminal_tx` and `cancel_transaction` keep existing ownership checks and errors.
- Move/adapt all existing `tessera-js/src/db/mod.rs` unit tests into `crates/tessera-db/src/manager.rs` (or transaction module) using the new public async API; preserve test coverage for: manager operations/row conversion/result limit (10 MB+ rejection), read round-robin/failover/fallback/cancel + redacted WARN log, lazy pools/failure retry/missing connection/multi-connection defaults, multi-row atomic create, transaction commit/rollback/closed/unknown/error rollback, cancel during begin/commit discarding connection without commit, commit failure safe constraint error/discard, op-abandon cancellation.

- [ ] **Step 4: Run core and JS tests and verify GREEN**

Run: `cargo test -p tessera-db -j 2`
Expected: PASS (public API + moved unit tests).

Run: `cargo test -p tessera-js -j 2`
Expected: PASS (all existing `js_db`, `js_db_named`, `js_db_rw`, platform/event-loop tests unchanged).

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/tessera-db crates/tessera-js
git commit -m "refactor(db): extract shared tessera-db runtime"
```

---

### Task 2: WIT Package, Wasm Host Implementation and Config Plumbing

**Files:**
- Create: `crates/tessera-wasm/wit/world.wit`
- Create: `crates/tessera-wasm/wit/deps/tessera-database/database.wit`
- Create: `crates/tessera-wasm/src/database.rs`
- Modify: `crates/tessera-wasm/Cargo.toml`, `crates/tessera-wasm/src/lib.rs`, `src/host.rs`, `src/wasi.rs`
- Modify: `crates/tessera-host/src/registry.rs`
- Modify: `crates/tessera-wasm/tests/common/mod.rs`, `tests/wasi_caps.rs`, `src/host.rs` unit test config

**Interfaces:**
- Consumes: `tessera_db::{DatabaseConfig, DatabaseManager, DbMode, DbValue, DbError, DbErrorKind, MAX_RESULT_BYTES}`, `HostState`/`WasmConfig` from `tessera-wasm`.
- Produces:
  - `WasmConfig.databases: BTreeMap<String, tessera_db::DatabaseConfig>` (default empty in tests; host maps existing `[databases]` once and passes same type alias to JS and Wasm).
  - `HostState { databases: Arc<DatabaseManager>, request_cancel: CancellationToken, ... }` with `begin_request(&mut self) -> CancellationToken`; `build_host_state(config, mounts, databases)`; `RequestCancelGuard` in `host.rs`.
  - `database::DatabaseView<'a>` + generated async WIT host traits; `database::add_to_linker`; `wasi::database_view`; linker registration in `build_linker`.
  - WIT source is canonical under `crates/tessera-wasm/wit/`; fixture in Task 3 copies the same `database.wit`.

- [ ] **Step 1: Create WIT files and failing unit tests**

Create `crates/tessera-wasm/wit/deps/tessera-database/database.wit` with the exact interface from the design (package/interface/`mode`, `value`, `column`, `row`, `error`, `connection`, `transaction`, `open`; no extra interfaces). Create `crates/tessera-wasm/wit/world.wit`:

```wit
package tessera:wasm-host;

world database-imports {
  import tessera:database/database@0.1.0;
}
```

Create `crates/tessera-wasm/src/database.rs` with tests first (or add `#[cfg(test)] mod tests` in the new module) that cover:
- `wit_params_convert_and_reject_json_and_nonfinite`: `Value::Null/Boolean/Integer/Float/Text` -> matching `DbValue`; `Value::Float(NaN)`/`Float(INFINITY)`/`Value::Json(...)` -> `InvalidType`/`UnsupportedValue` as specified (WIT error `unsupported-value`).
- `json_results_map_to_typed_wit_values`: NULL->null, bool->boolean, safe int->integer, float->float, string->text, array/object->`json` compact JSON, `"9007199254740992"` string stays text; rows iterate JSON map keys into columns.
- `all_db_error_kinds_map_to_wit_error_variants`: assert each `DbErrorKind` (including `InvalidType`/`UnsupportedValue` -> unsupported-value, `ReadOnlyWrite` -> read-only-connection, `ReadOnlyTransaction` -> read-only-transaction, `NoDefault` -> no-default-connection, `Canceled` -> canceled) maps to the expected generated WIT `Error` variant.
- `wit_result_size_is_rechecked_after_conversion`: a synthetic row larger than `MAX_RESULT_BYTES` is rejected with `DbErrorKind::ResultTooLarge`; a small row passes.
Run `cargo test -p tessera-wasm --lib -j 2` and confirm failure (missing module/types) before implementing.

- [ ] **Step 2: Implement WIT bindings, resource host and conversions**

In `crates/tessera-wasm/src/database.rs`:
- Define `bindgen!({ path: "wit", world: "database-imports", imports: { default: async }, with: { "tessera:database/database.connection": crate::database::DbConnectionResource, "tessera:database/database.transaction": crate::database::DbTransactionResource } })` (adjust import paths/signatures to the generated code; do not modify WIT semantics).
- `DbConnectionResource { name: String, mode: DbMode, active_tx: Arc<Mutex<Option<u64>>> }`; `DbTransactionResource { manager: Arc<DatabaseManager>, tx_id: u64, active_tx: Arc<Mutex<Option<u64>>> }`; implement `Drop for DbTransactionResource` to `cancel_transaction(tx_id)` and clear `active_tx` if it still equals `tx_id`.
- `DatabaseView<'a> { databases: &'a Arc<DatabaseManager>, cancel: &'a CancellationToken, table: &'a mut ResourceTable }`; implement generated `Host`, `HostConnection`, `HostTransaction` async traits (using `#[async_trait::async_trait]` if required by generated traits). Do not hold a `ResourceTable` borrow across `.await`: clone resource fields/manager/cancel, await manager, then re-borrow for reply/table pushes.
- `open`: resolve `name` through `manager.resolve_connection_name(name.as_deref())`, push connection resource with requested `Mode` -> `DbMode`.
- Connection `query`/`exec`: validate/convert WIT params, call manager `query(Some(&name), mode, sql, params, &cancel)` / `exec(...)`, convert rows to WIT `Row` with sorted columns or affected count; enforce WIT result size check; map errors to generated WIT errors.
- Connection `begin-transaction`: `mode == Read` -> `ReadOnlyTransaction`; check active_tx -> `NestedTransaction`; allocate tx id, call `manager.begin_transaction(&name, tx_id, 0, &cancel)`, store active_tx and push transaction resource. On begin error ensure no resource pushed/active state cleared.
- Transaction `query`/`exec`: call manager `transaction_operation(tx_id, &DbOperationSpec::Raw/Exec { sql, args }, &cancel)`; map results/errors; on `Canceled`/`TransactionClosed` clear active_tx; ordinary SQL error keeps tx active.
- `commit`/`rollback`: call manager commit/rollback methods; always clear active_tx for that tx in both Ok/Err cases; map result. Host trait `drop` for resources deletes via `ResourceTable::delete` (triggering Rust `Drop` for transaction rollback); map missing resource to `TransactionClosed` for tx and `OperationFailed`/trap-style error for connection.
- Expose `pub(crate) fn add_to_linker` using generated interface `add_to_linker` with `HasData` impl for `DatabaseView` and a `database_view` function in `wasi.rs` reading `HostState { databases, request_cancel, table, .. }`.

- [ ] **Step 3: Wire config, worker manager, request cancellation and linker**

- `crates/tessera-wasm/src/lib.rs`: add `pub databases: BTreeMap<String, tessera_db::DatabaseConfig>` to `WasmConfig`; add `tessera-db = { path = "../tessera-db" }` dependency; add `mod database;`.
- `crates/tessera-host/src/registry.rs`: build the mapped `BTreeMap<String, JsDatabaseConfig>` (`JsDatabaseConfig` is alias to shared `DatabaseConfig`) once from `loaded.config.databases`; pass it to JS branch and to Wasm `WasmConfig.databases`; keep DSN redaction/no config changes.
- Update all `WasmConfig` test constructors (`tests/common/mod.rs`, `tests/wasi_caps.rs`, `host.rs` test) with `databases: Default::default()`.
- `host.rs`: create `let databases = Arc::new(DatabaseManager::new(config.site_id.clone(), config.databases.clone(), rt.handle().clone()));` after worker `rt` is built; thread `&databases` through `instantiate`, `instantiate_with_timeout`, `process_request` into `build_host_state`. In `build_linker`, register `crate::database::add_to_linker(&mut linker, database_view)` after keyvalue. In `handle_request`, call `HostState::begin_request()` to install a fresh token and wrap it in a `RequestCancelGuard`; cancel when request returns an error or future is dropped on timeout, disarm only on successful completion so resources/tx from successful requests remain usable; do not cancel the token merely because the request future returns Ok.
- `wasi.rs`: add `databases` and `request_cancel` fields to `HostState`; `begin_request(&mut self) -> CancellationToken` replaces the token and returns a clone; `build_host_state` accepts `Arc<DatabaseManager>` and creates a fresh cancellation token; add `database_view` accessor; nothing changes for WASI/env/fs/http/keyvalue behavior.
- Run `cargo test -p tessera-wasm --lib -j 2` and `cargo check -p tessera-host --all-targets -j 2` (or targeted tests) to verify WIT bindgen compiles and existing Wasm tests remain green.

- [ ] **Step 4: Commit**

```bash
git add Cargo.toml Cargo.lock crates/tessera-wasm crates/tessera-host
git commit -m "feat(wasm): add tessera database WIT host and config plumbing"
```

---

### Task 3: Guest Fixture and Wasm Integration Tests

**Files:**
- Modify: `crates/tessera-wasm/tests/fixtures/guest/wit/world.wit`
- Create: `crates/tessera-wasm/tests/fixtures/guest/wit/deps/tessera-database/database.wit` (copy of canonical WIT)
- Modify: `crates/tessera-wasm/tests/fixtures/guest/src/lib.rs`
- Rebuild (commit binary): `crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm`
- Create: `crates/tessera-wasm/tests/wasi_db.rs`
- Modify: `crates/tessera-host/src/registry.rs` (add host-to-Wasm config integration test)

**Interfaces:**
- Consumes: canonical WIT from Task 2, `WasmConfig.databases` from Task 2, existing guest fixture helpers (`read_body`, `query_param`, `respond`, `wasi_http_guest.wasm`), existing `tests/common` helpers.
- Produces: guest WIT world `fixture:host/database-imports`; DB fixture routes; integration test coverage; rebuilt guest binary.

- [ ] **Step 1: Extend guest fixture**

Copy canonical `database.wit` to `tests/fixtures/guest/wit/deps/tessera-database/database.wit`; add to `tests/fixtures/guest/wit/world.wit`:

```wit
world database-imports {
  import tessera:database/database@0.1.0;
}
```

In fixture `src/lib.rs` add:
- `mod database_imports { wit_bindgen::generate!({ path: "wit", world: "fixture:host/database-imports", generate_all, }); }` (use generated module/resource/method names as emitted).
- `thread_local!` state with `RefCell<DbState>` containing `BTreeMap<String, Connection>` and `BTreeMap<String, Transaction>`; helper to format WIT values as `name=value` columns sorted by column name, rows joined by `\n`, values `null`, `bool:<v>`, `int:<v>`, `float:<v>`, `text:<text>`, `json:<text>`; helper `db_error_code(&Error) -> &'static str` returning WIT kebab-case names; helper `query_params(query, key)` collecting repeated params; helper parse typed param strings (`null`, `bool:true`, `bool:false`, `int:<i64>`, `float:<f64>`, `text:<rest>`, `json:<rest>`).
- Routes handled before generic `/echo`:
  - `POST /db-open?slot=<slot>[&name=<name>][&mode=auto|read|write]`: call generated `open` (`name` absent -> None; mode default Auto); on Ok store connection in slot and respond `ok`; on Err respond 200 `err:<code>`.
  - `POST /db-query?slot=<slot>&p=...` (body = SQL): call connection `query(&sql, &params)`; Ok -> formatted rows; Err -> `err:<code>`.
  - `POST /db-exec?slot=<slot>&p=...` (body = SQL): call connection `exec`; Ok -> affected count decimal; Err -> `err:<code>`.
  - `POST /db-begin?slot=<slot>&tx=<txSlot>`: call connection `begin-transaction`; on Ok store tx and `ok`; Err -> `err:<code>`.
  - `POST /db-tx-query?tx=<txSlot>&p=...` (body = SQL) and `POST /db-tx-exec?tx=<txSlot>&p=...` (body = SQL).
  - `POST /db-tx-commit?tx=<txSlot>`, `POST /db-tx-rollback?tx=<txSlot>`, `POST /db-tx-drop?tx=<txSlot>` (remove resource from map; drop triggers rollback; respond `ok`).
  - `POST /db-close?slot=<slot>` (remove connection resource; respond `ok`).
  - Missing fixture arg/unknown slot -> 400 `missing arg`; SQL is plain body; query params are plain ASCII in tests.

Rebuild and copy:

```bash
cargo build --manifest-path crates/tessera-wasm/tests/fixtures/guest/Cargo.toml --target wasm32-wasip2 --release --target-dir target
cp target/wasm32-wasip2/release/wasi_http_guest.wasm crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm
```

Do not commit `tests/fixtures/guest/Cargo.lock` or `tests/fixtures/guest/target`.

- [ ] **Step 2: Add Wasm integration tests and verify RED/GREEN**

Create `crates/tessera-wasm/tests/wasi_db.rs` with helper `cfg_with_dbs(dir, timeout_ms, dbs: Vec<DatabaseConfig>)` using `tessera_wasm::WasmConfig { databases, ..cfg(dir, timeout_ms) }` and `write_fixture`. Write and run these tests:

1. `sqlite_crud_connections_modes_and_value_mapping`:
   - temp SQLite `main.db`; config default `main` with `file:<path>?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`.
   - open default (`/db-open?slot=main` -> `ok`), create table via `/db-exec`, insert via params (`p=text:a`, `p=text:alpha`, `p=int:7`, `p=float:1.5`, `p=null`) -> body `1`; query with `p=text:a` -> expected sorted line `id=text:a,name=text:alpha,n=int:7,note=null,score=float:1.5`; query big literal `SELECT 9007199254740992 AS big` -> `big=text:9007199254740992`; query `SELECT CAST(X'FF61' AS BLOB) AS b` -> `b=text:\u{fffd}a`; query params `p=json:{"a":1}` and `p=float:NaN` -> `err:unsupported-value`; invalid SQL containing `SECRET_MARKER_SQL` -> `err:operation-failed` and response does not contain marker.
   - config with `main` + `other` SQLite files and no default? Use separate runtime with `main` default and `other` named; open `/db-open?slot=main`, exec in main; `/db-open?slot=other&name=other`, exec different; queries see only own rows; `/db-open?slot=missing&name=missing` -> `err:not-found`; runtime with two non-default connections: `/db-open?slot=main` -> `err:no-default-connection`, named open works.
   - read/write modes: open `slot=ro&name=main&mode=read` -> query works, `/db-exec?slot=ro` -> `err:read-only-connection`, `/db-begin?slot=ro&tx=ro` -> `err:read-only-transaction`; open `slot=rw&name=main&mode=write` -> query sees primary data.
   - read DSN routing/fallback: configure `main` with a valid secondary SQLite file containing a distinct marker plus a broken read DSN (e.g. `file:?mode=ro`); opening in `auto` mode and querying returns the read replica marker, while `mode=write` returns the primary marker; when all read DSNs are broken, `auto` falls back to primary.
   - security config boundary: `/settings?key=main.dsn` (or any settings key) returns empty/not found, confirming DSNs are not exposed through `wasi:config/store`.

2. `transactions_lifecycle_and_errors`:
   - create table; open connection; begin tx, tx-exec insert `a`, tx-query sees row, commit -> `ok`, connection query sees row; tx-query/commit after commit -> `err:transaction-closed`.
   - begin tx2 insert `b`, rollback -> `ok`, verify absent; tx operations after rollback -> `transaction-closed`.
   - begin tx3 insert `c`, `/db-tx-drop?tx=tx` -> `ok`, poll connection query until `c` absent (timeout ~500ms) proving drop rollback.
   - begin tx4 insert `d`, try `/db-begin?slot=main&tx=tx2` while tx4 active -> `err:nested-transaction`; rollback tx4; verify absent.
   - tx SQL error (`NOT VALID SQL`) -> `err:operation-failed`; tx stays active (rollback succeeds and tx closed).
   - transaction resources can span requests: begin in one request, tx-exec in another, commit in a third, then verify row.
   - trap rollback: begin tx, insert `ghost`, call `/trap` expecting `RuntimeError::Failed`; next request re-open connection (state reset) and query verifies `ghost` absent.

3. `timeout_cancels_inflight_db_work_and_rolls_back`:
   - runtime timeout `150ms`; create table; open connection; slow query body `WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM cnt WHERE x < 60000) SELECT abs(CASE WHEN x = 60000 THEN -9223372036854775808 ELSE x END) FROM cnt` via `/db-query` -> `Err(RuntimeError::Timeout)` within < 900ms; next quick `/db-open` + query works.
   - begin tx, tx-exec inserts `ghost_timeout`, then `/hang` request -> `Timeout`; after rebuild/reopen verify `ghost_timeout` absent; subsequent query works. Also assert timeout while tx is active (e.g., tx-query slow SQL) returns `Timeout` and row rolled back.

4. `instances_are_isolated_and_unconfigured_reports_errors`:
   - two runtimes with separate SQLite files and distinct site ids: A inserts key/value row and B query returns empty; B inserts different value; A still sees own value.
   - runtime with empty `databases`: `/db-open?slot=main` -> `err:no-default-connection`; `/db-open?slot=x&name=x` -> `err:not-found`.

Run `cargo test -p tessera-wasm --test wasi_db -j 2`; fix host/fixture issues until all pass. Also run existing `cargo test -p tessera-wasm -j 2` (WASI/keyvalue/core regression).

- [ ] **Step 3: Verify host `[databases]` mapping to Wasm**

Add a test in `crates/tessera-host/src/registry.rs` tests (using existing `test_config`, disk site helpers, and `wasi_http_guest.wasm` fixture path) that writes a Wasm site `site.toml` with `[databases.main] driver = "sqlite" dsn = "file:<tmp>/host.db"` and `index.wasm` copied from the fixture, scans registry, resolves/sends a request through existing router/slot helpers to `/db-open?slot=main`, `/db-exec`, `/db-query`, asserting expected row; ensures `tessera-host` forwards DB config to Wasm. Run `cargo test -p tessera-host -j 2`.

- [ ] **Step 4: Commit**

```bash
git add crates/tessera-wasm/tests/fixtures crates/tessera-wasm/tests/wasi_db.rs crates/tessera-host
git commit -m "test(wasm): cover database WIT guest and lifecycle behavior"
```

---

### Task 4: README Documentation and Full Workspace Verification

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: verified `tessera:database@0.1.0` behavior and tests from Tasks 1–3.
- Produces: updated Wasm database documentation and final verified workspace.

- [ ] **Step 1: Update README**

Update README Wasm/database sections:
- Feature summary/database section: state JS `app.db` and Wasm `tessera:database@0.1.0` share the extracted `tessera-db` SQLite/MySQL/PostgreSQL runtime; `[databases.<name>]` applies to both; remove/qualify the old “Wasm 站点没有 `app.db`” sentence to say Wasm has no JS `app.db` object and instead uses the WIT interface.
- Wasm 标准 WASI/能力 section add a `tessera:database@0.1.0` bullet: `open(name?, mode)`, `query`/`exec`, transactions; `auto`/`read`/`write`; default/named connections; default connection rules; read replica fallback/fallback primary; read-only restrictions; typed values and JSON variant; SQL + transactions only (no JS chainable query builder).
- Limits/errors/lifecycle: 64 concurrent operations, 16 MiB result; fixed error variants no DSN/SQL/params/rows; per-request `runtime_timeout` cancellation; transaction drop/trap/rebuild rollback; pools shared per worker across instance rebuilds; DSN host-only and not exposed to `wasi:config/store`.
- Add minimal guest usage snippet showing `wit_bindgen::generate!` with `tessera:database@0.1.0` and calls `open`, `query`, `exec`, `begin-transaction`/`commit`.
- Update tech stack line to mention `tessera-db`.

- [ ] **Step 2: Full verification**

Run:
```bash
cargo test -p tessera-db -j 2
cargo test -p tessera-js -j 2
cargo test -p tessera-wasm -j 2
cargo test --workspace -j 2
cargo check --workspace --all-targets -j 2
rg -n "tessera:database|tessera-db|app.db" README.md
git status --short --branch
```
Expected: all cargo commands exit 0; README documents the interface/limits; working tree shows only `README.md` modified plus pre-existing untracked `sites/inkos/`.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: document wasm database WIT support"
```
