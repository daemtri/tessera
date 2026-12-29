# JS Database Runtime (Complete `app.db`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the synchronous minimal `app.db` with a complete async database runtime supporting SQLite (Turso), MySQL/PostgreSQL (sqlx), query builder/raw/exec/transactions, named connections, read/write splitting, pool lifecycle, and event-loop cancellation.

**Architecture:** Database logic lives in `crates/tessera-js/src/db/` (no new crate): query/value layers, a lightweight pool over Turso/sqlx single connections, a `DatabaseManager` for lazy pools/routing, per-transaction Tokio actors, and a Boa bridge (`WorkerEvent::DbComplete`) integrated with the existing multi-operation site event loop. Host passes the complete `[databases.<name>]` map; Wasm is untouched.

**Tech Stack:** Rust edition 2024, turso 0.9, sqlx 0.9 (`runtime-tokio`, `tls-rustls-ring-webpki`, `mysql`, `postgres`), tokio, tokio-util CancellationToken, Boa 0.22, serde_json, tracing.

**Spec:** `docs/superpowers/specs/2026-12-29-js-database-runtime-design.md`

## Global Constraints

- Branch `js-database-runtime`; do not commit untracked `sites/inkos/`.
- Pure Rust, no environment-variable config, no `unsafe`; DSNs continue to come only from `site.toml` `[databases.<name>]`.
- Do not modify `tessera-wasm` behavior; Wasm sites have no `app.db`.
- Never expose DSN, username/password, SQL text, bound parameter values, row contents, or raw driver error text in JS errors or logs; `DatabaseConfig`/`JsDatabaseConfig` Debug must be redacted.
- Site load/runtime creation must not connect to databases; pools/connections are lazy; failed initialization is not cached.
- Max 64 in-flight DB requests per site; max serialized database result 16 MiB; all operations bound by operation `runtime_timeout`/cancellation.
- SQLite/MySQL placeholders `?`; PostgreSQL placeholders `$1..$n`; `raw`/`exec` SQL is never rewritten; builder-generated SQL uses native placeholders.
- `app.db` is `undefined` when no databases are configured; existing `app.db.exec`/`table(...).create`/`.where(...).delete` usage must keep working.
- Tests use local SQLite/tempdir only; no real MySQL/PostgreSQL connections this round; run `cargo test --workspace -j 2` (or default if stable) and `cargo check --workspace --all-targets -j 2` before completion.

## Review Focus

1. A waiting database operation (lock wait, pool wait, pending transaction callback) must not block other requests/timers, and timeout/shutdown must cancel it without late JS callbacks or connection reuse.
2. Read routing must round-robin replicas, try all on failure, fall back to primary with safe WARN, stop on cancellation, and never route writes/transactions to replicas; `read` handles reject writes/`exec`/`transaction`.
3. Transactions must commit/rollback correctly (sync/async callbacks, errors, nested rejection, stale tx, cancellation), atomic multi-row create must roll back fully, and failed/canceled connections must be discarded.
4. SQL generation/placeholder validation/row conversion must be correct across the three drivers (Postgres renumbering, identifier quoting, `__proto__` safety, safe-integer/decimal/bytes/time/JSON mapping) and SQLite DSN pragmas/read-only behavior must work.
5. Errors/logs must never leak secrets (DSN/SQL/params/rows/driver text/config Debug), and host reload/shutdown must pass full database config and close/cancel old pools/tasks correctly.

---

### Task 1: Database Config Plumbing and Redaction

**Files:**
- Modify: `crates/tessera-js/src/lib.rs`, `crates/tessera-js/src/context.rs`, `crates/tessera-js/src/module.rs`, `crates/tessera-host/src/registry.rs`, `crates/tessera-config/src/site.rs`
- Modify: `crates/tessera-js/tests/common/mod.rs`, `crates/tessera-js/tests/proxy.rs`, `crates/tessera-js/tests/js_db.rs`, other tests constructing `JsConfig` as needed

**Interfaces:**
- Consumes: existing `SiteConfig.databases: BTreeMap<String, DatabaseConfig>` and existing minimal SQLite runtime (temporarily keep it working).
- Produces:
  - `JsDatabaseConfig { name: String, driver: String, dsn: String, read_dsns: Vec<String>, default: bool, max_open_conns: u32, max_idle_conns: u32, conn_max_lifetime: Duration, conn_max_idle_time: Duration }` with manual redacted `Debug` (`dsn`/`read_dsns` print `<redacted>`).
  - `JsConfig.databases: BTreeMap<String, JsDatabaseConfig>` replacing `database: Option<JsDatabaseConfig>`.
  - Transitional `HostState.database` set to the default connection from `JsConfig.databases` (or single connection if marked default) so existing minimal DB tests remain green until Task 7 replaces them.
  - Redacted `Debug` for `tessera_config::DatabaseConfig` (`dsn`, `read_dsns` redacted).

- [ ] **Step 1: Write failing tests**
  - In `crates/tessera-config/src/site.rs` tests: `database_debug_is_redacted` builds a `DatabaseConfig`/site with `dsn="postgres://u:SECRET@h/db"` and `read_dsns=["mysql://r:READSECRET@h/db"]`, asserts `format!("{:?}", config)` contains `<redacted>` and neither secret. In `crates/tessera-js/src/lib.rs` tests (or `tests/js_db.rs`), assert `format!("{:?}", JsDatabaseConfig { ... })` also redacts `dsn`/`read_dsns`.
  - In `crates/tessera-js/tests/proxy.rs`/`common/mod.rs`: update test config constructors to `databases: BTreeMap::new()` / helper `cfg_with_db` creates one named `"main"` default `JsDatabaseConfig` with all fields and default pool values.
  - Existing `js_db.rs` tests must continue passing through transitional default wiring.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-config database_debug_is_redacted`
Expected: FAIL (no manual redacted Debug / test not present).

- [ ] **Step 3: Implement**
  - Extend `JsDatabaseConfig`, manual redacted `Debug`, update `JsConfig`, update `HostState::new` transitional default selection, update `tessera-host/src/registry.rs::spawn_slot_runtime` to map every `loaded.config.databases` entry (name/driver/dsn/read_dsns/default/pool durations).
  - Add manual redacted `Debug` for `DatabaseConfig` (keep PartialEq/Clone).
  - Update all test constructors (`database: ...` → `databases` map).
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-config && cargo test -p tessera-js --test js_db -j 2 && cargo check --workspace --all-targets -j 2`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-config/src/site.rs crates/tessera-js/src/{lib.rs,context.rs,module.rs} crates/tessera-host/src/registry.rs crates/tessera-js/tests
git commit -m "feat(db): pass full named database config to js runtime"
```

---

### Task 2: DB Errors, Values, and Query Builder

**Files:**
- Create: `crates/tessera-js/src/db/mod.rs`, `crates/tessera-js/src/db/error.rs`, `crates/tessera-js/src/db/value.rs`, `crates/tessera-js/src/db/query.rs`
- Modify: `crates/tessera-js/src/lib.rs` (`mod db;`)

**Interfaces:**
- Consumes: spec §4.3-§5.1.
- Produces:
  - `db/error.rs`: `DbErrorKind` enum with safe messages/categories (`InvalidType`, `InvalidArgument`, `NotFound`, `NoDefault`, `NotAvailable`, `ReadOnlyWrite`, `ReadOnlyTransaction`, `NestedTransaction`, `TransactionClosed`, `UpdateRequiresWhere`, `DeleteRequiresWhere`, `InvalidConfig`, `ConnectionFailed`, `OperationFailed`, `ConstraintViolation`, `TooManyRequests`, `ResultTooLarge`, `UnsupportedValue`, `OperationInactive`, `Canceled`), `DbError { kind: DbErrorKind }`, `message()`, `is_type_error()`, `category()`.
  - `db/value.rs`: `DbValue::{Null, Bool(bool), Int(i64), Float(f64), Text(String)}`; `from_json_scalar(&JsonValue) -> Result<DbValue, DbError>`; JSON scalar conversion and safe integer/decimal/bytes/float helpers.
  - `db/query.rs`: `DriverKind::{Sqlite, MySql, Postgres}` with `quote_ident`, `placeholder(index)`; `DbMode::{Auto, Read, Write}` (serde camelCase); `QuerySpec`, `WhereSpec`, `DbOperationSpec` (serde-tagged structs for bridge); `SqlStatement { sql: String, params: Vec<DbValue> }`; `render_operation(driver: DriverKind, mode: DbMode, spec: &DbOperationSpec) -> Result<SqlStatement, DbError>`; placeholder scanner/validator skipping SQL strings, quoted identifiers, and comments; row column-name safe insertion helper `insert_own_property`.

- [ ] **Step 1: Write failing unit tests** in `db/query.rs` `#[cfg(test)] mod tests`:
  - `query_builder_quotes_identifiers_and_placeholders_per_driver`: find/first/count/pluck/select/order/limit/offset for SQLite/MySQL/Postgres; `table` with `main.items`; MySQL backticks vs double quotes; `where` object (`{id:"a", note:null}` -> `"id" = ? AND "note" IS NULL`); multiple where accumulation; update/delete placeholders/arg order; create single-row column order; `limit(0)`/`offset(0)`.
  - `postgres_where_clauses_are_validated_and_renumbered`: two clauses each `$1` with args are emitted as `$1` then `$2/$3`; `update` where `$1` renumbered after SET params; `$` inside string literal/comment ignored; non-contiguous/out-of-range placeholders rejected.
  - `invalid_inputs_and_unsupported_values_are_rejected`: invalid table/column/pluck/select identifiers; empty where clause; `?` count mismatch; null/non-scalar param; update/delete missing where; empty create rows/object; NaN/Infinity JSON not scalar; `raw`/`exec` empty SQL rejected; raw/exec SQL never rewritten.
  - `safe_property_insertion_handles_proto`: inserting column `__proto__` creates own property without mutating prototype; safe result object round-trips via `serde_json::Value`.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --lib db::query`
Expected: FAIL (module missing).

- [ ] **Step 3: Implement**
  - Implement error kinds/messages `is_type_error` per spec §4/§6.2; `InvalidType` message `unsupported database value` (TypeError) or field-safe `invalid database argument`; keep exact spec messages for read-only/transaction/where/limits.
  - Implement `DbValue::from_json_scalar`; booleans/numbers/strings/null; reject arrays/objects/non-finite.
  - Implement SQL token scanner for placeholder validation; identifier validation/quoting; builders per spec §4.3/§5.1; `create` single-row rendering; `update` SET before WHERE; `raw`/`exec` SQL untouched; empty SQL/params validation.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --lib db::query`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src/lib.rs crates/tessera-js/src/db crates/tessera-js/Cargo.toml Cargo.lock
git commit -m "feat(db): add error, value, and SQL query builder layers"
```

---

### Task 3: Lightweight Pool and SQLite/Turso Driver

**Files:**
- Create: `crates/tessera-js/src/db/pool.rs`, `crates/tessera-js/src/db/sqlite.rs`
- Modify: `crates/tessera-js/src/db/mod.rs`, `crates/tessera-js/Cargo.toml` (ensure `tokio-util`, `async-trait`, `turso` deps)

**Interfaces:**
- Consumes: `DbError`, `DriverKind`, `DbValue`.
- Produces:
  - `pool.rs`: `PoolConfig { max_open: usize, max_idle: usize, max_lifetime: Duration, max_idle_time: Duration }`; `trait PoolFactory: Send + Sync + 'static { type Conn: Send + 'static; async fn create(&self) -> Result<Self::Conn, DbError>; fn is_usable(&self, conn: &Self::Conn) -> bool; }` (via `async_trait`); `Pool<F: PoolFactory>` with `new(config, factory)`, `async fn acquire(&self, cancel: &CancellationToken) -> Result<PooledConn<F>, DbError>`; `PooledConn<F>` with `conn_mut(&mut self) -> &mut F::Conn`, `release(self)`; dropped without `release()` destroys connection/discards permit, never returns to idle.
  - `sqlite.rs`: `parse_sqlite_dsn(dsn: &str) -> Result<SqliteDsn, DbError>` (path, `mode=ro`, `_pragma` pairs; reject unknown/invalid params with `InvalidConfig`); `SqliteConn { connection: turso::Connection }`; `create_sqlite_pool(dsn: &str, read_only_pool: bool, config: PoolConfig) -> Arc<Pool<SqliteFactory>>` (construction cheap/no I/O; DSN parse and connect errors surface via acquire `ConnectionFailed`/`InvalidConfig`, never cached); `async fn sqlite_query(conn: &mut SqliteConn, sql: &str, params: &[DbValue]) -> Result<Vec<Map<String, JsonValue>>, DbError>`; `async fn sqlite_execute(conn: &mut SqliteConn, sql: &str, params: &[DbValue]) -> Result<u64, DbError>`; row conversion per spec §5.1 (NULL/bool/int/safe-int string/float/bytes lossy/unsupported).
  - Read-only pools apply `PRAGMA query_only = ON` and reject-connection if setup fails.

- [ ] **Step 1: Write failing unit tests**
  - In `db/sqlite.rs` tests: `sqlite_dsn_parse_and_pragmas`: parse production-like `file:/tmp/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`, `mode=ro`, reject unknown/invalid pragma; real temp SQLite file via Turso: create table/insert/query/execute rowsAffected, null/bool/int/float/text/bytes mapping, constraint violation mapping, read-only pool rejects write (`ReadOnly`/`ReadOnlyWrite`), invalid DSN returns safe error without echoing DSN.
  - In `db/pool.rs` tests (use temp SQLite factory): `pool_enforces_max_open_idle_and_expiry`: max_open=1 serializes two acquires; cancel while waiting returns `Canceled` promptly; released connection reused while under max_idle; excess idle closed; expired idle/lifetime not reused; dropped/error conn not reused; failed create not cached (next acquire retries).
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --lib db::`
Expected: FAIL (pool/sqlite modules missing).

- [ ] **Step 3: Implement**
  - Implement pool with semaphore permits, idle queue storing created/last-used timestamps, lazy factory create; `PooledConn::drop` discards underlying connection unless `release` called; acquire wrapped in `tokio::select!` with cancellation.
  - Implement SQLite DSN parser/pragma execution on each new connection; Turso `Builder::new_local(path)`/`read_only`, `PRAGMA query_only=ON`; parameter conversion `DbValue -> turso::Value`; create connection errors as `ConnectionFailed`, malformed DSN as `InvalidConfig`, constraints/readonly mapping; no raw error text.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --lib db::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src/db crates/tessera-js/Cargo.toml Cargo.lock
git commit -m "feat(db): add cancellable pool and SQLite Turso driver"
```

---

### Task 4: MySQL/PostgreSQL sqlx Drivers

**Files:**
- Create: `crates/tessera-js/src/db/mysql.rs`, `crates/tessera-js/src/db/postgres.rs`, optionally `crates/tessera-js/src/db/sqlx_common.rs`
- Modify: `crates/tessera-js/src/db/mod.rs`, `crates/tessera-js/Cargo.toml` (add `sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "tls-rustls-ring-webpki", "mysql", "postgres", "json", "time"] }`; adjust features only if required by compiled APIs)

**Interfaces:**
- Consumes: `Pool`, `PoolFactory`, `PoolConfig`, `DbError`, `DbValue`, `DriverKind`.
- Produces:
  - `mysql.rs`: `MySqlConn` wrapping a single `sqlx::MySqlConnection`; `MySqlFactory` implementing `PoolFactory`; `create_mysql_pool(dsn: &str, read_only_pool: bool, config: PoolConfig) -> Arc<Pool<MySqlFactory>>` (lazy parse/connect); `async fn mysql_query(conn: &mut MySqlConn, sql: &str, params: &[DbValue]) -> Result<Vec<Map<String, JsonValue>>, DbError>`; `async fn mysql_execute(...) -> Result<u64, DbError>`; read-only setup `SET SESSION TRANSACTION READ ONLY` on new read-pool connections; safe error classification.
  - `postgres.rs`: analogous `PgConn`, `PgFactory`, `create_postgres_pool`, `postgres_query`, `postgres_execute`; read-only setup `SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY`; placeholder SQL passed untouched; safe error classification.
  - Shared row/value decoding helpers in `sqlx_common.rs` as needed; parameter binding supports null/bool/i64/f64/text with no value/SQL text in errors.

- [ ] **Step 1: Write failing unit tests**
  - `driver_sql_and_error_mapping_unit_tests`: assert read-only session SQL constants, `DbErrorKind` classification from representative sqlx errors/strings (connection/constraint/read-only/other) without leaking raw text; `DbValue` to bind mapping helpers; MySQL/Postgres DSN lazy construction does not connect or panic; pool creation with invalid DSN/URL fails safely on acquire (no secret echo).
  - Compile-level tests prove `create_mysql_pool`/`create_postgres_pool` and query/execute functions compile with `tessera-js` features; no live server required.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --lib db::mysql --lib db::postgres` (or `cargo test -p tessera-js --lib db::` if one filter)
Expected: FAIL (modules missing).

- [ ] **Step 3: Implement**
  - Add sqlx dependency/features; parse DSN lazily in factory create (`MySqlConnectOptions`/`PgConnectOptions` from str or `Connection::connect` per sqlx 0.9 API); create/ping single connection; read-only session statement on read pools; map sqlx errors to safe `DbError` kinds (constraint/connection/read-only/other).
  - Implement dynamic parameter binding and row decoding for common SQL types mapped per spec §5.1 (null/bool/int/safe integer/decimal/float/bytes/time/JSON/unsupported); use column type info/driver metadata; never include raw driver error/SQL/values in `DbError`.
  - Ensure `cargo check --workspace --all-targets -j 2` builds on Windows/workspace.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --lib db:: -j 2 && cargo check --workspace --all-targets -j 2`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/db
git commit -m "feat(db): add MySQL and PostgreSQL sqlx drivers"
```

---

### Task 5: DatabaseManager Operations, Lazy Pools, and Read/Write Routing

**Files:**
- Modify: `crates/tessera-js/src/db/mod.rs`, `crates/tessera-js/src/db/{sqlite.rs,mysql.rs,postgres.rs}` as needed
- Create: `crates/tessera-js/src/runtime.rs` (extract shared runtime helper from `builtins/http.rs`); modify `crates/tessera-js/src/lib.rs`, `crates/tessera-js/src/builtins/http.rs`

**Interfaces:**
- Consumes: config map `JsDatabaseConfig`, query builder/render, driver pools/query/execute, `DbError`.
- Produces:
  - `runtime::shared() -> Result<&'static tokio::runtime::Runtime, ()>` (used by HTTP and DB; update `builtins/http.rs` to use it).
  - `DbCompletion { op_id: u64, request_id: u64, result: Result<serde_json::Value, DbError> }` (Send, pure struct; worker event wiring arrives in Task 6).
  - `DatabaseManager::new(site_id: String, configs: BTreeMap<String, JsDatabaseConfig>) -> Self` (lazy, no I/O); `has_connection(&str)->bool`, `has_default()->bool`, `connection_names()->Vec<String>`, `default_connection_name()->Option<String>`.
  - `async fn DatabaseManager::execute_operation(&self, connection: &str, mode: DbMode, spec: &DbOperationSpec, cancel: &CancellationToken) -> Result<serde_json::Value, DbError>`:
    - supports find/first/count/pluck/single-row create/update/delete/raw/exec; `create` with array handled in Task 6 (Task 5 may return error for array until Task 6 adds atomic batch).
    - lazy `OnceCell`/pool slots per named connection/read DSN; failed pool init not cached; read routing per spec §5.3 (round-robin, try all, WARN fallback primary, stop on cancel); mode read rejects write/exec with `ReadOnlyWrite`; write mode forces primary; result JSON serialization >16 MiB -> `ResultTooLarge`; error mapping.
  - Task 6 adds `start_operation`, transaction/multi-row methods; keep struct extensible. Task 5 tests call `execute_operation` directly on a Tokio test runtime.

- [ ] **Step 1: Write failing unit tests** in `db/mod.rs` tests using temp SQLite files:
  - `manager_executes_operations_and_converts_rows`: SQLite primary file; execute find/first/count/pluck/select/order/limit/offset/raw/update/delete/exec/single create; verify rowsAffected, nulls, bool/int/float/string, safe-int/unsupported errors; result >16 MiB (store/select a 17 MiB text) returns `ResultTooLarge`.
  - `manager_read_routing_round_robin_failover_fallback_and_cancel`: primary + two read SQLite files with distinct marker rows; read operations round-robin markers; invalid read DSN skipped; all read DSNs invalid -> fallback primary + captured WARN contains site/connection/driver/category but no DSN/SQL/params; write/exec/write mode always primary; read mode rejects writes/exec; cancellation during a read prevents retry/fallback.
  - `manager_pools_are_lazy_and_failures_retry`: manager creation with nonexistent/invalid SQLite DSN does nothing; first failing operation errors safely; after file becomes valid/created later operation succeeds (failure not cached); named missing connection returns NotFound.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --lib db::tests`
Expected: FAIL (manager missing).

- [ ] **Step 3: Implement**
  - Extract `runtime::shared()` (OnceLock multi-thread runtime) and update HTTP to use it.
  - Implement `DatabaseManager` connection runtime map; each named connection holds write pool slot + read pool slots with `tokio::sync::OnceCell` lazy creation (never returning/caching Err), round-robin `AtomicUsize`, site id/driver metadata.
  - Implement read/write routing, fallback WARN (`tracing::warn!` with safe fields only), cancellation selects around pool acquire/query/execute, result conversion/serialization limit, `execute_operation`.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --lib db:: -j 2 && cargo test -p tessera-js --lib http_client -j 2`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src/runtime.rs crates/tessera-js/src/lib.rs crates/tessera-js/src/builtins/http.rs crates/tessera-js/src/db
git commit -m "feat(db): add database manager with lazy pools and read routing"
```

---

### Task 6: Transactions, Transaction Actors, and Atomic Multi-Row Create

**Files:**
- Modify: `crates/tessera-js/src/db/mod.rs`, `crates/tessera-js/src/db/{sqlite.rs,mysql.rs,postgres.rs}`, `crates/tessera-js/src/worker.rs` (add `WorkerEvent::DbComplete(DbCompletion)`), `crates/tessera-js/src/context.rs` (temporary event-loop arm ignoring `DbComplete` until Task 7 wires JS bridge; keep existing arms intact)

**Interfaces:**
- Consumes: pools/acquire/query/execute per driver, `DbOperationSpec`, `render_operation`, `DbCompletion`, `WorkerEvent`.
- Produces:
  - `WorkerEvent::DbComplete(DbCompletion)` (worker event variant; Task 6 engine loop match compiles with a no-op arm noted for Task 7).
  - `TxCommand::{Operation { request_id, op_id, spec }, Commit { request_id, op_id }, Rollback { request_id, op_id }}`.
  - `DatabaseManager::start_transaction(&self, event_tx: mpsc::Sender<WorkerEvent>, op_id: u64, request_id: u64, tx_id: u64, connection: &str, cancel: CancellationToken)`: spawns per-driver transaction actor task; acquires primary connection, begins transaction, sends `WorkerEvent::DbComplete` for begin (`Ok(json!({"txId": tx_id}))`) then loops on command channel; executes commands on transaction connection; commit/rollback finishes and sends completion; errors/cancel exit and drop connection/rx.
  - `DatabaseManager::send_tx_command(&self, tx_id, command) -> Result<(), DbError>` (unknown/closed tx -> `TransactionClosed`); `cancel_transaction(&self, tx_id)`; `cancel_operation_transactions(&self, op_id)`.
  - `execute_operation` handles `Create { rows.len() > 1 }` by running all inserts inside one primary transaction (rollback on any failure) returning total rowsAffected.
  - Transaction actor tracking by `op_id`/`tx_id`; cancellation/drop discards connection (never returns to pool).

- [ ] **Step 1: Write failing unit tests** in `db/mod.rs` tests (SQLite live):
  - `transaction_commit_rollback_and_callback_commands`: start transaction with mock event channel; begin completion has txId; send Operation commands via send_tx_command on tx (insert/select/update), commit -> completion and rows persisted; rollback -> rows rolled back; SQL inside tx reads/writes primary; commit/rollback double/unknown tx returns `TransactionClosed`; rollback after an operation error works; drop/cancel tx actor drops connection and does not commit.
  - `multi_row_create_is_atomic`: create array with duplicate primary key fails constraint and inserts zero rows; valid array inserts all rows and returns total rowsAffected.
  - `transaction_cancellation_and_op_abandon`: cancel token before/during begin/operation exits actor, no commit, connection destroyed (can verify subsequent operation gets new connection); `cancel_operation_transactions` closes tx.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --lib db::tests`
Expected: FAIL (transaction methods missing / multi-row create error).

- [ ] **Step 3: Implement**
  - Add `WorkerEvent::DbComplete(DbCompletion)` in `worker.rs` and a temporary ignoring match arm in `context.rs` (DB JS bridge not wired yet; Task 7 replaces the arm with real completion handling).
  - Add per-driver transaction actor functions: SQLite uses Turso `connection.transaction().await` (or unchecked transaction with owned pooled connection), MySQL/Pg use sqlx `conn.begin().await`; keep connection inside task and execute queries via existing driver helpers on transaction; commit/rollback; on error/drop finish/rollback best-effort and drop connection.
  - Add manager tx bookkeeping map `tx_id -> TxHandle { sender, op_id, ... }`, begin spawn, send command, cancel/remove; implement multi-row create in execute_operation using driver transaction block on primary connection.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --lib db:: -j 2`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src/db crates/tessera-js/src/worker.rs crates/tessera-js/src/context.rs
git commit -m "feat(db): add transaction actors and atomic multi-row create"
```

---

### Task 7: JS Bridge and Complete `app.db` API

**Files:**
- Create: `crates/tessera-js/src/db/bridge.rs`
- Modify: `crates/tessera-js/src/{lib.rs,module.rs,context.rs,worker.rs}`, `crates/tessera-js/src/db/mod.rs`
- Modify: `crates/tessera-js/tests/common/mod.rs`, `crates/tessera-js/tests/js_db.rs`
- Remove old synchronous DB code/natives from `module.rs`/`context.rs` prelude

**Interfaces:**
- Consumes: `DatabaseManager`, `DbOperationSpec`, `DbMode`, `DbError`, `DbCompletion`, existing `HostState` current op/cancel/deadline/active op machinery, HTTP pending-promise pattern, `runtime::shared()`.
- Produces:
  - `DatabaseManager::start_operation(&self, event_tx: mpsc::Sender<WorkerEvent>, op_id: u64, request_id: u64, connection: String, mode: DbMode, spec: DbOperationSpec, cancel: CancellationToken)`: spawns on shared runtime, runs `execute_operation`, sends `WorkerEvent::DbComplete(DbCompletion)` (Task 7 replaces Task 6's temporary ignore arm with real handling).
  - `WorkerEvent::DbComplete(DbCompletion)` handling wired in worker/context; `HostState` fields for `db: Option<Rc<DatabaseManager>>`, db pending request ids per op, db in-flight count (max 64), op transaction ids/active transaction map; `HostState::set_host_current_op` remains single writer.
  - Native `__tessera_db_start(request_id, request_json)` in `db/bridge.rs` / installed via `module.rs`: parses `DbBridgeRequest::{Operation{connection,mode,spec}, BeginTransaction{connection}, TxOperation{tx_id,spec}, CommitTransaction{tx_id}, RollbackTransaction{tx_id}}`, validates current op/load stage/limits, starts manager operation/tx command, returns `undefined` (JS wrapper creates pending Promise and registers resolvers keyed request_id; native throw is converted to Promise rejection).
  - Context event loop handles `WorkerEvent::DbComplete`: ignores inactive/deadline-expired/unknown requests; settles corresponding pending JS Promise (JSON payload or `Error(message)`), drains jobs under deadline guard, advances operations; slots released and cleanup on abandon/shutdown/timeout.
  - Prelude JS API:
    - `app.db` built only when `boot` config has databases metadata (`names`, `default`), frozen; `connection(name?, options?)` factory with validation/cache/frozen handles (`name`, `mode`, `table`, `raw`, `exec`, `transaction`); default shortcuts delegate to default auto handle (sync throw if none).
    - Immutable query builder objects `table/where/select/order/limit/offset` with sync validation and spec serialization to native `DbOperationSpec` JSON; terminals return Promise via pending registry.
    - Transactions orchestrated in Promise chain: begin -> callback(tx frozen `table/raw/exec`) -> commit with callback result; callback throw/reject -> rollback and preserve error; nested tx check via op active-transaction state; stale tx rejects.
    - `__tessera_complete_db` helper/registration mirroring HTTP pending map; extend `__tessera_abandon_op` cleanup to DB pending entries/tx state.
  - Loading-stage terminal calls reject `database is only available after load`; no DB connection at site load.

- [ ] **Step 1: Write failing tests** in `js_db.rs` (adapt existing tests to new map config):
  - `default_connection_crud_query_builder_raw_and_exec`: existing CRUD flow plus find/first/count/pluck/select/order/limit/offset/raw/update/where object/where null/delete/exec rowsAffected; errors (`bad-sql`, bad table/column, nested/array values, empty rows, where-empty, missing table) reject with safe messages not containing db path/SQL/params; `app.db` undefined when no DB.
  - `load_calls_reject_and_validation_errors`: load-stage exec returns rejected Promise (site loads, no db file created); invalid mode/connection factory errors; builder sync TypeError/Error cases; terminal validation rejections (`update`/`delete` without where, empty create, non-scalar params).
  - `transactions_commit_rollback_nested_and_closed`: sync/async callback return value; callback throw/reject rolls back and preserves error; nested `conn.transaction` rejects; tx object has no transaction; old tx rejects; multi-row create atomic rollback on duplicate; concurrent requests transactions independent.
  - `limits_and_timeouts`: result >16 MiB rejects `database result exceeds limit`; 65 concurrent slow/blocked requests reject at least one with `too many concurrent database operations` (use SQLite lock/slow transaction or hold transaction actor), then slots recover; request timeout returns 504 and no late JS callback/transaction not committed; timer DB timeout logs and continues scheduling.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --test js_db`
Expected: FAIL against new API/old minimal implementation.

- [ ] **Step 3: Implement**
  - Add `DatabaseManager::start_operation` in `db/mod.rs`; replace Task 6's temporary `WorkerEvent::DbComplete` ignore arm with real handling; extend HostState with manager/pending/limits/tx tracking; integrate DB cleanup in `abandon_op`, shutdown, `cleanup_on_shutdown`, event loop `handle_db_complete` (mirror HTTP completion path including deadline/route/current op).
  - Implement `bridge.rs` native start + request parsing/validation/transaction routing; remove old `__tessera_native_db_*` globals/functions and old prelude `dbPromise/makeDbBuilder`.
  - Rewrite prelude boot database section to build `app.db` factory/builders/tx orchestration/pending registry and use boot metadata; ensure default shortcut sync throw when no default, all terminal errors reject Promise, frozen objects.
  - Ensure existing Xinfu `contact.js` pattern (exec/table.create/where.delete, schema promise) works unchanged.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test js_db -j 2 && cargo test -p tessera-js -j 2`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src crates/tessera-js/tests/common/mod.rs crates/tessera-js/tests/js_db.rs
git commit -m "feat(db): expose async app.db API through event loop bridge"
```

---

### Task 8: Named Connections, Read/Write Splitting, Host Lifecycle, and Redaction

**Files:**
- Create: `crates/tessera-js/tests/js_db_named.rs` (or extend `js_db.rs`), `crates/tessera-js/tests/js_db_rw.rs`, `crates/tessera-host/tests/host_db.rs`
- Modify: batch field fixes in `crates/tessera-js/src/db/*` and `context.rs` exposed by tests as needed

**Interfaces:**
- Consumes: complete `app.db` API, `DatabaseManager` read routing/pools/transactions, host `JsConfig.databases` plumbing, host reload/shutdown lifecycle.
- Produces: regression tests and any scoped fixes for named connections, modes, read replicas/fallback/log redaction, host multi-database config, reload/shutdown.

- [ ] **Step 1: Write failing tests**
  - `js_db_named.rs`: two SQLite files meaningful data; `app.db.connection("a")`/`("b")` read/write independently; `connection()`/`connection(null)` default; missing/default errors; multi-connection no default allows named access but default shortcuts throw; `(name,mode)` handle cache identity & frozen/name/mode; `read` mode writes/`exec`/`transaction` reject; `write` mode reads primary; `auto` read routing.
  - `js_db_rw.rs`: primary + two read replica files; round-robin order via marker rows; invalid/failing read DSN skipped; all read DSNs failing -> fallback primary and captured WARN contains site/connection/driver/category but no DSN/SQL/params/row content; writes/transaction never hit read replicas; `read` handle reads fallback primary; read handle write rejection; cancellation/timeout during read stops retry.
  - Event loop DB wait: hold SQLite lock/slow transaction in one request; while DB op waits, `/fast` request and timer complete; timeout 504; late result no JS callback; transaction actor pending callback awaiting timer while fast request works; shutdown cancels in-flight transaction/op and does not commit.
  - Host test `host_db.rs`: site.toml with two named databases (default + pool fields + read_dsns) passes config to JS; site query routes/`connection` work; hot reload switches database config so new requests use new file while old in-flight transaction/op completes; failed reload keeps old runtime/db; `host.shutdown()` cancels hanging old/current DB op promptly with 503/unavailable and closes pools.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --test js_db_named --test js_db_rw -j 2 && cargo test -p tessera-host --test host_db -j 2`
Expected: FAIL where implementation gaps exist.

- [ ] **Step 3: Implement**
  - Fix any read routing/pool/transaction/bridge gaps exposed by tests; ensure WARN logging fields safe; ensure host config/pool lifecycle tests pass without changing reload drain semantics; ensure `sites/guizhouxinfu` config/usage unaffected.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js -j 2 && cargo test -p tessera-host -j 2`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/tests crates/tessera-js/src crates/tessera-host/tests/host_db.rs
git commit -m "test(db): verify named connections, routing, and host lifecycle"
```

---

### Task 9: README Documentation and Full Verification

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: final `app.db` behavior from Tasks 1-8.
- Produces: updated docs/limitations and full verification evidence.

- [ ] **Step 1: Update README**
  - Document `[databases.<name>]` fields and SQLite DSN `mode=ro`/`_pragma` support.
  - Add `### 数据库 app.db` section: availability/default compat, `app.db.connection(name?,{mode})`, modes auto/read/write, query builder/terminals with examples, `raw`/`exec`, transactions, per-driver placeholders (`?` vs `$1`), row/parameter type mapping, pooling/read-write splitting/fallback WARN, limits (64/16 MiB/runtime timeout), safe errors and redaction.
  - Remove stale claims that full `app.db`/MySQL/PostgreSQL/read-write splitting are unimplemented; state SQLite is CI/integration-tested while real MySQL/PostgreSQL live validation is pending.
  - Keep Xinfu contact form compatibility documented.
- [ ] **Step 2: Check docs**

Run: `rg -n "尚未提供|尚未实现|完整.*app\\.db|app\\.db" README.md`
Expected: no stale claim complaining full app.db/MySQL/Postgres missing; docs match spec names/limits.

- [ ] **Step 3: Full verification**

Run: `cargo test --workspace -j 2`
Expected: PASS (all existing + new tests).

Run: `cargo check --workspace --all-targets -j 2`
Expected: PASS.

Run: `git status --short --branch`
Expected: only README modified before commit; `sites/inkos/` untracked and untouched.

- [ ] **Step 4: Commit**

```bash
git add README.md
git commit -m "docs: document async app.db database runtime"
```
