# Multi-Database Connections + Read/Write Splitting Implementation Plan (v1.6.0)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans or superpowers:subagent-driven-development. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `[databases.<name>]` named connections, per-connection read replicas with round-robin + primary fallback, and callable `app.db` / explicit `read`/`write` handles, preserving legacy `[database]` compatibility, and ship v1.6.0.

**Architecture:** Generate sanitized `databases` map in `site.json`; runtime manages a lazy pool per named connection (one primary + optional replica pools) inside a `runtimeDatabases` manager. Each JS connection object has auto-routing endpoints plus explicit read/write handles; read operations try replicas round-robin then fall back to primary; writes/transactions always use primary. JS `app.db` is a callable function object with default-connection proxies and named properties.

**Tech Stack:** existing Go 1.24 / goja / GORM / pure-Go SQLite / MySQL / PostgreSQL stack; no new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-28-multi-database-connections-design.md`

## Global Constraints

- Keep `go.mod` `go 1.24.0` and `CGO_ENABLED=0` build.
- Legacy `[database]` and legacy `site.json.database` must keep working; `[database]` and `[databases]` cannot co-exist in `site.toml`.
- Only sanitized env names (`dsn_env`, `read_dsn_envs`) may appear in `site.json`; never DSN values in source/generated files/logs.
- Per-request/timer 2s total timeout context applies to all DB attempts/fallback; late host DB results remain ignored; stale-op DB calls reject `操作已结束`.
- Read operations: `find/first/count/pluck/raw`; write operations: `create/update/delete/exec/transaction`; transactions always primary including reads inside tx.
- Read fallback: round-robin read pools; try all replicas; all fail/missing env -> WARN log (site, connection, error summary; no SQL params/body) -> primary; primary failure rejects with primary error.
- New version default `1.6.0`; README/build/deploy updated; production Xinfu uses `[databases.main]` default with unchanged `LEGACY_DB_DSN`.
- Never log form data/DSN/SQL parameter values; preserve existing contact validation/privacy copy and all v1.5.0 behavior.

## Review Focus

1. **Mixed config/legacy compatibility:** `[database]` old source still works; legacy `site.json.database` still works; both source formats coexist check errors; no secrets in generated metadata.
2. **Routing correctness:** writes/transactions never touch read pools; read-only handle rejects writes and lacks exec/transaction; write handle forces primary reads; all read terminals (including raw) route reads; tx reads use tx primary.
3. **Read failure fallback:** one bad replica tries next; all bad falls back primary; timeout/cancel stops retries; missing env on one named connection doesn't break other connections/static pages; warn log redaction.
4. **Pool lifecycle/config reload:** lazy open per pool, failed open not cached, Stop/reload closes primary+all read pools, site.json databases change recreates runtime; old runtime stop waits requests.
5. **Callable app.db API:** no-config undefined; callable + properties + default proxies; no-default errors clear; connection names reserved validation; concurrency/async context unaffected.
6. **Xinfu regression:** migrated site.toml/contact persistence/cleanup/privacy/copy/tests/build unchanged behavior.

---

### Task 1: Unified multi-database config, generator, runtime metadata, Xinfu migration

**Files:** `sitegen.go`, `server.go`, `runtime.go`, `sites/guizhouxinfu/site.toml`, tests `sitegen_test.go`, `server_test.go`.

**Interfaces:**
- `SiteDatabaseConfig` add `ReadDSNEnvs []string` (json/toml `read_dsn_envs,omitempty`) and `Default bool` (`default,omitempty`).
- `SiteSource.Databases map[string]*SiteDatabaseConfig`; `SiteRuntimeMeta.Databases map[string]*SiteDatabaseConfig` (`databases,omitempty`); retain `SiteRuntimeMeta.Database *SiteDatabaseConfig` (`database,omitempty`) for old site.json compatibility; `runtimeConfig.Databases map[string]*SiteDatabaseConfig`; retain `runtimeConfig.Database *SiteDatabaseConfig` legacy for existing runtime tests/internal.
- `loadSiteSource`: parse either legacy `[database]` (allowed fields + `read_dsn_envs`, reject `default`? legacy treated as default; allow? spec says no default field; reject unknown/default) or `[databases]` map; error if both; validate names regex + reserved; validate defaults (at most one true; single connection gets default true if none; multi none allowed); normalize legacy to `{"default": cfg(Default:true)}`; `database`/`databases` excluded from `Data`. Generate `site.json` with `Databases` (not legacy `Database`).
- `server.go` runtimeConfig passes `Databases` and legacy `Database`; runtime reuse equality compares both; `siteRuntime.Load` copies both from meta.
- Migrate `sites/guizhouxinfu/site.toml`: replace `[database]` with `[databases.main]` (`driver="sqlite"`, `dsn_env="LEGACY_DB_DSN"`, `default=true`).
- Tests: update `TestGenerateSiteDatabaseConfig`/`TestGenerateExampleSite` to `meta.Databases["default"|"main"]`; add multi/read env/default rules/invalid tests (both formats, empty, bad/reserved name, >1 default, bad read env, duplicate read env, legacy default rejection); update registry rescan test to `Databases`; add legacy `site.json.database` watcher/runtime config compatibility test.

- [ ] **Step 1:** Add failing config/generator tests for new formats + legacy + invalid cases + Xinfu migration; run and see RED.
- [ ] **Step 2:** Implement `sitegen.go` parsing/validation/meta; update `server.go`/`runtime.go` fields and Load; migrate Xinfu `site.toml`; run target tests GREEN.
- [ ] **Step 3:** Run `go test ./... -count=1`, `go vet ./...`; commit `feat: add multi-database config metadata`.

---

### Task 2: Runtime multi-connection manager + read/write splitting + pool lifecycle

**Files:** `db.go`, `runtime.go`; tests `db_test.go` (and adapt existing tests).

**Interfaces:**
- Replace single `runtimeDB` with `runtimeDatabases` manager:
  - `newRuntimeDatabases(cfgs map[string]*SiteDatabaseConfig, siteID string, log *slog.Logger) *runtimeDatabases` normalizing defaults/read envs/default selection; `nil` if empty.
  - `runtimeDatabases.close()` closes all connections' primary/replica pools; `closed` state exposed for tests; `connection(name) (*dbConnection, bool)`, `defaultConnection()`, sorted `names()`.
  - `dbConnection`: cfg, `closed atomic.Bool`, write pool + read pools (each lazy with own mutex, same pool settings), `nextRead atomic.Uint64`; `openWrite() (*gorm.DB, error)`, `openReadPool(p)`, `runWrite(ctx, fn)`, `runRead(ctx, fn)` implementing round-robin attempts + fallback primary with WARN log. `newDBDialector` reused; GORM silent; env missing/error not cached; context cancellation stops retry loop.
  - `runtimeInstance.db *runtimeDatabases`; normalize `runtimeConfig.Databases` else legacy `runtimeConfig.Database` (`default` name/Default true) in `newRuntimeInstance`; stop closes manager.
  - Existing `dbFind/dbFirst/...` functions unchanged (take `*gorm.DB`).
- Tests: multi named SQLite files isolation; env missing on one connection doesn't affect other/static; lazy open/no file with env set until op; read round-robin sequence; one bad replica tries next; all bad fallback primary with log warn + query; primary failure error; no replicas read primary; write/exec never hit reads; read handle rejection/no exec/no transaction; write handle reads primary; tx reads/writes primary; timeout cancels retries; Stop/reload closes all pools; legacy Database config still works.

- [ ] **Step 1:** Add failing manager/routing tests in `db_test.go` using SQLite files and direct `siteRuntime`/server; run RED.
- [ ] **Step 2:** Implement `db.go` manager/pools/read routing; wire into `runtime.go` normalization/stop.
- [ ] **Step 3:** Run full tests/vet; commit `feat: add per-site multi-database pools and read fallback`.

---

### Task 3: JS callable `app.db`, named connections, read/write handles, transactions per connection

**Files:** `db_api.go`, `async.go` (promise helpers), `runtime.go`; tests `db_test.go`, maybe `async_test.go`.

**Interfaces:**
- `installRuntimeDB` installs callable `app.db` JS function object (via small JS wrapper) exposing default proxies (`table/raw/exec/transaction/read/write`) and named connection properties; connection objects `app.db("name")`/`app.db.name` with `table/raw/exec/transaction/read/write`; read endpoint `table/raw` only; write endpoint `table/raw/exec/transaction`; builder route enum `dbRouteAuto/dbRouteRead/dbRouteWrite`, tx base pointer; write terminals on read route reject `只读连接不支持写操作`.
- `runtimeInstance` helpers `dbRunRead(ctx, tx, connName, fn)`, `dbRunWrite(ctx, tx, connName, fn)`; `startDBPromise` unchanged; `startTransactionPromise(op, connName, callback)` uses connection write pool primary; tx object built with tx pointer; nested tx rejected via op.inTx (across connections).
- Update all builder/root/endpoint creation signatures consistently; preserve current behavior when single default connection.
- Tests: callable/property/named access/default & no-default error messages; single connection auto default; legacy default name; named isolation; explicit read/write routing and rejections; tx primary/read-in-tx; no-config undefined; existing DB/contact tests pass.

- [ ] **Step 1:** Add failing JS API/named/read-write handle tests (plus update existing helper config usage to new fields where needed); run RED.
- [ ] **Step 2:** Implement db_api refactor + async transaction connection handling + runtime install; update tests expectations; run GREEN.
- [ ] **Step 3:** Full tests/vet/CGO=0 build; commit `feat: expose named database connections and read/write handles to JS`.

---

### Task 4: Build v1.6.0, README, local smoke

**Files:** `build.ps1`, `README.md`, `dist/**`.

- Update default version 1.6.0 and docs for `[databases.<name>]`, legacy compatibility, read/write splitting, callable app.db/explicit handles, fallback/logging, Xinfu migration, pool lifecycle, deployment/env (unchanged LEGACY_DB_DSN), tests/local verification.
- Run full tests/vet, `.\build.ps1 -Version 1.6.0`; verify dist/sites/guizhouxinfu/site.json has `databases.main` default sanitized and contact works; local multi-connection smoke if useful; update README local verification; commit `feat: build and document multi-database connections (v1.6.0)`.

---

### Task 5: Deploy ECS v1.6.0, online verification, final review/merge

- Tar site, upload binary/site package, replace, restart (preserve aliyun.env/config/data/ssl), verify healthz 1.6.0, pages/404/sitemap/robots/static security/copy, contact POST writes SQLite row, ALB cert unchanged, no warnings; update README online verification with hashes/results; commit `docs: record multi-database connections v1.6.0 deployment verification`.
- Run fresh whole-branch review, fix Critical/Important with RED→GREEN tests, rebuild/redeploy if code changed, update README hashes, merge `main` and push `origin/main`.
