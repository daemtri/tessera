# Wasm 多 Worker 支持 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `[wasm] workers = N` (1–32, default 1) so a single Tessera Wasm site runs N parallel HTTP worker instances and, for `workers > 1`, a dedicated scheduler worker for `tick`; adapt the `shortlink` site to stay coherent under multiple workers and deploy it.

**Architecture:** `spawn` compiles/validates the component once, creates one site-wide database runtime/`DatabaseManager`, then starts `workers` independent HTTP worker threads (each with its own Store/instance and round-robin request channel). `workers == 1` keeps today's single loop that serves HTTP and tick; `workers > 1` adds a separate tick-only scheduler thread and HTTP workers never tick. `shortlink` disables its per-instance LRU cache via `cache_capacity = 0` so all workers observe SQLite writes immediately.

**Tech Stack:** Rust edition 2024, Wasmtime 52.0.1, Tokio (current-thread worker runtimes + one site database runtime), `mpsc`/oneshot channels, `wit-bindgen` 0.57.1, SQLite (Turso) via `tessera-db`, existing wait-free `tessera-config`/`tessera-wasm` tests.

**Spec:** `docs/superpowers/specs/2026-12-29-wasm-multi-worker-design.md` (and existing `docs/superpowers/specs/2026-12-29-shortlink-wasm-site-design.md` for shortlink behavior)

## Global Constraints

- Website repo: `D:\Workspace\novel\贵州馨抚\website`, new branch `2026-12-29-wasm-multi-worker` (from `main` `4e1bb83`). Do not touch/stage untracked `sites/inkos/` or `.superpowers/`.
- Shortlink repo: `D:\Workspace\novel\贵州馨抚\shortlink` (git repo, remote `origin` = GitHub private). Work on a feature branch `feat/multi-worker` (created from `main`); do not push until user asks. Keep the repo clean after commits.
- `workers` range is exactly `1..=32`; default `1`; JS sites must still reject `[wasm]`.
- `workers == 1` behavior must remain byte-for-byte compatible with current tests (single worker serves HTTP + tick in one loop; `stop_background` stops tick; `shutdown` drains earlier queued requests).
- `workers > 1`: HTTP requests round-robin across worker threads; each worker has its own instance/thread-local state; all instances share the site `Component`, mounts, and `Arc<DatabaseManager>` (one site DB runtime); scheduler ticks run only on a dedicated scheduler instance and never on HTTP workers.
- Every task ends with passing tests: website `cargo test -p tessera-config -j 2`, `cargo test -p tessera-wasm -j 2`; shortlink `bash build.sh && cargo test`; final verification includes `cargo test --workspace -j 2`, `cargo check --workspace --all-targets -j 2`, `tessera check --site ../shortlink/sites/shortlink`.
- Never log secrets/SQL/params; keep existing Wasm error variants and safe log categories.

## Review Focus

1. **`workers = 1` regression** — default config runs the old single-worker loop (HTTP + tick together); existing scheduler tests (`ticks_fire_on_schedule...`, `tick_trap_and_timeout_rebuild...`, `stop_background...`, `shutdown_worker`) still pass unchanged.
2. **Round-robin concurrency and fault isolation** — with `workers = 2`, a hung/trapping worker never blocks requests routed to the other worker; only the failed worker's instance is destroyed/rebuilt while the other keeps its instance state.
3. **Shared database runtime lifetime** — all workers share one `DatabaseManager`; dropping the last runtime inside a Tokio async context must not panic (`DbRuntimeGuard` drops the Tokio runtime off-context) and DB operations from different worker instances see each other's writes.
4. **Dedicated scheduler correctness** — with `workers > 1` + `schedule_interval`, ticks execute only on the scheduler instance (HTTP instance's own tick counter stays 0), a hanging/trapping scheduler tick does not block HTTP requests, recovers on the next tick, and `stop_background`/`shutdown` stops ticks; missing scheduler export still fails load.
5. **Shortlink multi-worker consistency** — with `workers = 4` and `cache_capacity = 0`, concurrent redirects all increment `hits` exactly (busy timeout handles SQLite writes), edits/deletes are visible immediately on every worker, and health tick (dedicated scheduler) bans/switches only once per link.

---

### Task 1: Config `[wasm] workers`

**Files:**
- Modify: `crates/tessera-config/src/site.rs`
- Modify: `crates/tessera-config/tests/config.rs`

**Interfaces:**
- Consumes: existing `WasmConfig`, `RawWasm`, `parse_wasm`, `parse_site_config`.
- Produces: `WasmConfig { ..., pub workers: usize }` (`Default` = 1); `RawWasm { ..., workers: Option<i64> }`; parse rule: `None => 1`; `Some(v)` must be `1..=32`, otherwise `ConfigError::invalid("wasm.workers", "workers 取值必须为 1–32 的整数")`; type errors / unknown fields rejected as today; JS site with `[wasm] workers = 2` rejected.

- [ ] **Step 1: Write failing config tests**

Add `wasm_workers_validation` in `crates/tessera-config/tests/config.rs`:
- Wasm site without `[wasm]` → `wasm.workers == 1`; `WasmConfig::default().workers == 1`.
- For `workers = 1`, `2`, `32` → parsed equal to value.
- For `workers = 0`, `-1`, `33`, `100`, `"four"`, `true` → `parse_site_config(..., SiteEntryKind::Wasm)` is `Err`; for integer out-of-range values error string contains `wasm.workers`.
- JS site (`SiteEntryKind::Js`) with `base + "[wasm]\nworkers = 2\n"` → `Err` (`[wasm]` only for Wasm sites).

Run: `cargo test -p tessera-config --test config -j 2` — Expected: FAIL (unknown field `workers` / no `workers` field).

- [ ] **Step 2: Implement**

- Add `pub workers: usize` to `WasmConfig`; `Default` sets `workers: 1`.
- Add `workers: Option<i64>` to `RawWasm`.
- In `parse_wasm`, after `schedule_interval` parsing:
  ```rust
  let workers = match raw.workers {
      None => 1,
      Some(value) if (1..=32).contains(&value) => value as usize,
      Some(_) => return Err(ConfigError::invalid("wasm.workers", "workers 取值必须为 1–32 的整数")),
  };
  ```
  Include `workers` in returned `WasmConfig`.

Run: `cargo test -p tessera-config --test config -j 2` — Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/tessera-config/src/site.rs crates/tessera-config/tests/config.rs
git commit -m "feat(config): add wasm workers setting"
```

---

### Task 2: Shared Site Resources + HTTP Worker Pool

**Files:**
- Modify: `crates/tessera-wasm/src/host.rs`
- Create: `crates/tessera-wasm/tests/wasm_workers.rs`

**Interfaces:**
- Consumes: `compile_and_validate`, `build_pre`, `HostPre`, `instantiate_with_timeout`, `process_request`, `process_tick`, `Command`, `WasmConfig`, `WasmError`, `SiteRuntime`.
- Produces (internal to `host.rs`):
  - `struct DbRuntimeGuard { runtime: Option<tokio::runtime::Runtime> }` implementing `Drop` (if `tokio::runtime::Handle::try_current().is_ok()` spawn a std thread to drop runtime; else drop inline).
  - `struct SharedDatabases { manager: Arc<DatabaseManager>, _runtime: DbRuntimeGuard }` (field order ensures manager drops before runtime) with `fn manager(&self) -> Arc<DatabaseManager>`.
  - `struct SharedSite { config: Arc<WasmConfig>, component: Arc<Component>, mounts: Arc<Vec<ResolvedMount>>, databases: Arc<SharedDatabases> }` (cloned as `Arc<SharedSite>` into worker threads).
  - `struct WorkerPool { senders: Vec<mpsc::Sender<Command>>, next: AtomicUsize }` with `fn dispatch(&self, req: RuntimeRequest) -> Result<oneshot::Receiver<Result<RuntimeResponse, RuntimeError>>, RuntimeError>` using round-robin `next.fetch_add(1, Ordering::Relaxed) % senders.len()`.
  - `WasmHandle { inner: Arc<Inner>, pool: WorkerPool, scheduler: Option<mpsc::Sender<SchedulerCommand>> }` (Task 3 fills `scheduler`; Task 2 can set `None` for `workers == 1` and leave `workers > 1` + `schedule_interval` without tick until Task 3).
  - `run_worker(shared: Arc<SharedSite>, rx: mpsc::Receiver<Command>, init_tx: mpsc::SyncSender<Result<(), WasmError>>, ticks_enabled: Arc<AtomicBool>, allow_ticks: bool)` — if `allow_ticks` (true only for `workers == 1` in Task 2), runs existing tick loop; otherwise behaves as pure request loop (`next_tick = None`).
  - `spawn(config)` steps:
    1. `let engine = shared_engine()?; let path = ...; let bytes = std::fs::read(...)?; let component = Arc::new(compile_and_validate(&engine, &bytes, config.wasm.schedule_interval.is_some())?);`
    2. `let mounts = Arc::new(resolve_mounts(&config)?);`
    3. create db runtime (name `tessera-wasm-db-{site}`) + `DatabaseManager::new(config.site_id.clone(), config.databases.clone(), db_runtime.handle().clone())` wrapped in `SharedDatabases`.
    4. `let workers = config.wasm.workers.max(1);` start `workers` worker threads with init channels; thread names `tessera-wasm-{site}` when `workers == 1` else `tessera-wasm-{site}-{index}`; `allow_ticks = workers == 1`.
    5. wait for all init results; if any Err or channel closes: send `Command::Shutdown` to all started senders and join threads, return first error. On success construct `WasmHandle { inner, pool, scheduler: None }`.
  - `SiteRuntime::handle`: check shutdown; `self.pool.dispatch(req)` await oneshot.
  - `SiteRuntime::shutdown`: set shutdown true; send `Command::Shutdown` to every pool sender and scheduler sender (if any).
  - `SiteRuntime::stop_background`: set `inner.ticks_enabled` false.
  - Worker `Loaded`/`HostPre` creation: each thread calls `build_pre(&engine, &shared.component)` and `instantiate_with_timeout(&engine, &pre, &shared.config, &shared.mounts, &db_manager)`; on lazy rebuild uses same shared resources. `process_request`/`process_tick` take `&Arc<DatabaseManager>` as today.

- [ ] **Step 1: Write failing integration tests (`crates/tessera-wasm/tests/wasm_workers.rs`)**

Helper: `fn workers_cfg(dir, timeout_ms, workers) -> WasmConfig { let mut c = cfg(dir, timeout_ms); c.wasm.workers = workers; c }`, fixture copy from `wasi_http_guest.wasm` (use `tests/common::{write_fixture, get, req, cfg}`), helper `async fn body(runtime, uri) -> String` and `async fn status(runtime, uri) -> StatusCode`.
Tests:
- `workers_two_round_robin_and_independent_instances`: `write_fixture`; spawn `workers_cfg(dir, 2000, 2)`; `GET /counter` 6 times sequentially → bodies `["1", "1", "2", "2", "3", "3"]`.
- `hung_worker_does_not_block_other_and_recovers`: spawn workers=2 timeout 800ms; `let rt = Arc::clone(&runtime); let hang = tokio::spawn(async move { rt.handle(get("/hang")).await });` sleep 100ms; `let start = Instant::now(); let ok = runtime.handle(get("/")).await.unwrap(); assert_eq!(ok.status, 200); assert!(start.elapsed() < Duration::from_millis(500));` (round-robin: first request `/hang` → worker 0, second `/` → worker 1); `assert!(matches!(hang.await.unwrap(), Err(RuntimeError::Timeout)));` next `GET /` (worker 0 rebuilt) → 200.
- `trap_isolated_to_one_worker`: spawn workers=2; `/counter` → `"1"` (w0); `/counter` → `"1"` (w1); `/trap` → `Err(RuntimeError::Failed(_))` (w0); `/counter` → `"2"` (w1 state preserved); `/counter` → `"1"` (w0 rebuilt).
- `workers_share_database_manager`: SQLite temp file DB (`DatabaseConfig { name:"main", driver:"sqlite", dsn:"file:<path>?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)", default:true, ... }`), spawn workers=2 timeout 3000ms using `wasi_http_guest.wasm`; sequence round-robin: `POST /db-open?slot=main` (w0) `"ok"`, `POST /db-open?slot=main` (w1) `"ok"`, `POST /db-exec?slot=main` body `CREATE TABLE items (id TEXT PRIMARY KEY, value TEXT)` (w0) `"0"`, `POST /db-exec?slot=main&p=text:a&p=text:from-w1` body `INSERT INTO items (id, value) VALUES (?, ?)` (w1) `"1"`, `POST /db-query?slot=main&p=text:a` body `SELECT value FROM items WHERE id = ?` (w0) body `value=text:from-w1`.
- `shutdown_releases_shared_database_runtime_inside_tokio_context`: `#[tokio::test]` multi-thread or current-thread; spawn workers=2 with SQLite config; execute one request; call `runtime.shutdown(); drop(runtime); tokio::task::yield_now().await; sleep 100ms;` then perform an unrelated `runtime.handle` on a fresh tiny runtime? Assertion is simply the test completes without panic and a new runtime still works; also call `spawn_wasm_runtime` second runtime and request `/` 200. (Because `WasmHandle`/`SharedDatabases` last Arc drops inside async test context.)

Run: `cargo test -p tessera-wasm --test wasm_workers -j 2` — Expected: FAIL (no multi worker: `/counter` always `"1"`, `/hang` blocks `/`, etc.).

- [ ] **Step 2: Implement refactor in `host.rs`**

- Move engine, file read, `compile_and_validate`, mounts, db runtime/manager creation into `spawn` as described; remove per-worker compilation/db runtime creation from `run_worker`.
- Implement `DbRuntimeGuard` (`impl Drop`: take runtime; if `tokio::runtime::Handle::try_current().is_ok()` then `std::thread::spawn(move || drop(runtime));` else drop now).
- Implement `SharedDatabases` with fields `manager: Arc<DatabaseManager>, _runtime: DbRuntimeGuard` and `fn manager(&self) -> Arc<DatabaseManager> { self.manager.clone() }`.
- Convert `run_worker` signature to accept `Arc<SharedSite>`, `ticks_enabled`, `allow_ticks`; build `HostPre` inside thread via `build_pre(&engine, &shared.component)`; instantiate via shared config/mounts/db manager; if `allow_ticks` is false force `next_tick = None`; HTTP-only loop handles `Command::Request`/`Command::Shutdown`/disconnect; keep tick loop code for `allow_ticks == true` identical to current.
- `spawn`: start `workers` threads each with its own `(tx, rx)` and `init_tx`; collect `JoinHandle`s; collect init results (`recv()` on each init_rx); on failure send Shutdown to all senders, join all handles, return first error (or `WasmError::Runtime("wasm worker exited during initialization")`); on success return `WasmHandle` with `WorkerPool`, `scheduler: None`.
- `WasmHandle::handle`: use pool round-robin and await oneshot; `shutdown`: send Shutdown to all senders; preserve queued FIFO draining. `stop_background`: `ticks_enabled=false`.
- Keep `SchedulerCommand` placeholder if helpful: `enum SchedulerCommand { Shutdown }` and `scheduler: Option<mpsc::Sender<SchedulerCommand>>` initialized `None` in Task 2 so Task 3 only adds spawning logic.

Run: `cargo test -p tessera-wasm --test wasm_workers -j 2`, then `cargo test -p tessera-wasm -j 2` — Expected: PASS, all existing tests (including workers=1 scheduler tests) green.

- [ ] **Step 3: Commit**

```bash
git add crates/tessera-wasm/src/host.rs crates/tessera-wasm/tests/wasm_workers.rs
git commit -m "feat(wasm): add multi-worker HTTP pool with shared site resources"
```

---

### Task 3: Dedicated Scheduler Worker for `workers > 1`

**Files:**
- Modify: `crates/tessera-wasm/src/host.rs`
- Modify fixture: `crates/tessera-wasm/tests/fixtures/scheduler_guest/{wit/world.wit,src/lib.rs}`
- Rebuild fixture binary: `crates/tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm`
- Modify: `crates/tessera-wasm/tests/wasm_scheduler.rs` (add tests; keep all existing workers=1 tests passing)
- Modify: `crates/tessera-wasm/tests/common/mod.rs` (add helper `cfg_with_workers` or set `config.wasm.workers` inline; add `data_mount` helper if useful)

**Interfaces:**
- Consumes: `SharedSite`, `process_tick`, `invoke_tick`, `instantiate_with_timeout`, `Command`, `SchedulerCommand`, `HostPre`, `InstancePre`/fixture `wasi:filesystem` imports.
- Produces:
  - Fixture `scheduler_guest` world additionally imports `wasi:filesystem/types@0.2.12` and `wasi:filesystem/preopens@0.2.12`.
  - Fixture file helpers: `fn read_data_file(name: &str) -> Option<Vec<u8>>` (find preopen `/data` via `wasi::filesystem::preopens::get_directories()`, open/read relative file) and `fn write_data_file(name: &str, data: &[u8])`, `fn remove_data_file(name: &str)`, all no-op/None if `/data` preopen missing.
  - Fixture routes: `/file-ticks` → 200 text body = `read_data_file("ticks")` (empty if absent/missing mount); `/file-trap` → `write_data_file("trap", b"1")` then `"ok"`; `/file-hang` → `write_data_file("hang", b"1")` then `"ok"`.
  - Fixture `tick(now_ms)`: if `/data` mounted: if `remove_data_file("hang")` returns true (file existed) → infinite `spin_loop`; if `remove_data_file("trap")` true → panic `"scheduled trap"`; after successful tick counter increment/store `LAST_NOW`, write `format!("{count}:{now_ms}")` to `"ticks"` via `write_data_file` (best effort). Existing `HANG_NEXT`/`TRAP_NEXT` in-memory behavior and `/ticks` remain unchanged.
  - `host.rs`: `spawn` when `workers > 1` and `config.wasm.schedule_interval.is_some()` spawns scheduler thread `tessera-wasm-sched-{site}` running `run_scheduler_worker(shared, rx: mpsc::Receiver<SchedulerCommand>, init_tx, ticks_enabled)`; HTTP workers started with `allow_ticks = false`. `WasmHandle.scheduler = Some(tx)`; `shutdown` sends `SchedulerCommand::Shutdown`; `stop_background` sets `ticks_enabled=false` (shared by scheduler and workers=1 loop).
  - `run_scheduler_worker`: build `HostPre`, instantiate with timeout, report init result via `init_tx` (on error return); loop with `next_due = Some(Instant::now() + interval)`: if `next_due` is Some and now ≥ due: if `ticks_enabled.load(Acquire)` then `process_tick(...)` and `next_due = Some(Instant::now() + interval)`, else `next_due = None`; else `rx.recv_timeout(due - now)` handling `Ok(Shutdown) => break`, `Err(Timeout) => continue`, `Err(Disconnected) => break`; when `next_due` None: block on `rx.recv()` until `Shutdown`/disconnected. On any init error, `spawn` fails atomically as in Task 2.
  - Keep `workers == 1` path unchanged: no scheduler thread; single worker runs existing tick loop.

- [ ] **Step 1: Extend scheduler fixture for file-based observability/control**

- Update `scheduler_guest/wit/world.wit`: add `import wasi:filesystem/types@0.2.12; import wasi:filesystem/preopens@0.2.12;` (filesystem.wit already present in `wit/deps/`).
- Implement file helpers in `scheduler_guest/src/lib.rs` using generated bindings, modeled on `crates/tessera-wasm/tests/fixtures/guest/src/lib.rs` `find_preopen`/`read_preopened`/`write_preopened` (adapted to generated types; open `/data` preopen by matching `wasi::filesystem::preopens::get_directories()` path `"/data"`).
  - `read_data_file`: open flags empty (`DescriptorFlags::READ`), read chunks with `descriptor.read(64*1024, offset)` until EOF/empty; return None if no preopen/open error.
  - `write_data_file`: `PathFlags::empty()`, `OpenFlags::CREATE | OpenFlags::TRUNCATE`, `DescriptorFlags::WRITE`, write all bytes at offset 0; ignore errors.
  - `remove_data_file`: open? Simpler: use preopen descriptor `remove_file_at(PathFlags::empty(), name)`? Generated API may expose `remove_file_at`; if signature differs, use `remove_directory_at`? Use generated `Descriptor::remove_file_at` (WASI 0.2.12 types has `remove_file_at`); return false if error.
- Add routes and tick logic per Interfaces; rebuild:
  ```powershell
  cargo build --manifest-path crates/tessera-wasm/tests/fixtures/scheduler_guest/Cargo.toml --target wasm32-wasip2 --release --target-dir target
  Copy-Item target/wasm32-wasip2/release/wasi_scheduler_guest.wasm crates/tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm -Force
  ```
- Verify existing scheduler tests still pass before adding new host code? They should pass with new binary (no data mount in old tests → file helpers no-op; in-memory behavior intact): `cargo test -p tessera-wasm --test wasm_scheduler -j 2`.

- [ ] **Step 2: Write failing dedicated scheduler tests (`wasm_scheduler.rs`)**

Helpers: `fn workers_scheduler_runtime(dir, workers, timeout_ms, schedule_interval) -> Arc<dyn SiteRuntime>` writes `wasi_scheduler_guest.wasm`, sets `config.wasm.workers = workers`, `config.wasm.schedule_interval = schedule_interval`, and adds mount `WasmMount { guest: "/data".into(), source: WasmMountSource::Data, path: "shared".into(), writable: true }`; `dir.join("data")` is `data_dir` in `cfg(dir, timeout_ms)`? Note `common::cfg` sets `data_dir: dir.join("data")`, so `data:shared` resolves to `dir/data/shared` and host auto-creates it. Add `async fn file_ticks(runtime) -> String { GET /file-ticks body }`; `async fn wait_file_ticks(runtime, pred, deadline_ms)`.
- `workers_two_scheduler_runs_on_dedicated_worker`:
  - `workers=2`, interval 100ms, timeout 400ms. Wait until `/file-ticks` returns non-empty text matching `"\d+:\d+"` within 3s. Assert HTTP worker's own `/ticks` returns `"0:0"` (after several HTTP `/ticks` requests across both workers — tick never runs on HTTP instances).
- `scheduler_hang_does_not_block_http_and_recovers`:
  - Same setup; wait first `/file-ticks` non-empty. Record its tick count; `GET /file-hang` (routes to one HTTP worker, writes hang flag file); sleep 50ms; issue 3 sequential `GET /` requests and assert each 200 with duration < 200ms (HTTP workers unaffected by scheduler hang/timeout of 400ms); wait until `/file-ticks` content changes to a new value with count reset or greater (scheduler rebuilt after timeout and next tick wrote file) within 3s; assert HTTP `GET /` still 200.
- `workers_two_scheduler_export_still_required`:
  - `workers=2`, timeout 2000ms, no `schedule_interval`, `wasi_http_guest.wasm` → spawn `Ok`, request `/` 200, shutdown.
  - `workers=2`, timeout 2000ms, `schedule_interval = Some(100ms)`, `wasi_http_guest.wasm` → `spawn_wasm_runtime` returns `Err(WasmError::MissingExport(msg))` containing `tessera:scheduler/handler@0.1.0`.
- `workers_two_stop_background_stops_scheduler`:
  - workers=2 interval 100ms; wait file ticks non-empty; `runtime.stop_background();` sleep 80ms; read settled `/file-ticks`; sleep 350ms; assert `/file-ticks` unchanged; HTTP `GET /` still 200; `runtime.shutdown()`.
- Run: `cargo test -p tessera-wasm --test wasm_scheduler -j 2` — Expected: new tests FAIL (no scheduler thread; file ticks never written under workers=2).

- [ ] **Step 3: Implement dedicated scheduler worker**

- In `host.rs` add `enum SchedulerCommand { Shutdown }`, `run_scheduler_worker(...)` per Interfaces (reuse `build_pre`, `instantiate_with_timeout`, `process_tick`, `HostPre`, `SharedSite`).
- In `spawn`: decide `dedicated_scheduler = workers > 1 && config.wasm.schedule_interval.is_some()`; when true create scheduler channel + thread with `allow_ticks = false` for all HTTP workers; wait for scheduler init alongside workers; on failure shutdown all channels/join all threads and return error; store `scheduler: Some(tx)` in `WasmHandle`.
- When `workers == 1`: HTTP worker `allow_ticks = true`, `scheduler = None` (existing behavior).
- `WasmHandle::shutdown`: send `SchedulerCommand::Shutdown` to scheduler sender before/with worker shutdowns; `stop_background` unchanged (`ticks_enabled = false`).
- Ensure scheduler thread exits if command channel disconnects; log tick failures only via existing `process_tick` tracing (no guest payload).
- Run: `cargo test -p tessera-wasm --test wasm_scheduler -j 2`, then `cargo test -p tessera-wasm -j 2` — Expected: PASS including all previous tests.

- [ ] **Step 4: Commit**

```bash
git add crates/tessera-wasm/src/host.rs crates/tessera-wasm/tests/fixtures/scheduler_guest crates/tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm crates/tessera-wasm/tests/wasm_scheduler.rs
git commit -m "feat(wasm): run scheduler on dedicated worker when workers > 1"
```

---

### Task 4: Shortlink Multi-Worker Support

**Files (shortlink repo, branch `feat/multi-worker`):**
- Modify: `src/cache.rs`, `src/config.rs`, `tests/common/mod.rs`, `sites/shortlink/site.toml`, `README.md`
- Create: `tests/multi_worker.rs`

**Interfaces:**
- Consumes: `LookupCache`, `parse_config`, `services`, `TestHttpServer`, `spawn_runtime` helpers, `WasmConfig.wasm.workers`.
- Produces:
  - `LookupCache::new(0, _)` disabled: `get` returns `None`, `set`/`delete` no-op, `len()==0`; capacity >0 unchanged.
  - `parse_config`: `shortlink.cache_capacity = "0"` valid → `cache_capacity == 0`; negative/non-integer still rejected; missing still default 2048; `cache_ttl_seconds`/`health_check_interval_seconds` still must be ≥1.
  - `tests/common/mod.rs`: `pub fn spawn_runtime_with_workers(dir, settings, schedule, timeout_ms, workers: usize) -> Arc<dyn SiteRuntime>`; existing `spawn_runtime(dir, settings, schedule, timeout_ms)` delegates with workers=1.
  - `sites/shortlink/site.toml`: `[wasm] workers = 4` (with `schedule_interval = "60s"`), `[settings.shortlink] cache_capacity = 0`.
  - `tests/multi_worker.rs`:
    - `concurrent_redirects_count_all_hits_and_edits_visible`:
      - settings default with `cache_capacity` set to `0`; spawn with workers=4, timeout 5000ms, no schedule; login cookie; create `mw1` target `https://e.com/a`.
      - Spawn 16 concurrent tasks (`tokio::spawn`) each calling `runtime.handle(get(BASE_HOST, "/s/mw1"))`; join all; assert each status 302 and location `https://e.com/a`.
      - Dashboard (`GET /admin/links` with cookie): link `mw1` JSON `hits == 16`; stats `total-hits == 16`.
      - POST update `mw1` target `https://e.com/b` (cookie); issue 8 sequential `GET /s/mw1` (covers all 4 workers); assert every response 302 `https://e.com/b`.
      - POST delete `mw1`; issue 4 sequential `GET /s/mw1`; assert all 404.
    - `health_tick_dedicated_worker_switches_targets_once`:
      - `TestHttpServer`; settings default with `cache_capacity` 0; spawn workers=4, schedule `Some(Duration::from_millis(60))`, timeout 5000ms; login; create `mwh` targets `[server.url("/punish"), server.url("/ok")]`; visit once (302 to `/punish`).
      - Poll dashboard link JSON until `targets[0].status == "banned"` and `targets[1].isActive == true` and `currentUrl == server.url("/ok")` (deadline 4000ms).
      - Assert `server.count("HEAD /punish") == 1` and `server.count("HEAD /ok") == 1` (single dedicated scheduler; no duplicate cross-worker ticks); GET `/s/mwh` → 302 to `server.url("/ok")`.
- Unit tests in `src/cache.rs` (`capacity_zero_disables_cache`) and `src/config.rs` (`cache_capacity_zero_disables_cache_and_negative_rejected`).

- [ ] **Step 1: Create branch in shortlink repo**

```bash
cd D:\Workspace\novel\贵州馨抚\shortlink
git switch -c feat/multi-worker
```

- [ ] **Step 2: Write failing shortlink tests**

- In `src/cache.rs` add `capacity_zero_disables_cache`: `LookupCache::new(0, 1000)`, `set(rec("a"), 0)`, assert `get("a", 0).is_none()`, `len() == 0`, `delete("a")` no panic.
- In `src/config.rs` add test: base settings with `shortlink.cache_capacity = "0"` → `parse_config` returns `cache_capacity == 0`; `"-1"` → Err containing `shortlink.cache_capacity`; `cache_ttl_seconds = "0"` and `health_check_interval_seconds = "0"` remain Err.
- Add `spawn_runtime_with_workers` in `tests/common/mod.rs` (existing `spawn_runtime` delegates with 1) and new `tests/multi_worker.rs` tests above.
- Run `cargo test --lib` and after `bash build.sh` run `cargo test --test multi_worker` — Expected: FAIL (config rejects 0; runtime ignores workers → hits/instance state failures or timeouts).

- [ ] **Step 3: Implement shortlink changes**

- `config.rs` parse integers: allow `0` only for `shortlink.cache_capacity` (`positive_i64` → `non_negative_i64` for capacity or branch); all other keys keep ≥1; error text contains key name.
- `cache.rs`: in `LookupCache::new`, if `capacity == 0` store capacity 0; `get` returns None immediately; `set` and `delete` return immediately; `len` 0. (Or separate `enabled` flag; keep fields.)
- `sites/shortlink/site.toml`: set `[wasm] workers = 4`, `[settings.shortlink] cache_capacity = 0`; keep `schedule_interval = "60s"` and other values. Keep placeholder credentials in repo; production credentials stay server-side.
- `README.md` update later in Task 5 (shortlink section).
- Run `cargo test --lib`, `bash build.sh`, `cargo test` — Expected: PASS, all previous tests + new multi_worker tests green.

- [ ] **Step 4: Commit (shortlink repo)**

```bash
git add src/cache.rs src/config.rs tests/common/mod.rs tests/multi_worker.rs sites/shortlink/site.toml
git commit -m "feat: support multiple workers with cache disabled for coherence"
```

---

### Task 5: Documentation and Full Verification

**Files:**
- Modify: `README.md` (website)
- Modify: `README.md` (shortlink)
- (No code changes unless verification exposes a defect)

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces: documented config/semantics and green full suites.

- [ ] **Step 1: Update website `README.md`**

- `[wasm]` config example add:
  ```toml
  workers = 4                     # 可选；默认 1；HTTP worker 实例数，范围 1–32（每个实例独立 max_memory_bytes）
  ```
- Wasm 运行时 section explain:
  - `workers = 1`（默认）：单 worker 线程串行处理 HTTP 与 `tick`，行为与之前一致。
  - `workers > 1`：启动 N 个独立 HTTP worker 实例（轮询分发请求），所有实例共享一个站点数据库管理器/连接池；若配置 `schedule_interval`，额外启动 1 个独立调度 worker 只执行 `tick`，不阻塞 HTTP；任意 worker 的 trap/超时只销毁重建该 worker 的实例；热重载/关闭时 `stop_background`/`shutdown` 停止旧调度与全部 worker。
  - 内存/资源说明与单站点多核利用场景；每站点 DB 在途操作上限仍为 64；`runtime_timeout` 对每个请求/tick 单独生效。
- 定时任务小节补充 `workers > 1` 时由独立调度实例执行。

- [ ] **Step 2: Update `shortlink/README.md`**

- 示例 `site.toml` 更新为 `[wasm] workers = 4` 与 `cache_capacity = 0`；说明：
  - 多 worker 并行利用多核；`cache_capacity = 0` 关闭每实例 LRU 缓存，保证编辑/删除/健康检查跨 worker 即时可见（SQLite WAL + `busy_timeout(5000)` 处理并发读写与计数）；若使用 `workers = 1` 可恢复 `cache_capacity = 2048`。
  - 内存：每个实例受 `max_memory_bytes` 限制；`workers = 4` 时会有 4 个 HTTP 实例 + 1 个调度实例。
  - 配置键表补充 `cache_capacity` 允许 `0`（禁用缓存）。

- [ ] **Step 3: Full verification**

Website repo:
```bash
cargo test -p tessera-config -j 2
cargo test -p tessera-wasm -j 2
cargo test -p tessera-host -j 2
cargo test -p tessera -j 2
cargo test --workspace -j 2
cargo check --workspace --all-targets -j 2
```
Shortlink repo:
```bash
bash build.sh
cargo test --lib
cargo test
```
Website repo check:
```bash
cargo run -q -p tessera -- check --site ../shortlink/sites/shortlink
```
Expected: all suites pass; `check ok: 1 site(s)`.

- [ ] **Step 4: Commit docs**

Website:
```bash
git add README.md
git commit -m "docs: document wasm workers configuration and scheduler semantics"
```
Shortlink:
```bash
git add README.md
git commit -m "docs: document multi-worker configuration"
```

---

### Task 6: Deploy to 馨抚 Server

**Files (remote):**
- Modify: `/mnt/app/website/tessera` (new Linux binary)
- Modify: `/mnt/app/website/sites/shortlink/site.toml` (`[wasm] workers = 4`, `cache_capacity = 0`)
- Modify: `/mnt/app/website/sites/shortlink/index.wasm` (new shortlink wasm build; if unchanged keep current)

**Interfaces:**
- Consumes: Tasks 1–5 + SSH connection id `c-99c959768e5c` (root@120.26.185.7).
- Produces: multi-worker Tessera + shortlink live on `https://go.guizhouxinfu.com`.

- [ ] **Step 1: Build Linux binary and wasm**

```powershell
cd D:\Workspace\novel\贵州馨抚\website
cargo zigbuild --release --locked --target x86_64-unknown-linux-gnu -p tessera
cd D:\Workspace\novel\贵州馨抚\shortlink
.\build.ps1   # or bash build.sh
```

- [ ] **Step 2: Backup and upload**

- SSH backup `/mnt/app/website/tessera`, `/mnt/app/website/sites/shortlink/{site.toml,index.wasm}`, `/mnt/app/website/data/ssl-state.json` to `/mnt/app/website/backups/multiworker-YYYYmmdd-HHMMSS/` (mode 700/600).
- Upload new Linux binary to `/mnt/app/website/tessera.new`; `chmod +x`; run `/mnt/app/website/tessera.new --version` and `/mnt/app/website/tessera.new check --config /mnt/app/website/config.toml` (expected `check ok: 3 site(s)`).
- Update `/mnt/app/website/sites/shortlink/site.toml` in place via Python (preserve existing credentials/cert config; set `[wasm] workers = 4`, `cache_capacity = 0`; keep mode 600) and upload new `index.wasm` if changed.
- Re-run `./tessera.new check --config /mnt/app/website/config.toml` → `check ok: 3 site(s)`.

- [ ] **Step 3: Switch binary, restart and verify**

- `mv -f /mnt/app/website/tessera.new /mnt/app/website/tessera && systemctl restart tessera && sleep 4 && systemctl is-active tessera`.
- Check threads: `ps -T -p $(systemctl show -p MainPID --value tessera) -o tid,comm | grep tessera-wasm` (expect `tessera-wasm-shortlink-0..3`, `tessera-wasm-sched-shortlink`, `tessera-wasm-db-shortlink`).
- Public HTTPS smoke: `https://go.guizhouxinfu.com/` 200; login `admin` with existing server password; create temp link `mw-check` target `https://guizhouxinfu.com/`; repeated `/s/mw-check` 302; `https://mw-check.go.guizhouxinfu.com/` 302; dashboard shows hits; delete temp link and verify 404; `https://guizhouxinfu.com/` 200; `https://inkos.guizhouxinfu.com/` 401.
- Check `journalctl -u tessera` after restart for errors (ignore old pre-restart TOML parse error); ensure cert `ssl-state.json` still contains `shortlink/shortlink` cert; cleanup temp files/cookies.
- Report deployed commit/binary sha256, config changes, verification results (do not print server secrets/session_secret).
