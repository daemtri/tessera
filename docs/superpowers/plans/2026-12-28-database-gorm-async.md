# Database (GORM) + JS async/await Implementation Plan (v1.5.0)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add GORM-backed MySQL/PostgreSQL/SQLite support exposed to site JS as an async chainable API, add Promise/async/await support to the persistent per-site runtime, and persist the Xinfu contact form in SQLite with 1-year retention and updated privacy copy.

**Architecture:** Keep the existing per-site single goja runtime and event loop. Add `runtimeOperation` deadline/cancellation tracking and Promise settlement on the event loop; database work runs in Go goroutines and resolves/rejects goja Promises on the event loop. Add a per-site lazy GORM pool (`runtimeDB`) configured from sanitized `[database]` metadata in `site.json`; DSN comes only from a named env var. The Xinfu contact handler becomes `async` and writes SQLite via `app.db`, with a daily async cron cleanup.

**Tech Stack:** Go 1.24.0, goja, `gorm.io/gorm v1.31.2`, `gorm.io/driver/mysql v1.6.0`, `gorm.io/driver/postgres v1.6.0` (Go 1.20 compatible), `github.com/glebarez/sqlite v1.11.0` (pure Go, `CGO_ENABLED=0`), SQLite production file.

**Spec:** `docs/superpowers/specs/2026-12-28-database-gorm-async-design.md`

## Global Constraints

- Keep `go.mod` `go 1.24.0`; do not upgrade to dependencies requiring Go 1.25+. Build must succeed with `CGO_ENABLED=0`.
- Handler/notFound/timer total timeout remains exactly 2 seconds (default `runtimeConfig.Timeout`), including all `await`s and DB queries; JS execution slices remain interruptible via goja `vm.Interrupt` with the existing handshake.
- DSN is read only from the env var named by `[database].dsn_env` (default `XINFU_DB_DSN`); never write DSN values to `site.toml` output, `site.json`, HTML, or logs. GORM logs are silent.
- `[database]` is not part of template data/`site.json.data`. All generated `site.json` fields remain sanitized.
- `app.db` exists only when `[database]` is configured; terminal DB operations are allowed only inside request/notFound/timer handlers, not during `index.js` load.
- `update`/`delete` must reject when no `where` condition was set. Parameter values always use GORM bound parameters or map conditions; only table/column identifier validation is used for identifiers.
- Existing sync handlers, template `ctx.render`, static security, hot-reload failure retention, registry rescan, `app.notFound` precedence, contact validation status codes (200/400/413/422/405), honeypot behavior, and contact 16KB UTF-8 limit must keep working.
- Contact form now persists valid non-honeypot submissions; all old copy claiming `不会保存` / `不保存留言` / `仅用于提交时的即时校验` must be removed from contact/privacy templates, page metadata, and README; retention is 1 year with daily cleanup. Never log request bodies/form values/DSNs.
- New version is `1.5.0`; default build version in `build.ps1` and README examples must be `1.5.0`.
- Use Chinese UI copy consistent with the existing site; privacy policy must disclose collected fields, purpose, storage location, 1-year retention, deletion/access rights, minors, and update date 2026-12-28.

## Review Focus

1. **Late async settlement:** a DB query or Promise that settles after the 2-second timeout or after `Stop`/hot reload must not execute JS continuations, write a response, mutate new runtime state, or poison the next request; tests in Task 2/3/5 use a short test timeout and late results.
2. **Async error conversion:** getters/Proxy throwing or rejecting during async resolution must produce logged 500 responses (not panic the event loop); timer rejections/timeouts must log and continue scheduling.
3. **DB unavailable/config failure:** missing env var, invalid DSN, unwritable SQLite path, or stopped runtime must not break static pages/other routes; DB promises reject as catchable JS Errors and goroutines/pools are released; tests in Task 4/5/6.
4. **Query safety:** identifier validation rejects invalid table/`pluck` names; `where` string args and object maps are parameterized (injection string does not alter results); `update`/`delete` without `where` reject; empty create records reject; tests in Task 4.
5. **Contact persistence boundaries:** honeypot, 422, 400, 413/405 never insert rows; DB failure returns 500 `提交失败，请稍后重试。` without fake id; cleanup deletes only >365-day rows and preserves new rows; tests in Task 6.
6. **Async timers/lifecycle:** an async timer never overlaps its next run; `Stop` cancels pending handlers/timers promptly and closes the DB pool; hot reload cancels old operations and new runtime can write; tests in Task 3/5.

---

### Task 1: Database config parsing, generation and runtime metadata plumbing

**Files:**
- Modify: `sitegen.go`, `server.go`, `runtime.go`
- Test: `sitegen_test.go`, `server_test.go`

**Interfaces:**
- Produces:
  ```go
  type SiteDatabaseConfig struct {
      Driver          string `json:"driver" toml:"driver"`
      DSNEnv          string `json:"dsn_env" toml:"dsn_env"`
      MaxOpenConns    int    `json:"max_open_conns" toml:"max_open_conns"`
      MaxIdleConns    int    `json:"max_idle_conns" toml:"max_idle_conns"`
      ConnMaxLifetime string `json:"conn_max_lifetime" toml:"conn_max_lifetime"`
      ConnMaxIdleTime string `json:"conn_max_idle_time" toml:"conn_max_idle_time"`
  }
  ```
  `SiteSource.Database *SiteDatabaseConfig`; `SiteRuntimeMeta.Database *SiteDatabaseConfig` (JSON key `database`, `omitempty`); `runtimeConfig.Database *SiteDatabaseConfig`.
- `loadSiteSource(siteDir)` parses optional `raw["database"]` separately from `Data`, applies defaults (`dsn_env=XINFU_DB_DSN`, `max_open_conns=10`, `max_idle_conns=5`, `conn_max_lifetime=30m`, `conn_max_idle_time=5m`), validates driver (`mysql|postgres|sqlite`, case-insensitive normalized lowercase), env regex `^[A-Za-z_][A-Za-z0-9_]*$`, pool/duration constraints, rejects unknown keys. `database` must not be in `SiteSource.Data`. Generate writes `database` into `site.json` only when configured.
- `server.go` passes `meta.Database` into `runtimeConfig` and includes `reflect.DeepEqual(old.meta.Database, meta.Database)` in the runtime-reuse condition; `runtime.go` adds the field to `runtimeConfig` (no DB behavior yet). `siteRuntime.Load()` copies `meta.Database` into `loadCfg.Database` when reading `site.json` (so watcher/`site.json` changes also propagate the sanitized database config).

- [ ] **Step 1: Write failing generator/config tests** in `sitegen_test.go`:
  - `TestGenerateSiteDatabaseConfig`: site with `[database] driver="sqlite"` → generated `site.json` has `database={driver:sqlite, dsn_env:XINFU_DB_DSN, max_open_conns:10, max_idle_conns:5, conn_max_lifetime:"30m", conn_max_idle_time:"5m"}` and `data` has no `"database"` key.
  - explicit values test (`driver="PostgreSQL"`, `dsn_env="OTHER_DSN"`, `max_open_conns=4`, `max_idle_conns=2`, `conn_max_lifetime="1h"`, `conn_max_idle_time="2m"`) round-trips normalized lowercase driver.
  - table-driven invalid cases: unknown driver, missing driver, bad `dsn_env` (`"1BAD"`), `max_open_conns=0`, `max_idle_conns=-1`, `max_idle_conns > max_open_conns`, bad duration `"30"`, negative duration `"-1m"`, unknown database key `dsn` or `foo`, non-table `database = "x"`; each `generateSite` returns error.
  - site without `[database]` still generates and `database` field is absent.
- [ ] **Step 2: Run tests** `go test ./... -run 'TestGenerateSiteDatabaseConfig|TestGenerateSiteInvalid' -count=1` — expected failure for new tests.
- [ ] **Step 3: Implement** `SiteDatabaseConfig`, raw-map parsing helpers in `sitegen.go`, defaults/validation, `SiteRuntimeMeta.Database`, `runtimeConfig.Database`, server wiring and runtime reuse equality.
- [ ] **Step 4: Add failing registry test** in `server_test.go`: create site with `site.json` `database` config; capture `oldRT := srv.registry.sites["site-a"].rt`; rewrite `site.json` database to different config; reset `lastScan` and trigger rescan; assert `srv.registry.sites["site-a"].rt != oldRT`; repeat with unchanged database config → same runtime pointer.
- [ ] **Step 5: Run full tests** `go test ./... -count=1`; `go vet ./...`; `gofmt -l .`; fix compile/expectations.
- [ ] **Step 6: Commit** `git add sitegen.go server.go runtime.go sitegen_test.go server_test.go && git commit -m "feat: add site database configuration metadata"`.

---

### Task 2: Async handler/notFound runtime with 2s deadline and Promise settlement

**Files:**
- Create: `async.go`
- Modify: `runtime.go`
- Test: `async_test.go` (new; existing `templates_test.go` must remain passing)

**Interfaces:**
- Produces:
  - `type runtimeOperation struct { inst *runtimeInstance; ctx context.Context; cancel context.CancelFunc; deadline time.Time; phase, detail string; inTx atomic.Bool; ... }` with `newRuntimeOperation(inst *runtimeInstance, timeout time.Duration, phase, detail string, onDone func(runtimeHandlerResult)) *runtimeOperation`, `complete(runtimeHandlerResult)`, `isDone() bool`.
  - `runJSWithTimeout(timeout time.Duration, fn func() (goja.Value, error)) (goja.Value, error)`; keep `runJS` delegating with `inst.timeout`.
  - `runOperationJS(op *runtimeOperation, fn func() (goja.Value, error)) (goja.Value, error)` sets `inst.currentOp`, `phase`, `detail`, uses `time.Until(op.deadline)` (≤0 → `errRuntimeTimeout`), restores state.
  - `executeHandlerOperation(handler goja.Callable, rc runtimeRequestContext) runtimeHandlerResult` used by `handleRoute` (and therefore routes/notFound). Starts op, runs initial handler invocation on the event loop; if native Promise (`obj.ClassName()=="Promise"` / exported `*goja.Promise` verified) attaches settlement via a once-initialized JS helper `Promise.resolve(value).then(onFulfilled, onRejected)`; resolves/rejects op with response conversion/error. Sync return path remains identical; sync errors/timeouts map to existing statuses/logs.
  - `runtimeInstance` fields: `currentOp *runtimeOperation`, `opsMu sync.Mutex`, `ops map[*runtimeOperation]struct{}`, `awaitPromise goja.Callable`; op registration/removal; `stop()` cancels all registered ops with `errRuntimeStopped` and unregisters, preserving existing wait logic.
  - Promise rejection error helper converts rejected JS reason to error readable in logs; response conversion panics (getter/Proxy) are recovered into 500 errors, not event-loop panics.
- `handleRoute` uses `executeHandlerOperation`; returns 504 `接口处理超时` for `errRuntimeTimeout`, logs and 500 `接口处理失败` for other errors (same as before). `app.notFound` path automatically gets async support.

- [ ] **Step 1: Write failing tests** in `async_test.go`:
  - `TestRuntimeAsyncHandlers`: test site with routes:
    ```js
    app.get("/api/async", async function (ctx) { await Promise.resolve(); return { ok: true, v: 1 }; });
    app.get("/api/ctx", async function (ctx) { await Promise.resolve(); return ctx.json(201, { made: true }); });
    app.get("/api/undefined", async function (ctx) { await Promise.resolve(); });
    app.get("/api/reject", async function () { await Promise.resolve(); throw new Error("boom"); });
    app.get("/api/sync", function () { return { ok: true }; });
    app.notFound(async function (ctx) { await Promise.resolve(); return ctx.text(404, "async-nf"); });
    ```
    Assert 200 JSON `{"ok":true,"v":1}`, 201 `{"made":true}`, 204 empty, rejected → 500 `接口处理失败` and log has site/route/err (`boom`), sync works, missing path → 404 `async-nf`, HEAD missing path 404 no body.
  - `TestRuntimeAsyncTimeoutAndLatePromise`: use short `runtimeConfig.Timeout=80ms`; route `async function(){ await new Promise(function(){}); return {ok:true}; }`; request → 504 JSON `接口处理超时`; immediately request `/api/ok` (sync) → 200; ensure event loop not stuck. Add route with `await Promise.resolve()` then long loop? test `async function(){ while(true){} }` gets 504 within ~80ms; next request works.
  - `TestRuntimeAsyncResponseGetterError`: async handler resolves object with getter throwing (`Object.defineProperty({}, "bad", { enumerable: true, get: function(){ throw new Error("getter"); } })`) → 500 `接口处理失败`, log includes error, next request 200 (no event-loop contamination).
- [ ] **Step 2: Run tests** `go test ./... -run 'TestRuntimeAsync' -count=1` — expected failure (async not supported).
- [ ] **Step 3: Implement** `async.go` operation lifecycle + promise attach helpers, `runtime.go` `runJSWithTimeout`/handler integration/ops registration/stop cancel; initialize await helper; ensure response converts only on event loop and errors recovered.
- [ ] **Step 4: Run full tests** `go test ./... -count=1` (all existing sync tests must pass), `go vet ./...`, `gofmt -l .`.
- [ ] **Step 5: Commit** `git add async.go runtime.go async_test.go && git commit -m "feat: support async handlers and promise responses in site runtime"`.

---

### Task 3: Async timers and Stop/reload cancellation

**Files:**
- Modify: `async.go`, `runtime.go`
- Test: `async_test.go` (append tests)

**Interfaces:**
- Produces: `executeTimerTask` path supports Promise callbacks by creating a timer `runtimeOperation` with `phase="timer"`, `detail=spec.desc`, and `onDone` that logs timeout/failure and schedules next run if timers are not closed. `timerFired` only starts the timer job on the event loop (does not block the event loop while awaiting). Timer sync behavior unchanged; old timers stop before new timers start (existing Load order).
- `runtimeInstance.stop()` cancels active ops/timers, waits event loop exit, releases refs; async handler blocked on pending Promise returns promptly from Stop.

- [ ] **Step 1: Write failing tests** in `async_test.go`:
  - `TestRuntimeAsyncTimer`: site with `app.every(15, async function () { await Promise.resolve(); console.log("async-tick"); });` and a route `/api/ok` returning ok; start watcher/timers via runtime; wait up to 2s for at least 2 `async-tick` log lines; call `rt.Stop()` and assert no new tick after a short wait.
  - `TestRuntimeAsyncTimerFailureContinues`: short timeout config (80ms); three cron/every tasks? simpler site: `app.every(20, async function () { console.log("before"); await Promise.reject(new Error("timer-boom")); });` plus route `/api/ok`; wait for log `定时任务执行失败` and at least 2 `before` occurrences (continues after failure). Another site/timer with `await new Promise(function(){})` logs `定时任务执行超时` and continues (could use separate subtests with short timeout; assert `/api/ok` still 200).
  - `TestRuntimeStopCancelsAsyncHandler`: site handler `async function(){ await new Promise(function(){}); }` with `Timeout=100ms`; start request goroutine; wait briefly until started (e.g. route logs "waiting" via `console.log`); call `rt.Stop()` and assert it returns in < 500ms and request gets a response (500/504); no leaked goroutine/timer. Also verify `StartWatcher` reload while old async handler pending: old runtime cancelled, new route returns v2 (test `TestRuntimeReloadCancelsInFlightAsync`).
- [ ] **Step 2: Run new tests** `go test ./... -run 'TestRuntimeAsyncTimer|TestRuntimeStopCancelsAsyncHandler|TestRuntimeReloadCancelsInFlightAsync' -count=1` — expected failure.
- [ ] **Step 3: Implement** async timer operation path and stop cancellation; make sure `timersClosed` prevents rescheduling after Stop and old timers are stopped before new runtime starts (existing order).
- [ ] **Step 4: Run full tests** `go test ./... -count=1`, `go vet ./...`, `gofmt -l .`.
- [ ] **Step 5: Commit** `git add async.go runtime.go async_test.go && git commit -m "feat: support async timers and cancel async work on stop"`.

---

### Task 4: GORM runtime DB manager and JS chain API (query/CRUD/raw/exec)

**Files:**
- Modify: `go.mod`, `go.sum`, `runtime.go` (hold `db *runtimeDB`, install `app.db`, close DB in stop)
- Create: `db.go`, `db_api.go`
- Test: `db_test.go` (new)

**Interfaces:**
- `runtimeDB` (in `db.go`):
  - `newRuntimeDB(cfg *SiteDatabaseConfig, siteID string, log *slog.Logger) *runtimeDB`
  - lazy `open() (*gorm.DB, error)` invoked only by worker operations (never at runtime load); reads `os.Getenv(cfg.DSNEnv)` and rejects empty with clear error; selects dialector:
    - mysql: `mysql.New(mysql.Config{DSN: dsn, SkipInitializeWithVersion: true})`
    - postgres: `postgres.Open(dsn)`
    - sqlite: `sqlite.Open(dsn)` (`github.com/glebarez/sqlite`)
    - other: error
  - `gorm.Open(dialector, &gorm.Config{Logger: logger.Default.LogMode(logger.Silent), DisableAutomaticPing: true})`; applies pool settings from config (parse durations, defaults); stores `*gorm.DB` and closes underlying `*sql.DB` in `close()`; synchronization for lazy open/close with mutex; failed open not cached.
  - internal `withContext(ctx) (*gorm.DB, error)`; `queryRows`, `queryFirst`, `queryCount`, `queryPluck`, `createRecords`, `updateRecords`, `deleteRecords`, `rawQuery`, `execSQL` helpers using GORM context and converting rows to JS-friendly Go values (`nil`, bool, string, numeric, `time.Time` → RFC3339Nano string, `[]byte` → string).
- `db_api.go`: `installRuntimeDB()` adds `app.db` JS object with:
  - root methods `table(name)`, `raw(sql, ...args)`, `exec(sql, ...args)` (transaction added in Task 5); each chain method `where`, `select`, `order`, `limit`, `offset` returns a new immutable builder; terminal methods `find`, `first`, `count`, `pluck`, `create`, `update`, `delete`.
  - identifier validation for table/pluck (`^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)?$`); where supports string with `?` args or map object; empty map where ignored; limit/offset non-negative integer; empty create object/array rejects; update/delete without where rejects; errors reject Promises as goja GoError (`err.message` readable); terminal calls require active `inst.currentOp` (throw at load / reject if not in operation).
  - Promise bridge in `async.go`/`db_api.go`: `inst.startDBPromise(op *runtimeOperation, work func(ctx context.Context) (any, error)) goja.Value` creates `vm.NewPromise()` on event loop, runs `work(op.ctx)` in goroutine, posts completion job to event loop; job skips if `op.isDone()`, otherwise resolves/rejects inside `runOperationJS(op, ...)`, recovering errors; late results after timeout/stop never touch VM.
- `newRuntimeInstance` creates `inst.db` when `cfg.Database != nil` and calls `installRuntimeDB` after `installRuntimeApp`; `stop()` closes `inst.db` after refs/timers cleanup (no DB open at load).

- [ ] **Step 1: Add dependencies with Go 1.24 compatibility** using `go get gorm.io/gorm@v1.31.2 gorm.io/driver/mysql@v1.6.0 gorm.io/driver/postgres@v1.6.0 github.com/glebarez/sqlite@v1.11.0`; verify `go.mod` still says `go 1.24.0` (downgrade/add compatible versions if `go mod tidy` tries to raise it).
- [ ] **Step 2: Write failing tests** in `db_test.go`:
  - Helper `newSQLiteTestSite(t, js string)` writes site with `site.json` `database` config `{driver:"sqlite", dsn_env:"XINFU_DB_DSN", ...}` and `t.Setenv("XINFU_DB_DSN", sqliteDSN(filepath.Join(t.TempDir(),"test.db")))`; `sqliteDSN` returns `file:<slash path>?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)`; runtime loaded with short/long timeout as needed. Add helper `queryRowsDirect(t, dsn, sql)` using `database/sql` or a test route to verify DB state.
  - `TestDBChainQueriesAndWrites`: setup route creates table `items(id INTEGER PRIMARY KEY, name TEXT, qty INTEGER, active INTEGER, created_at TEXT)` via `await app.db.exec(...)`; route executes `create` single and array, `find` with where string args/object, select/order/limit/offset, `first` (found/null), `count`, `pluck("name")`, `update` with where, `delete` with where, `raw` select; assert JSON shapes/types/values and direct DB rows. Also verify persistence across a fresh runtime with same DSN.
  - `TestDBWhereParameterizationAndSafety`: inject `"' OR 1=1 --"` as where arg → no rows and table unchanged; object condition with injection string → no rows; invalid table `"items; DROP TABLE items"` and `pluck("bad col")` reject with error; `update`/`delete` without where reject; `create({})`/`create([])` reject; `where` empty object ignored (find returns all).
  - `TestDBMissingEnvAndUnavailable`: runtime with database config but empty `XINFU_DB_DSN`; `/api/plain` static/sync route returns 200; async DB route catching error returns 200 `{caught:true}` or unhandled returns 500; unwritable SQLite DSN path (directory or invalid) returns error but site page still 200; ensure no file created when env missing.
  - `TestDBDisabled`: site without `database` config: route checking `typeof app.db === "undefined"` returns true; no app.db object. Site with database config calling `app.db.exec(...)` at top level of `index.js` fails to load (load phase restriction) and logs/500 does not hang.
  - `TestDBWatcherRefreshesDatabaseConfig`: runtime watcher enabled; route checks whether `app.db` exists / can query; rewrite `site.json` to add/change `database` config (same DSN env); wait for watcher reload; verify new runtime has updated `app.db` behavior. Also verify registry rescan in Task 1 covers runtime pointer refresh.
  - `TestDBDriversSelection`: unit-test `runtimeDB` dialector selection for mysql/postgres/sqlite without real servers (construct dialector or call helper `newDialector`; invalid driver error), and `open()` with valid-format fake MySQL/Postgres DSNs does not require a live server? If driver parse needs network-free open, verify it returns without network or returns driver error cleanly; do not hang. Test `[database]` config validation already in Task 1.
- [ ] **Step 3: Run tests** `go test ./... -run 'TestDB' -count=1` — expected failure.
- [ ] **Step 4: Implement** `runtimeDB`, `db_api.go`, promise bridge in `async.go`, runtime install/close.
- [ ] **Step 5: Run full tests** `go test ./... -count=1`; also `CGO_ENABLED=0 go build -o NUL .` (or `go build ./...`) to verify pure Go build; `go vet ./...`; `gofmt -l .`.
- [ ] **Step 6: Commit** `git add go.mod go.sum runtime.go async.go db.go db_api.go db_test.go && git commit -m "feat: expose lazy GORM database API to site JS"`.

---

### Task 5: Transactions, nested rejection, concurrency and lifecycle tests

**Files:**
- Modify: `db.go`, `db_api.go`, `async.go`, `runtime.go`
- Test: `db_test.go`, `async_test.go`

**Interfaces:**
- `app.db.transaction(fn)` on root object only (not tx/table builders):
  - creates Promise via event loop; starts `tx, err := db.WithContext(op.ctx).Begin()` in worker goroutine (GORM returns a session bound to `*sql.Tx`; verify commit/rollback methods use underlying DB);
  - posts job to event loop to call `fn(txObj)` inside `runOperationJS(op, ...)`, where `txObj` exposes `table`/`raw`/`exec` (same chain builder bound to `tx`), no `transaction`;
  - sync callback result → commit goroutine → post job resolving outer promise with callback value inside `runOperationJS(op, ...)`; callback Promise → attach `.then` so resolved value commits then resolves outer promise, rejected reason rolls back then rejects outer promise (original error preserved); synchronous throw rolls back and rejects outer promise;
  - callback DB error/rollback/commit errors reject outer promise; timeout/Stop cancellation cancels `op.ctx` (sql.Tx rolls back via context) and late continuations do nothing;
  - track `op.inTx` (or runtimeInstance active transaction) and reject nested `app.db.transaction` calls while in transaction; `_` handle cleanup always clears inTx when transaction settles.
- Concurrency: multiple operations can have in-flight DB work; all JS calls/resolutions on event loop; `runtimeDB` close waits in-flight operations/references and closes pool; hot reload old runtime cancels ops and closes old pool.

- [ ] **Step 1: Write failing transaction tests** in `db_test.go`:
  - `TestDBTransactionCommitAndRollback`: routes:
    - `POST /api/tx-commit`: `var out = await app.db.transaction(async function(tx){ await tx.table("items").create({name:"ok",qty:1,created_at:"t"}); return {done:true}; }); return out;` → 200 `{done:true}` and row exists.
    - `POST /api/tx-throw`: transaction creates row then `throw new Error("rollback")` → handler catches and returns `{caught:true}` (or unhandled 500) and row absent; verify rejection path rollback.
    - `POST /api/tx-dberror`: transaction creates duplicate PK or query error after first create → rollback and first row absent; outside transaction SQL error is catchable JS Error with message.
    - `POST /api/tx-nested`: transaction callback tries `app.db.transaction(...)` or `tx.transaction` -> rejects; assert outer rolls back and no hang; verify `typeof tx.transaction === "undefined"`.
  - `TestDBConcurrentRequests`: JS route `async function(ctx){ await app.db.table("items").create(...); var rows = await app.db.table("items").find(); return {n: rows.length}; }`; fire e.g. 6 concurrent `httptest` requests through handler; all 200 and final DB count 6; no response mix-up; static page remains 200 during DB traffic.
  - `TestDBTimeoutAndStopCancelInFlight`: short timeout (80ms) route executes long SQLite query (e.g., recursive CTE summing many rows) or a transaction with a slow query; expect 504 `接口处理超时`; subsequent `/api/ok` returns 200; `Stop()` during in-flight query/transaction returns promptly (<1s) and no goroutine leak. Hot reload while old DB query pending: new runtime route uses new JS/DB config and can query; old pool closed.
  - `TestDBPoolCloseOnStopAndReload`: after `rt.Stop()`, DB handle is closed (e.g., runtimeDB exposes closed state test hook or subsequent op rejects); after reload, new `runtimeDB` pointer differs and writes succeed.
- [ ] **Step 2: Run new tests** `go test ./... -run 'TestDBTransaction|TestDBConcurrent|TestDBTimeoutAndStop|TestDBPoolClose' -count=1` — expected failure.
- [ ] **Step 3: Implement** transaction bridge/promise helpers, nested rejection, DB close/cancel integration in stop/reload.
- [ ] **Step 4: Run full tests** `go test ./... -count=1`, `go vet ./...`, `gofmt -l .`, `CGO_ENABLED=0 go build ./...`.
- [ ] **Step 5: Commit** `git add db.go db_api.go async.go runtime.go db_test.go async_test.go && git commit -m "feat: add async database transactions and lifecycle handling"`.

---

### Task 6: Xinfu contact form persistence, schema initialization, 1-year cleanup, privacy copy

**Files:**
- Modify: `sites/guizhouxinfu/site.toml`, `sites/guizhouxinfu/index.js`, `sites/guizhouxinfu/lib/contact.js`, `sites/guizhouxinfu/lib/pages.js`, `sites/guizhouxinfu/templates/contact.html`, `sites/guizhouxinfu/templates/privacy.html`
- Test: `contact_test.go`, `xinfu_test.go`

**Interfaces:**
- `site.toml` adds:
  ```toml
  [database]
  driver = "sqlite"
  dsn_env = "XINFU_DB_DSN"
  ```
- `contact.js`:
  - exported `post` becomes `async function (ctx)`; preserves request validation order/statuses/error messages and honeypot behavior (honeypot returns 200 new id without DB call); validation returns cleaned values used for insert; before insert lazily ensure schema via cached Promise: `CREATE TABLE IF NOT EXISTS contact_messages (...)` using portable SQLite columns per spec plus `CREATE INDEX IF NOT EXISTS idx_contact_messages_created_at ON contact_messages (created_at)`; reset cached Promise on failure; insert row `{reference:id, name, company, phone, email, interest, message, consent:1, created_at: new Date().toISOString()}` via `app.db.table("contact_messages").create(row)`; on error `console.error("保存联系表单失败", err && err.message ? err.message : err)` and return `ctx.json(500, {ok:false, error:"提交失败，请稍后重试。"})`; success returns existing `200 {ok:true,id}`.
  - exported `cleanup` async function (no ctx): deletes rows where `created_at < cutoff`, cutoff = `new Date(Date.now() - 365*24*60*60*1000).toISOString()`; catches/logs `清理联系表单失败` via `console.error` without throwing (timer continues).
  - `index.js` registers `app.cron("17 3 * * *", contact.cleanup);` (in addition to existing routes/static/notFound).
- `pages.js` contact/privacy `Desc` updated; `contact.html` [chips, intro, note, tip, form intro, consent checkbox, form privacy, success panel, FAQ] and `privacy.html` [chips, lead, collect/use/storage/share/rights/minor/update/contact sections] rewritten per spec: no `不会保存`/`不保存留言`/`仅用于提交时的即时校验`; mention stored consultation data used for business contact, 1 year retention automatic deletion, access/correct/delete via office address/person in charge, collected fields; update date `2026 年 12 月 28 日`; success label/heading like `SUBMITTED / 提交成功`, text confirms received/saved, reference id retained. Also update any inline JS strings if they contain old claims (`site.js` check).
- Tests:
  - Update `contact_test.go` helpers to set `t.Setenv("XINFU_DB_DSN", testSQLiteDSN(t))` before `newTestServer`; use unique temp DB per test; add direct SQLite query helper (driver/sqlite import or `database/sql` via glebarez/modernc) to read rows. Update `TestContactJSHandler`:
    - valid payloads (single + all 8 interests + phone-only/email-only) return 200 id and insert corresponding rows with cleaned fields, reference=id, consent=1, created_at ISO UTC; DB row count matches; no extra columns/data.
    - honeypot returns 200 id and does not insert; 422/400/413/413-UTF8/405 do not insert; invalid database cases.
    - separate `TestContactDBFailureAndMissingEnv`: missing env → static page `/` 200, `/contact` 200, POST contact 500 `提交失败，请稍后重试。` (no file); unwritable/invalid DSN path → same 500; no fake drift.
    - `TestContactCleanup`: generate/copy site, replace `index.js` in temp copy with route `/api/cleanup` calling `require("./lib/contact").cleanup()` (and keep others not needed); insert old row (created_at 400 days ago) and new row via API/direct; call cleanup route; old deleted/new kept; malformed/no table failure logs without crashing (optional).
    - concurrent valid submissions (maybe 2) succeed / unique ids; lazy schema not racing.
  - Update `xinfu_test.go`:
    - pages still 200; contact page contains `提交成功`/`保存`/`1 年` and not old strings; privacy page contains `1 年`/`到期自动删除`/`查阅`/`更正`/`删除`/`办公地址`/`负责人` and not old strings; metadata descriptions (`Desc` in rendered HTML) updated and do not contain old phrases; no-string scan across all 6 rendered pages for `不会保存`, `不保存留言`, `仅用于提交时的即时校验`, `不会用于后续联系`.
    - xinfu tests generating site and loading pages without env still 200 (missing env does not break site).
- [ ] **Step 1: Update tests first** (`contact_test.go`, `xinfu_test.go`) to new expectations and helpers; run `go test ./... -run 'TestContact|TestXinfu' -count=1` — expect failures for old copy/no DB.
- [ ] **Step 2: Implement** site.toml/index.js/contact.js/pages.js/templates changes; ensure `contact.js` functions use only allowed JS (no Node APIs), `console.error` safe, SQL identifiers valid; update any CSS class references only if needed.
- [ ] **Step 3: Run tests** target/full `go test ./... -count=1`; `go vet ./...`; `gofmt -l .`.
- [ ] **Step 4: Commit** `git add sites/guizhouxinfu contact_test.go xinfu_test.go && git commit -m "feat: persist contact form in SQLite with one-year retention"`.

---

### Task 7: Build version 1.5.0, README documentation and local verification

**Files:**
- Modify: `build.ps1`, `README.md`, generated `dist/**` (binaries + `dist/sites/guizhouxinfu/**` + tarball if kept out of git)
- Test: run full suite + local smoke

**Interfaces:**
- `build.ps1` default `1.5.0`; README covers:
  - GORM + async/await architecture/API (all `app.db` methods, transactions, Promise semantics, 2s timeout, load phase restriction, error/timeout/lifecycle behavior).
  - `[database]` config/defaults, env var DSN, supported drivers/dependencies/Go 1.24 compatibility, pool settings, lazy connection failure behavior, `site.json` sanitized metadata and watcher/rescan refresh.
  - Xinfu contact form now persisted in SQLite `/mnt/app/website/data/contact.db`, retention 1 year daily cleanup, schema, env config, privacy copy updated; remove old "不保存/即时校验" claims from all README maintenance/contact/privacy/deployment sections; update data/backup notes (SQLite DB + WAL files in data dir).
  - local verification record (tests + local smoke with temp SQLite) and production deployment section updated for v1.5.0 (pending until Task 8).
- Local smoke: `.\build.ps1 -Version 1.5.0`; verify `dist/sites/guizhouxinfu/site.json` includes sanitized `database`; run `dist\xinfu-site-windows-amd64.exe` with `XINFU_DB_DSN=file:<temp>/contact.db?_pragma=...` (set process env) and verify pages/404/sitemap/robots/static/contact 200 + row persisted; verify missing env → pages 200 contact 500? Can test with server restart or unit tests; README record actual verified commands/results.

- [ ] **Step 1:** `go fmt ./...` / `go vet ./...` / `go test ./... -count=1`; fix anything.
- [ ] **Step 2:** Update `build.ps1` default version and README sections; ensure no stale copy claims remain (`rg "不保存|仅用于提交时的即时校验|不会保存" README.md sites/guizhouxinfu`).
- [ ] **Step 3:** Run `.\build.ps1 -Version 1.5.0`; inspect `dist/sites/guizhouxinfu/site.json` (`database` sanitized, no DSN) and dist layout; run local process smoke with SQLite env; verify HTML/contact/DB row; stop process.
- [ ] **Step 4:** Update README local verification section with actual build/test/smoke results (including DB write and privacy copy checks).
- [ ] **Step 5: Commit** `git add build.ps1 README.md dist/sites dist/xinfu-site-* && git commit -m "feat: build and document database async runtime (v1.5.0)"` (exclude generated tarballs not previously tracked; check `git status` before add).

---

### Task 8: Deploy ECS and verify production SQLite contact form

**Files:**
- Modify: `README.md` (online verification record)
- Remote: `/mnt/app/website` ECS via SSH connection `c-99c959768e5c`

**Steps:**
- [ ] **Step 1:** Build/tar `dist/sites/guizhouxinfu` top-level `guizhouxinfu/`; compute SHA256 of Linux binary and tarball.
- [ ] **Step 2:** Upload binary to `/mnt/app/website/xinfu-site.new`, site tarball to `/tmp/guizhouxinfu.tar.gz`; verify SHA256.
- [ ] **Step 3:** On ECS stop `xinfu-site`; replace site directory atomically-safe (extract to temp/new then replace), permissions 755 dirs/644 files; ensure `config.toml`/`data/ssl-state.json` unchanged; append `XINFU_DB_DSN=file:/mnt/app/website/data/contact.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)` to `/mnt/app/website/aliyun.env` if absent (chmod 600), do not print credentials; replace binary (chmod 755); start service; check active/version/logs.
- [ ] **Step 4:** Verify HTTPS:
  - `/api/healthz` version 1.5.0; pages `/`,`/services`,`/about`,`/scope`,`/contact`,`/privacy` 200; `/nope` 404 custom template; sitemap/robots; static security 404 list; certificates ALB default unchanged and openssl SAN unchanged; `/contact` and `/privacy` copy updated (contains 1 year/自动删除/提交成功, no old phrases).
  - `POST /api/contact` valid payload → 200 id `XF-YYYYMMDD-XXXXXX`; check `/mnt/app/website/data/contact.db` exists and query row via `python3 -c` sqlite3 (or available sqlite tool) verifies id/reference/name/fields; run a second invalid/honeypot request and verify row count unchanged; ensure file under data dir writable, no `leads.jsonl`, data dir contains SSL files + contact.db.
  - Verify static pages still 200 (DB configured/unavailable behavior tested locally; production DB works).
- [ ] **Step 5:** Update README online v1.5.0 verification section with hashes, deployment steps, observed outputs, DB row verification, certificate status; commit `docs: record database async v1.5.0 deployment verification`.
- [ ] **Step 6:** Final full tests `go test ./... -count=1`; `go vet ./...`; then run final fresh review and merge `main` / push `origin/main` per user workflow (final review issues fixed before merge).
