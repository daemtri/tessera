# Tessera 通配符 Host 与 Wasm 定时任务 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add single-label wildcard `[[domains]]` routing and an optional `tessera:scheduler/handler@0.1.0` Wasm `tick(now-ms: u64)` callback with `[wasm] schedule_interval` to Tessera.

**Architecture:** `tessera-config` accepts `*.example.com` in site domains and `wasm.schedule_interval`; `tessera-host` keeps exact and wildcard host maps in its registry (exact > single-label wildcard > default); `tessera-wasm` validates an optional scheduler export, instantiates HTTP + scheduler exports from the same `InstancePre`, and the worker loop invokes `tick` on a timer with the same timeout/fuel/epoch/recovery rules as HTTP requests.

**Tech Stack:** Rust edition 2024, Wasmtime 52.0.1 component bindgen, `wit-bindgen` 0.57.1 on `wasm32-wasip2`, Tokio, existing Tessera config/host/wasm crates.

**Spec:** `docs/superpowers/specs/2026-12-29-shortlink-wasm-site-design.md` (sections 3–4)

## Global Constraints

- Work in `D:\Workspace\novel\贵州馨抚\website`; do not stage/commit untracked `.superpowers/` or `sites/inkos/`.
- `[[domains]]` wildcard support is limited to a single leftmost `*.` label; `*.example.com` matches exactly `a.example.com`, never `example.com` or `a.b.example.com`.
- Match precedence is exact host > single-label wildcard > `default`; exact–exact and wildcard–wildcard duplicates across sites are conflicts, exact + wildcard coexistence is allowed.
- Scheduler WIT package/interface is exactly `tessera:scheduler@0.1.0` / `tessera:scheduler/handler@0.1.0` with `tick: func(now-ms: u64)`.
- `[wasm] schedule_interval` is optional, default disabled, valid range `100ms`–`1h` inclusive.
- Tick runs serially in the Wasm worker (never concurrently with HTTP requests), is bounded by `runtime_timeout`/fuel/epoch, skips missed intervals instead of catching up, and destroys/rebuilds the instance on tick failure.
- Existing JS runtime, Wasm database/keyvalue, and HTTP behavior must not regress.

## Review Focus

1. **Removing/reloading a wildcard site rebuilds both routing maps** — after a wildcard site is removed or its config changes, `x.example.com` must fall through to default/next owner and `has_host` must agree with `resolve`.
2. **Ticks must not starve under continuous traffic** — a steady stream of HTTP requests must still allow scheduled ticks to fire at loop boundaries, and requests must never run concurrently with a tick.
3. **Tick trap/timeout recovery** — a trapping or hanging `tick` must be logged, destroy the instance, and leave subsequent HTTP requests and future ticks working on a fresh instance.
4. **Wildcard config edge cases** — `base_url` coverage and duplicate detection must reject `*.example.com` for `https://example.com` / `https://a.b.example.com`, accept it for `https://s.example.com`, and reject malformed wildcard hosts.
5. **Optional vs required scheduler export** — components without the export still load when `schedule_interval` is unset; the same component must fail load/`tessera check` when `schedule_interval` is set; a malformed scheduler export is always rejected.

---

### Task 1: Config Support for Wildcard Domains and `schedule_interval`

**Files:**
- Modify: `crates/tessera-config/src/site.rs`
- Modify: `crates/tessera-config/tests/config.rs`

**Interfaces:**
- Consumes: existing `normalize_domain(raw, field, allow_wildcard)`, `parse_duration_unbounded`, `parse_site_config`.
- Produces:
  - `tessera_config::WasmConfig { pub max_memory_bytes: u64, pub fuel: Option<u64>, pub env: BTreeMap<String, String>, pub mounts: Vec<WasmMount>, pub schedule_interval: Option<Duration> }` (`Default` = `None`).
  - `parse_site_config` accepts `[[domains]] host = "*.example.com"` and validates `base_url` host coverage via `fn domain_covers_host(domain: &str, host: &str) -> bool`.

- [ ] **Step 1: Write failing config tests**

In `crates/tessera-config/tests/config.rs`:
- Update existing `site_base_url_and_domain_rules`: remove `"*.example.com"` from `bad_host` list (it is now valid coverage for base host `x.example.com`).
- Add `site_domains_allow_single_label_wildcards`:
  - `id="demo"`, `base_url="https://s.example.com"`, domains `s.example.com` + `*.example.com` parses; `cfg.domains.iter().map(|d| d.host.as_str())` equals `["s.example.com", "*.example.com"]`.
  - `base_url="https://s.example.com"` with only `*.example.com` parses (wildcard covers `s.example.com`).
  - `base_url="https://example.com"` with only `*.example.com` fails (root not covered).
  - `base_url="https://a.b.example.com"` with only `*.example.com` fails (multi-label not covered).
  - Reject host values: `"*foo.com"`, `"a.*.com"`, `"*.*.example.com"`, `"*."`, `"*.127.0.0.1"`, `"*.example.com:80"`, `"*.example.com/path"`.
  - Duplicate wildcard (`*.example.com` then `*.EXAMPLE.com.`) fails; `example.com` + `*.example.com` on `base_url="https://example.com"` succeeds.
- Add `wasm_schedule_interval_validation`:
  - Wasm entry `SiteEntryKind::Wasm` with `[wasm]\nschedule_interval = "60s"` parses to `Some(Duration::from_secs(60))`; `"100ms"` and `"1h"` parse.
  - Absent `schedule_interval` yields `None`; `WasmConfig::default().schedule_interval` is `None`.
  - Invalid values `"0"`, `"50ms"`, `"3601s"`, `"2h"`, `"abc"`, `"60"`, `""` fail with error text containing `wasm.schedule_interval`.
  - JS entry (`SiteEntryKind::Js`) with `[wasm]\nschedule_interval = "60s"` still fails (`[wasm]` only for Wasm sites).

Run: `cargo test -p tessera-config --test config -j 2`
Expected: FAIL (wildcard hosts rejected, unknown field `schedule_interval`).

- [ ] **Step 2: Implement config parsing**

In `crates/tessera-config/src/site.rs`:
- Add `pub schedule_interval: Option<Duration>` to `WasmConfig` and in `Default` set `schedule_interval: None`.
- In `RawWasm` add `schedule_interval: Option<String>`.
- In `parse_wasm`, parse `raw.schedule_interval`:
  - `None => None`.
  - `Some(value)`: `parse_duration_unbounded(&value)` mapped to `ConfigError::invalid("wasm.schedule_interval", err.to_string())`; reject if `< Duration::from_millis(100)` or `> Duration::from_secs(3600)` with `ConfigError::invalid("wasm.schedule_interval", "时长必须在 100ms–1h 之间")`; include `schedule_interval` in returned `WasmConfig`.
- In `parse_site_config` domains loop change `normalize_domain(host_raw, &host_field, false)` to `normalize_domain(host_raw, &host_field, true)`.
- Replace `if !seen_hosts.contains(&base_host)` with `if !domains.iter().any(|domain| domain_covers_host(&domain.host, &base_host))`.
- Add helper:
  - `fn domain_covers_host(domain: &str, host: &str) -> bool`: exact equality returns true; for `domain.strip_prefix("*.") == Some(base)`, return true only when `host.strip_suffix(base)` yields `prefix`, `prefix.strip_suffix('.')` yields `label`, and `label` is non-empty and contains no `'.'`.

Run: `cargo test -p tessera-config --test config -j 2`
Expected: PASS.

- [ ] **Step 3: Commit**

```bash
git add crates/tessera-config/src/site.rs crates/tessera-config/tests/config.rs
git commit -m "feat(config): allow single-label wildcard domains and wasm schedule interval"
```

---

### Task 2: Wildcard Host Routing in `tessera-host`

**Files:**
- Modify: `crates/tessera-host/src/registry.rs`
- Modify: `crates/tessera-host/tests/host_core.rs`

**Interfaces:**
- Consumes: `SiteConfig.domains: Vec<DomainConfig>` from Task 1; existing `normalize_host`, `SiteRegistry`, `SiteSlot`, `build_routing`, `apply_slot`, `conflict_reason`, `assign_with_precedence`, `apply_assignment`, `remove_site_locked`, `reload_site`, `scan`, `rescan`.
- Produces:
  - Internal `enum DomainEntry { Exact(String), Wildcard(String) }` and `fn parse_domain_entry(raw: &str) -> Option<DomainEntry>` (`Wildcard(base)` keyed by base without `*.`; rejects empty/`*`-containing/malformed hosts).
  - `RegistryState` and `Assignment` gain `wildcards: HashMap<String, Arc<SiteSlot>>` (key = wildcard base, e.g. `"example.com"` for `*.example.com`).
  - `fn build_routing(slots) -> (HashMap<String, Arc<SiteSlot>>, HashMap<String, Arc<SiteSlot>>, Option<Arc<SiteSlot>>)` returning `(hosts, wildcards, default_slot)`.
  - `SiteRegistry::resolve(host)` and `has_host(host)` semantics: exact → split host at first `.` and look up remaining base in `wildcards` (only if left label non-empty) → default (resolve only).

- [ ] **Step 1: Write failing wildcard routing/conflict tests**

In `crates/tessera-host/src/registry.rs` `#[cfg(test)] mod tests`:
- Add helper `fn slot_with_toml(id: &str, toml_body: &str) -> Arc<SiteSlot>` using `tessera_config::parse_site_config(id, toml_body, SiteEntryKind::Js).unwrap()` and `runtime: None, error: None`; and helper `fn registry_from_slots(slots: BTreeMap<String, Arc<SiteSlot>>) -> SiteRegistry` building routing + `RegistryState { slots, hosts, wildcards, default_slot, retired: vec![] }` (needs `shutdown_tx` as in `registry_with_slot`).
- Add tests in `crates/tessera-host/src/registry.rs` tests:
  - `wildcard_routes_exact_then_single_label_then_default`:
    - slots: `"wild"` with domains `*.example.com` (base_url `https://s.example.com`), `"exact"` with `api.example.com` (base_url `https://api.example.com`), `"fallback"` with `default = true` and `fallback.test`.
    - assert `resolve("api.example.com")` id `"exact"` (exact beats wildcard).
    - `resolve("x.example.com")` id `"wild"`.
    - `resolve("a.b.example.com")` id `"fallback"` (multi-label does not match wildcard).
    - `resolve("example.com")` id `"fallback"` (root does not match wildcard).
    - `resolve("unknown.test")` id `"fallback"`.
    - `has_host("x.example.com") == true`, `has_host("api.example.com") == true`, `has_host("a.b.example.com") == false`, `has_host("example.com") == false`, `has_host("unknown.test") == false`.
    - Also `"other"` with `*.sub.example.com` resolves `x.sub.example.com` to `"other"`.
  - `removing_wildcard_site_releases_route_and_restores_default`:
    - build registry from wildcard + fallback; call `registry.remove_site_locked("wild")`; assert `resolve("x.example.com")` now returns default fallback and `has_host("x.example.com") == false`.
  - `wildcard_scan_duplicate_conflict_and_exact_coexist`:
    - disk sites `aaa` (`*.example.com`, base_url `https://s.example.com`, JS `app.get("/", function(){ return "aaa"; });`), `zzz` (same wildcard), `exact` (`api.example.com`, base_url `https://api.example.com`, JS returns `"exact"`).
    - `SiteRegistry::scan` with `capture_logs`: resolve `x.example.com` → `aaa`; `api.example.com` → `exact`; `zzz` rejected (`!slots.contains_key("zzz")`); logs contain `duplicate host *.example.com` or `duplicate or invalid host` and `site_dir=zzz`.
- Add test in `crates/tessera-host/tests/host_core.rs`:
  - `wildcard_host_routes_through_router_with_https_redirect`: site `wild` (`base_url="https://go.example.com"`, domains `go.example.com` + `*.go.example.com`, JS `app.get("/", function(){ return "wild:" + ctx.host; });`); `Host: abc.go.example.com` → body `"wild:abc.go.example.com"` (JSON string including quotes, i.e. `br#""wild:abc.go.example.com""#`); `Host: a.b.go.example.com` → 404 (no default); request `Host: abc.go.example.com` with `x-forwarded-proto: http` → 301 Location `https://go.example.com/` (uses site's `base_url`, from resolve).
- Run: `cargo test -p tessera-host -j 2`
- Expected: FAIL (wildcard hosts treated invalid/not routed).

- [ ] **Step 2: Implement wildcard routing in registry**

In `crates/tessera-host/src/registry.rs`:
- Add `DomainEntry` + `parse_domain_entry`.
- Add `wildcards` to `RegistryState`, `Assignment`, and all constructors/destructuring (`scan`, `registry_with_slot` test helper, `assign_with_precedence`, `apply_assignment`, `remove_site_locked`, `reload_site`, `build_routing` callers).
- Update `scan`: parse each site's domains into `Vec<DomainEntry>`; check emptiness/conflict (`Exact` checks `hosts`, `Wildcard` checks `wildcards`); on success insert into corresponding map; log/duplicate message uses `*.{base}` for wildcard conflicts.
- Update `apply_slot` signature to accept `wildcards: &mut HashMap<String, Arc<SiteSlot>>`; parse domains; reject duplicate host with formatted host (`*.<base>` for wildcard); insert after validation. Update `assign_with_precedence` and `conflict_reason` to track exact hosts + wildcard bases separately (same rules).
- Update `build_routing` to populate both maps.
- Update `resolve` and `has_host` as specified (exact first, then single-label split).
- Run: `cargo test -p tessera-host -j 2`
- Expected: PASS, including existing host tests.

- [ ] **Step 3: Commit**

```bash
git add crates/tessera-host/src/registry.rs crates/tessera-host/tests/host_core.rs
git commit -m "feat(host): route single-label wildcard domains with exact precedence"
```

---

### Task 3: Scheduler WIT, Export Validation, Fixture and `tessera check`

**Files:**
- Create: `crates/tessera-wasm/wit/deps/tessera-scheduler/handler.wit`
- Modify: `crates/tessera-wasm/wit/world.wit`
- Create: `crates/tessera-wasm/src/scheduler.rs`
- Modify: `crates/tessera-wasm/src/lib.rs`, `crates/tessera-wasm/src/host.rs`
- Modify: `crates/tessera/src/main.rs`
- Create fixture crate: `crates/tessera-wasm/tests/fixtures/scheduler_guest/{Cargo.toml,src/lib.rs,wit/world.wit,wit/deps/...}`
- Create binary: `crates/tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm`
- Modify: `.gitignore`
- Create: `crates/tessera-wasm/tests/wasm_scheduler.rs` (validation tests first; tick tests added in Task 4)
- Modify: `crates/tessera/tests/cli.rs`

**Interfaces:**
- Consumes: `ProxyPre`, `Proxy`, `validate_exports`, `build_pre`, `compile_and_validate`, `check_component`, `Loaded`, `SiteRuntime`, `tessera_config::WasmConfig.schedule_interval` (Task 1).
- Produces:
  - Canonical WIT `crates/tessera-wasm/wit/deps/tessera-scheduler/handler.wit`:
    ```wit
    package tessera:scheduler@0.1.0;

    interface handler {
      tick: func(now-ms: u64);
    }
    ```
  - World in `crates/tessera-wasm/wit/world.wit`: `world scheduler-export { export tessera:scheduler/handler@0.1.0; }`.
  - `crates/tessera-wasm/src/scheduler.rs` bindgen module (`path: "wit"`, `world: "scheduler-export"`, `exports: { default: async }`), exposing `SchedulerExport`, `scheduler_export_present(component, engine) -> Result<bool, WasmError>`, `validate_scheduler_export(instance_pre, component, engine) -> Result<bool, WasmError>`, `call_tick(&SchedulerExport, &mut Store<HostState>, now_ms: u64) -> wasmtime::Result<()>` (async).
  - Public API: `pub fn check_wasm_component_with_schedule(path: &Path, schedule_interval: Option<Duration>) -> Result<(), WasmError>`; existing `check_wasm_component(path)` calls it with `None`.
  - `Loaded` gains `scheduler: Option<SchedulerExport>`; `HostPre` (replacing direct `ProxyPre<HostState>` storage) holds the `ProxyPre` plus `has_scheduler: bool`.

- [ ] **Step 1: Add WIT + scheduler-export fixture crate and build it**

- Add canonical WIT file and `scheduler-export` world.
- Create `crates/tessera-wasm/tests/fixtures/scheduler_guest/Cargo.toml`:
  - `[package] name = "wasi-scheduler-guest"`, `version = "0.1.0"`, `edition = "2021"`, `[workspace]`, `[lib] crate-type = ["cdylib"]`, dependency `wit-bindgen = "0.57.1"`.
- Copy WASI WIT deps from `%USERPROFILE%\.cargo\registry\src\*\wasip2-1.0.4+wasi-0.2.12\wit\deps\*.wit` into `scheduler_guest/wit/deps/` (cli, clocks, filesystem, http, io, random, sockets) and copy canonical scheduler WIT to `scheduler_guest/wit/deps/tessera-scheduler/handler.wit`.
- `scheduler_guest/wit/world.wit`:
  ```wit
  package fixture:scheduler;

  world scheduler-guest {
    import wasi:cli/stdout@0.2.12;
    import wasi:cli/stderr@0.2.12;
    import wasi:cli/stdin@0.2.12;
    import wasi:clocks/monotonic-clock@0.2.12;
    import wasi:clocks/wall-clock@0.2.12;
    import wasi:random/random@0.2.12;
    import wasi:io/poll@0.2.12;
    import wasi:io/error@0.2.12;
    import wasi:io/streams@0.2.12;
    import wasi:http/types@0.2.12;
    import wasi:http/outgoing-handler@0.2.12;
    export wasi:http/incoming-handler@0.2.12;
    export tessera:scheduler/handler@0.1.0;
  }
  ```
  (If WIT resolution complains about package versions, inspect the copied `.wit` package declarations and align `@0.2.12`; or replace explicit proxy imports with `include wasi:http/proxy@0.2.12;` plus required imports.)
- `scheduler_guest/src/lib.rs`: `wit_bindgen::generate!({ path: "wit", world: "scheduler-guest", generate_all });` export a `Component` implementing `exports::wasi::http::incoming_handler::Guest` and `exports::tessera::scheduler::handler::Guest`.
  - State: `static TICKS: AtomicU64`, `LAST_NOW: AtomicU64`, `TRAP_NEXT: AtomicBool`, `HANG_NEXT: AtomicBool`.
  - `tick(now_ms)`: if `HANG_NEXT.swap(false)` loop `std::hint::spin_loop()`; if `TRAP_NEXT.swap(false)` panic; else increment `TICKS` and store `now_ms` in `LAST_NOW`.
  - HTTP `handle`: path `/ticks` → 200 text `"{TICKS}:{LAST_NOW}"`; `/trap-tick` → set `TRAP_NEXT`, 200 `"ok"`; `/hang-tick` → set `HANG_NEXT`, 200 `"ok"`; anything else → 200 `"ok"` (use generated `wasi::http::types` to build `OutgoingResponse`, write body, `ResponseOutparam::set`).
- Add `.gitignore` entries for `crates/tessera-wasm/tests/fixtures/scheduler_guest/Cargo.lock` and `crates/tessera-wasm/tests/fixtures/scheduler_guest/target/`.
- Build and copy:
  ```powershell
  cargo build --manifest-path crates/tessera-wasm/tests/fixtures/scheduler_guest/Cargo.toml --target wasm32-wasip2 --release --target-dir target
  Copy-Item target/wasm32-wasip2/release/wasi_scheduler_guest.wasm crates/tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm
  ```
  Expected: build succeeds; binary exists. Do not commit fixture `Cargo.lock`/`target`.

- [ ] **Step 2: Write failing validation/check tests and implement export validation**

Add `crates/tessera-wasm/tests/wasm_scheduler.rs` (validation tests, helper writes fixture bytes to temp `index.wasm`):
- `scheduler_export_is_optional_and_checked`:
  - `check_wasm_component(fixture_path("wasi_http_guest.wasm"))` is `Ok(())` (no scheduler export, no schedule).
  - `check_wasm_component(fixture_path("wasi_scheduler_guest.wasm"))` is `Ok(())`.
  - `check_wasm_component_with_schedule(&http_guest, Some(Duration::from_millis(100)))` is `Err(WasmError::MissingExport(_))` mentioning `tessera:scheduler/handler@0.1.0`.
  - `check_wasm_component_with_schedule(&scheduler_guest, Some(Duration::from_millis(100)))` is `Ok(())`.
  - Wrong-signature component written as WAT to temp file:
    ```wat
    (component
      (core module $m (func (export "tick") (param i32)))
      (core instance $i (instantiate $m))
      (func $t (canon lift (core func $i "tick")))
      (instance $inst (export "tick" (func $t)))
      (export "tessera:scheduler/handler@0.1.0" (instance $inst))
    )
    ```
    assert `check_wasm_component` returns `Err(WasmError::MissingExport(msg))` where `msg` contains `tessera:scheduler/handler@0.1.0` (validate scheduler export before HTTP handle in `validate_exports` so the scheduler signature error is the reported one).
  - Runtime load: `spawn_wasm_runtime(cfg_with_schedule(write http fixture, Some(100ms)))` returns `Err(WasmError::MissingExport(_))`; with scheduler fixture + Some(100ms) returns `Ok` (shutdown it).
- In `crates/tessera/tests/cli.rs` add `check_site_requires_scheduler_export_when_schedule_interval_configured`:
  - Wasm site with `index.wasm` = `wasi_http_guest.wasm` and `site.toml` containing `[wasm]\nschedule_interval = "60s"` → `tessera check --site <dir>` fails, stderr contains `tessera:scheduler/handler@0.1.0`.
  - Same site without `[wasm] schedule_interval` → check succeeds.
  - Wasm site with `wasi_scheduler_guest.wasm` and `schedule_interval = "60s"` → check succeeds.

Implement host changes:
- `crates/tessera-wasm/src/scheduler.rs`: bindgen world, `SchedulerExport`, `scheduler_export_present` (scan `component.component_type().exports(engine)` for exact name `tessera:scheduler/handler@0.1.0`), `validate_scheduler_export` (if present, run `bindings::SchedulerExportPre::new(instance_pre.clone())` and map failure to `WasmError::MissingExport("scheduler export tessera:scheduler/handler@0.1.0 has incompatible tick signature: ...")`), and `call_tick` awaiting exported `tick`.
- `host.rs`: replace `ProxyPre<HostState>` storage in `build_pre`/`Loaded` with `HostPre { proxy_pre: ProxyPre<HostState>, has_scheduler: bool }`; `validate_exports(component, engine, require_scheduler)` validates scheduler export first (if present/required) then HTTP `handle` as today; `compile_and_validate(engine, bytes, require_scheduler)`; `check_component(path, require_scheduler)`; `check_wasm_component(path)` delegates `false`; new `check_wasm_component_with_schedule(path, schedule_interval)` delegates `schedule_interval.is_some()`; `run_worker` calls `compile_and_validate(&engine, &bytes, config.wasm.schedule_interval.is_some())`.
- `instantiate`: use `pre.proxy_pre.instance_pre().instantiate_async(&mut store).await` to get raw `Instance`, then `Proxy::new(&mut store, &instance)` and `if pre.has_scheduler { Some(SchedulerExport::new(&mut store, &instance)?) }`. Keep existing timeout wrappers and error text style.
- `crates/tessera/src/main.rs` `check_site_dir`: call `tessera_wasm::check_wasm_component_with_schedule(&dir.join("index.wasm"), loaded.config.wasm.as_ref().and_then(|w| w.schedule_interval))`.
- `crates/tessera-wasm/src/lib.rs`: export new `check_wasm_component_with_schedule`; add `mod scheduler;`.

Run:
```bash
cargo test -p tessera-wasm --test wasm_scheduler -j 2
cargo test -p tessera-wasm --test wasm_core -j 2
cargo test -p tessera --test cli -j 2
```
Expected: PASS (Task 4 will add tick runtime tests to `wasm_scheduler.rs`).

- [ ] **Step 3: Commit**

```bash
git add .gitignore crates/tessera-wasm/wit crates/tessera-wasm/src crates/tessera-wasm/tests/fixtures/scheduler_guest crates/tessera-wasm/tests/fixtures/wasi_scheduler_guest.wasm crates/tessera-wasm/tests/wasm_scheduler.rs crates/tessera/src/main.rs crates/tessera/tests/cli.rs
git commit -m "feat(wasm): add scheduler WIT, optional tick export validation and fixture"
```

---

### Task 4: Worker Tick Scheduling, Recovery and Tests

**Files:**
- Modify: `crates/tessera-wasm/src/host.rs`
- Modify: `crates/tessera-wasm/tests/wasm_scheduler.rs`

**Interfaces:**
- Consumes: `HostPre`, `Loaded { store, proxy, scheduler }` from Task 3, `call_tick`, `scheduler::SchedulerExport`, `Instant`, `std::sync::mpsc::RecvTimeoutError`.
- Produces: worker loop that calls `process_tick(...)` on schedule; no public API change.

- [ ] **Step 1: Write failing tick runtime tests**

Add to `crates/tessera-wasm/tests/wasm_scheduler.rs` (helper `scheduler_runtime(dir, timeout_ms, schedule_interval) -> Arc<dyn SiteRuntime>` writing scheduler fixture; `async fn ticks(runtime) -> (u64, u64)` GET `/ticks` parse `"count:last_now"`; `async fn wait_ticks(runtime, min, deadline_ms) -> (u64, u64)` polling every 20 ms; use `tokio::time::sleep`):
- `ticks_fire_on_schedule_and_not_without_interval`:
  - runtime with `schedule_interval = Some(100ms)` and timeout 2s → `wait_ticks(..., 2, 3000)` returns count >= 2 and `last_now > 1_600_000_000_000`; record count, sleep 150ms, `ticks()` count is larger.
  - runtime with `schedule_interval = None` (same fixture) → sleep 350ms → `/ticks` returns count `0`.
- `ticks_are_not_starved_by_continuous_requests`:
  - runtime interval 100ms; loop for 700ms sending `GET /ticks` every 10ms; assert final count >= 2 (loop-boundary tick executes between requests).
- `tick_trap_and_timeout_rebuild_instance_and_continue`:
  - runtime interval 100ms, timeout 300ms, start; `wait_ticks(3, 3000)` (count >= 3, record previous count); `GET /trap-tick`; poll until a `/ticks` response has count reset below the previous count (fresh instance) and then `wait_ticks(1, 3000)` succeeds (ticks resume). Then `GET /hang-tick`; sleep 500ms (tick hangs and times out); poll until a `/ticks` request succeeds again (worker destroyed the hung instance and rebuilt) and `wait_ticks(1, 3000)` succeeds; assert subsequent `GET /` status 200. (Use generous 3s deadlines; do not assert exact counts beyond the reset check.)
- `shutdown_stops_worker`:
  - runtime interval 100ms; wait count >= 1; `runtime.shutdown()`; sleep 150ms; `runtime.handle(get("/ticks"))` returns `Err(RuntimeError::Unavailable(_))`.

Run: `cargo test -p tessera-wasm --test wasm_scheduler -j 2`
Expected: FAIL (ticks never fire / counter stays 0).

- [ ] **Step 2: Implement periodic tick in worker loop**

In `crates/tessera-wasm/src/host.rs`:
- Add `fn now_unix_ms() -> u64` using `SystemTime::now().duration_since(UNIX_EPOCH)` mapped to `u64` saturating/as_millis.
- Add `async fn invoke_tick(loaded: &mut Loaded, config: &WasmConfig, now_ms: u64) -> Result<(), RequestFailure>`: reset stdio, `begin_request()` + cancel guard, `configure_store(&mut loaded.store, config, Instant::now() + config.runtime_timeout)`, call `scheduler::call_tick(exports, &mut loaded.store, now_ms).await` wrapped with `tokio::time::timeout(config.runtime_timeout, ...)`; map errors via `map_call_error`; on success disarm cancel guard.
- Add `fn process_tick(rt, loaded, config, engine, pre, mounts, databases)`: if `loaded.is_none()` try `instantiate_with_timeout` (on Err log `tracing::error!(site=%config.site_id, kind="instantiate_failed", "wasm scheduled tick failed")` and return); get `now_ms`; `rt.block_on(async { timeout(config.runtime_timeout, invoke_tick(...)).await })`; flush stdio; on failure set `*loaded = None` and log `tracing::error!(site = %config.site_id, kind = if timeout {"timeout"} else {"failed"}, "wasm scheduled tick failed")` (do not log guest error payloads).
- Rewrite `run_worker` loop:
  - `let schedule_interval = config.wasm.schedule_interval;`
  - `let mut next_tick: Option<Instant> = schedule_interval.map(|d| Instant::now() + d);`
  - Loop:
    - If `next_tick` is `Some(due)` and `Instant::now() >= due`: call `process_tick(...)`; set `next_tick = schedule_interval.map(|d| Instant::now() + d)`; `continue`.
    - If `next_tick` is `Some(due)`: `rx.recv_timeout(due.saturating_duration_since(Instant::now()))`: on `Ok(Request)` process request; on `Ok(Shutdown)` break; on `Err(Timeout)` continue; on `Err(Disconnected)` break.
    - If `next_tick` is `None`: existing blocking `rx.recv()` loop.
  - Ensure `stop_background`/shutdown semantics unchanged; worker exit drops timer automatically.

Run:
```bash
cargo test -p tessera-wasm --test wasm_scheduler -j 2
cargo test -p tessera-wasm -j 2
```
Expected: PASS, including existing wasm tests.

- [ ] **Step 3: Commit**

```bash
git add crates/tessera-wasm/src/host.rs crates/tessera-wasm/tests/wasm_scheduler.rs
git commit -m "feat(wasm): run scheduled tick callbacks in worker loop"
```

---

### Task 5: README Documentation and Full Workspace Verification

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: verified behavior from Tasks 1–4.
- Produces: updated user documentation.

- [ ] **Step 1: Update README**

- `site.toml` example `[[domains]]`: document `host = "*.example.com"` single-label wildcard, exact > wildcard > default precedence, exact/wildcard conflict rules, and certificate binding for wildcard domains (DNS-01).
- `[wasm]` config block: add `schedule_interval = "60s"` (optional, default off, `100ms`–`1h`, requires scheduler export).
- New subsection "Wasm 定时任务（`tessera:scheduler`）": WIT `package tessera:scheduler@0.1.0; interface handler { tick: func(now-ms: u64); }`; export name; validation rules (optional when unset, required when configured); serial worker loop, timeout/fuel/epoch limits, skip missed intervals, failure logging/rebuild, hot reload/shutdown; minimal guest export example using `wit-bindgen`.
- `tessera check` note: validates scheduler export when `schedule_interval` is configured.

- [ ] **Step 2: Full verification**

Run:
```bash
cargo test -p tessera-config -j 2
cargo test -p tessera-host -j 2
cargo test -p tessera-wasm -j 2
cargo test -p tessera -j 2
cargo test --workspace -j 2
cargo check --workspace --all-targets -j 2
```
Expected: all pass, zero failures.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: document wildcard domains and wasm scheduler"
```
