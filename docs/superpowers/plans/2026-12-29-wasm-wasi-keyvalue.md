# WASI Keyvalue Support Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `wasi:keyvalue@0.2.0-draft` (store/atomics/batch) to Wasm site instances via `wasmtime-wasi-keyvalue`, verify existing WASI Preview 2 clocks/random/http/sockets/io/filesystem/cli/config support, and document the supported/unsupported WASI protocol matrix.

**Architecture:** `HostState` in `crates/tessera-wasm/src/wasi.rs` owns one `WasiKeyValueCtx` per Wasm store; `build_linker` in `crates/tessera-wasm/src/host.rs` links `wasmtime-wasi-keyvalue` against that context and the existing `ResourceTable`. The test guest fixture is extended with keyvalue/clocks/random routes (reusing one `open("")` bucket for the instance) and rebuilt to `wasi_http_guest.wasm`; README documents the matrix and unsupported proposals.

**Tech Stack:** Rust edition 2024, wasmtime 52.0.1, `wasmtime-wasi-keyvalue = "52.0.1"`, `wit-bindgen` fixture on `wasm32-wasip2`, existing Boa-less Wasm runtime.

**Spec:** `docs/superpowers/specs/2026-12-29-wasm-wasi-keyvalue-design.md`

## Global Constraints

- Branch `wasm-wasi-keyvalue`; do not commit untracked `sites/inkos/`.
- Pure Rust, no `unsafe`, no new environment-variable config, no `site.toml` fields.
- Use `wasmtime-wasi-keyvalue = "52.0.1"` matching existing Wasmtime `52.0.1`; do not upgrade wasmtime crates.
- Each Wasm site instance owns isolated `WasiKeyValueCtx` + `ResourceTable`; only bucket identifier `""` works; guest must `open("")` once and keep the `bucket` resource; data resets when the instance is destroyed/rebuilt or process restarts; no cross-site buckets and no persistence.
- Existing Wasm component export validation (`wasi:http/incoming-handler@0.2.<numeric>`) and all existing WASI behaviors must remain unchanged.
- Rebuild fixture with `wasm32-wasip2`; never commit fixture `Cargo.lock` or fixture `target/` (both gitignored).
- Final verification: `cargo test -p tessera-wasm -j 2`, `cargo test --workspace -j 2`, `cargo check --workspace --all-targets -j 2`.

## Review Focus

1. Guest reuses one opened `bucket` across requests so writes persist in the same Wasm instance; reopening per request follows upstream snapshot semantics and is documented as guest contract — test cross-request set/get and `open("")` contract.
2. Instance rebuild after trap/timeout/reload creates a fresh empty KV store rather than reusing host state — test trap rebuild clears an existing key.
3. Two Wasm site instances never share keyvalue data — test two runtimes with distinct `site_id`s.
4. `wasi:keyvalue@0.2.0-draft` WIT version and `HostState`/`ResourceTable` borrow wiring link and instantiate correctly — fixture imports the exact WIT; existing `wasi:http` fixture tests must still instantiate.
5. Existing WASI Preview 2 protocols remain linked after adding keyvalue — existing `wasi_caps.rs` tests plus new clocks/random coverage.

---

### Task 1: Link `wasi:keyvalue` and Extend Wasm Fixture/Tests

**Files:**
- Modify: `Cargo.toml`
- Modify: `crates/tessera-wasm/Cargo.toml`
- Modify: `crates/tessera-wasm/src/wasi.rs`
- Modify: `crates/tessera-wasm/src/host.rs`
- Modify: `crates/tessera-wasm/tests/wasi_caps.rs`
- Modify: `crates/tessera-wasm/tests/fixtures/guest/wit/world.wit`
- Create: `crates/tessera-wasm/tests/fixtures/guest/wit/deps/keyvalue/{store.wit,atomic.wit,batch.wit,watch.wit,world.wit}`
- Modify: `crates/tessera-wasm/tests/fixtures/guest/src/lib.rs`
- Rebuild (commit binary): `crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm`
- Modify: `Cargo.lock`

**Interfaces:**
- Consumes: existing `HostState { wasi, http, table, limits, config_vars, stdio }`, `build_linker`, `build_host_state`, fixture `wasi:http/proxy` guest.
- Produces:
  - `wasmtime_wasi_keyvalue = "52.0.1"` workspace dependency and `crates/tessera-wasm` dependency.
  - `HostState.keyvalue: WasiKeyValueCtx` initialized with `WasiKeyValueCtxBuilder::new().build()`.
  - `pub(crate) fn keyvalue_view(state: &mut HostState) -> WasiKeyValue<'_>` in `wasi.rs`.
  - `build_linker` registers `wasmtime_wasi_keyvalue::add_to_linker(&mut linker, keyvalue_view)`.
  - Guest fixture routes listed in Step 2.

- [ ] **Step 1: Add dependency and copy keyvalue WIT into the guest fixture**

In root `Cargo.toml` workspace dependencies add (next to `wasmtime-wasi-config`):

```toml
wasmtime-wasi-keyvalue = "52.0.1"
```

In `crates/tessera-wasm/Cargo.toml` dependencies add:

```toml
wasmtime-wasi-keyvalue.workspace = true
```

Run `cargo fetch` so the crate source is available, then copy the five files from `wasmtime-wasi-keyvalue-52.0.1/wit/deps/keyvalue/` (`store.wit`, `atomic.wit`, `batch.wit`, `watch.wit`, `world.wit`) into `crates/tessera-wasm/tests/fixtures/guest/wit/deps/keyvalue/`.

Extend `crates/tessera-wasm/tests/fixtures/guest/wit/world.wit` to:

```wit
package fixture:host;

world config-imports {
  import wasi:config/store@0.2.0-rc.1;
}

world keyvalue-imports {
  include wasi:keyvalue/imports@0.2.0-draft;
}
```

- [ ] **Step 2: Extend the guest fixture with keyvalue, clocks, and random routes**

In `crates/tessera-wasm/tests/fixtures/guest/src/lib.rs` add a second generated bindings module:

```rust
mod keyvalue_store {
    wit_bindgen::generate!({
        path: "wit",
        world: "fixture:host/keyvalue-imports",
        generate_all,
    });
}
```

Keep one persistent bucket per guest component instance using `std::cell::RefCell` in a `thread_local!` slot (lazy `open("")` on first use), never reopening per request. Add these routes before the default response:

| Route | Behavior |
| --- | --- |
| `/kv-open?bucket=<id>` | Call `store::open(id)` (missing id = `""`). Success: 200 body `ok`; `Error::NoSuchStore`: 404 body `no-such-store`; other error: 500 body `err`. |
| `/kv-set?key=K&value=V` | Missing key/value: 400 `missing arg`; `bucket.set(K, V.as_bytes())` ok: 200 `ok`; error: 500 `err`. |
| `/kv-get?key=K` | Missing key: 400 `missing arg`; `Some(bytes)`: 200 with raw bytes; `None`: 200 empty body; error: 500 `err`. |
| `/kv-exists?key=K` | 200 `true`/`false`; missing key 400; error 500 `err`. |
| `/kv-delete?key=K` | 200 `ok`; missing key 400; error 500 `err`. |
| `/kv-list` | 200 comma-joined sorted keys (`keys.sort(); keys.join(",")`); error 500 `err`. |
| `/kv-inc?key=K&delta=D` | `delta` u64 (default 1); invalid delta 400 `invalid delta`; call `atomics::increment(&bucket, K, delta)`; ok 200 decimal value; error 500 `err`. |
| `/kv-batch-set?pairs=k1:v1,k2:v2` | Split commas then first `:`; malformed entry 400 `invalid pairs`; call `batch::set_many`; ok 200 `ok`; error 500 `err`. |
| `/kv-batch-get?keys=k1,k2` | Call `batch::get_many`; format each result as `key=value` for `Some((key, value))` and `missing` for `None`, joined by `\n`; 200 text; error 500 `err`. |
| `/kv-batch-delete?keys=k1,k2` | Call `batch::delete_many`; ok 200 `ok`; error 500 `err`. |
| `/clock` | Read `wasi::clocks::wall_clock::now()` and `wasi::clocks::monotonic_clock::now()`; 200 body `wall=<seconds>.<nanoseconds> mono=<ticks>`. |
| `/random?bytes=N` | Parse usize N (default 16); call `wasi::random::random::get_random_bytes(N as u64)`; 200 lowercase hex string. |

Use the `wasi` crate already in the fixture for clocks/random; reuse the existing `query_param` helper for query values. Query values for keys/values/pairs are plain ASCII in tests.

- [ ] **Step 3: Rebuild and commit the guest fixture binary**

Run:

```bash
cargo build --manifest-path crates/tessera-wasm/tests/fixtures/guest/Cargo.toml --target wasm32-wasip2 --release --target-dir target
cp target/wasm32-wasip2/release/wasi_http_guest.wasm crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm
```

Expected: guest build succeeds and `crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm` is updated. Do not add fixture `Cargo.lock`/target to git.

- [ ] **Step 4: Add failing integration tests**

Add to `crates/tessera-wasm/tests/wasi_caps.rs`:

```rust
#[tokio::test]
async fn keyvalue_is_per_instance_and_persists_across_requests() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 3000)).unwrap();

    for (uri, expected) in [
        ("/kv-set?key=alpha&value=one", "ok"),
        ("/kv-get?key=alpha", "one"),
        ("/kv-exists?key=alpha", "true"),
        ("/kv-set?key=beta&value=two", "ok"),
        ("/kv-list", "alpha,beta"),
        ("/kv-delete?key=alpha", "ok"),
        ("/kv-exists?key=alpha", "false"),
        ("/kv-get?key=alpha", ""),
        ("/kv-open?bucket=other", "no-such-store"),
        ("/kv-open?bucket=", "ok"),
        ("/kv-set?key=counter&value=5", "ok"),
        ("/kv-inc?key=counter&delta=3", "8"),
        ("/kv-batch-set?pairs=k1:v1,k2:v2", "ok"),
        ("/kv-batch-get?keys=k1,missing,k2", "k1=v1\nmissing\nk2=v2"),
        ("/kv-batch-delete?keys=k1,k2", "ok"),
    ] {
        let resp = runtime.handle(get(uri)).await.unwrap();
        let expected_status = if uri == "/kv-open?bucket=other" {
            http::StatusCode::NOT_FOUND
        } else {
            http::StatusCode::OK
        };
        assert_eq!(resp.status, expected_status, "{uri}");
        assert_eq!(resp.body, bytes::Bytes::from(expected.to_string()), "{uri}");
    }
    let overflow = runtime
        .handle(get("/kv-inc?key=counter&delta=18446744073709551615"))
        .await
        .unwrap();
    assert_eq!(overflow.status, http::StatusCode::INTERNAL_SERVER_ERROR);
    assert!(String::from_utf8_lossy(&overflow.body).starts_with("err"));

    // A guest trap destroys the instance; the rebuilt instance starts with an empty KV.
    runtime.handle(get("/kv-set?key=ephemeral&value=1")).await.unwrap();
    assert!(runtime.handle(get("/trap")).await.is_err());
    let cleared = runtime.handle(get("/kv-get?key=ephemeral")).await.unwrap();
    assert_eq!(cleared.status, http::StatusCode::OK);
    assert!(cleared.body.is_empty());
    runtime.shutdown();

    // Two Wasm site instances are isolated.
    let site_b = root.path().join("site-b");
    std::fs::create_dir_all(&site_b).unwrap();
    write_fixture(&site_b);
    let mut cfg_a = cfg(&site, 3000);
    cfg_a.site_id = "wasm-a".into();
    let mut cfg_b = cfg(&site_b, 3000);
    cfg_b.site_id = "wasm-b".into();
    let rt_a = tessera_wasm::spawn_wasm_runtime(cfg_a).unwrap();
    let rt_b = tessera_wasm::spawn_wasm_runtime(cfg_b).unwrap();
    rt_a.handle(get("/kv-set?key=shared&value=a")).await.unwrap();
    let b_before = rt_b.handle(get("/kv-get?key=shared")).await.unwrap();
    assert!(b_before.body.is_empty());
    rt_b.handle(get("/kv-set?key=shared&value=b")).await.unwrap();
    assert_eq!(
        rt_a.handle(get("/kv-get?key=shared")).await.unwrap().body,
        bytes::Bytes::from_static(b"a")
    );
    assert_eq!(
        rt_b.handle(get("/kv-get?key=shared")).await.unwrap().body,
        bytes::Bytes::from_static(b"b")
    );
    rt_a.shutdown();
    rt_b.shutdown();
}

#[tokio::test]
async fn clocks_and_random_are_available() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 2000)).unwrap();

    let clock = runtime.handle(get("/clock")).await.unwrap();
    assert_eq!(clock.status, http::StatusCode::OK);
    let clock_text = String::from_utf8_lossy(&clock.body);
    assert!(clock_text.contains("wall="), "{clock_text}");
    assert!(clock_text.contains("mono="), "{clock_text}");

    let random = runtime.handle(get("/random?bytes=16")).await.unwrap();
    assert_eq!(random.status, http::StatusCode::OK);
    let text = String::from_utf8_lossy(&random.body);
    assert_eq!(text.len(), 32, "{text}");
    assert!(text.bytes().all(|b| b.is_ascii_hexdigit()));
    let random2 = runtime.handle(get("/random?bytes=16")).await.unwrap();
    assert_ne!(random.body, random2.body);
    runtime.shutdown();
}
```

- [ ] **Step 5: Run tests and verify RED**

Run: `cargo test -p tessera-wasm --test wasi_caps -j 2`

Expected: FAIL during component load/instantiation with a message that component imports cannot be linked (missing `wasi:keyvalue` host implementation). If the fixture itself does not compile, fix fixture code/WIT and rebuild first; the RED failure must be the unlinked keyvalue imports.

- [ ] **Step 6: Implement keyvalue host state and linker registration**

In `crates/tessera-wasm/src/wasi.rs`:
- Import `wasmtime_wasi_keyvalue::{WasiKeyValue, WasiKeyValueCtx, WasiKeyValueCtxBuilder};`
- Add `pub(crate) keyvalue: WasiKeyValueCtx,` to `HostState`.
- In `build_host_state`, initialize `keyvalue: WasiKeyValueCtxBuilder::new().build(),`.
- Add:
  ```rust
  pub(crate) fn keyvalue_view(state: &mut HostState) -> WasiKeyValue<'_> {
      let HostState { keyvalue, table, .. } = state;
      WasiKeyValue::new(keyvalue, table)
  }
  ```

In `crates/tessera-wasm/src/host.rs`:
- Import `keyvalue_view` from `crate::wasi`.
- In `build_linker`, after `wasmtime_wasi_config::add_to_linker`, register:
  ```rust
  wasmtime_wasi_keyvalue::add_to_linker(&mut linker, keyvalue_view)
      .map_err(|err| WasmError::Load(format!("failed to add WASI keyvalue imports: {err:#}")))?;
  ```

- [ ] **Step 7: Run tessera-wasm tests and verify GREEN**

Run: `cargo test -p tessera-wasm -j 2`

Expected: PASS (all existing Wasm tests plus new keyvalue, isolation, rebuild, clocks/random tests).

- [ ] **Step 8: Commit**

```bash
git add Cargo.lock Cargo.toml crates/tessera-wasm/Cargo.toml crates/tessera-wasm/src/wasi.rs crates/tessera-wasm/src/host.rs crates/tessera-wasm/tests/wasi_caps.rs crates/tessera-wasm/tests/fixtures/guest/wit/world.wit crates/tessera-wasm/tests/fixtures/guest/wit/deps/keyvalue crates/tessera-wasm/tests/fixtures/guest/src/lib.rs crates/tessera-wasm/tests/fixtures/wasi_http_guest.wasm
git commit -m "feat(wasm): add wasi keyvalue support and capability tests"
```

---

### Task 2: README WASI Protocol Matrix and Full Verification

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: verified Wasm WASI support from Task 1.
- Produces: documented supported/unsupported WASI protocol matrix and keyvalue lifecycle contract.

- [ ] **Step 1: Update README Wasm section**

In the `标准 WASI Preview 2 能力` list of `README.md` add after the `wasi:config/store` bullet:

- **`wasi:keyvalue`（`0.2.0-draft`）**：链接 `store` / `atomics` / `batch`，每个 Wasm 站点实例拥有独立的内存 keyvalue 上下文（仅 bucket 标识 `""` 有效，其他标识返回 `no-such-store`）；guest 需在实例存活期间只 `open("")` 一次并复用返回的 `bucket` 资源，后续请求即可跨请求读写同一份数据；实例因 trap、超时、热重载或进程重启重建后数据清空，不支持跨站点 bucket 共享或持久化；`wasi:keyvalue/watch` 未提供。
- **暂不支持的 WASI 接口**：`wasi:crypto`（WASI 0.2 WIT 仍不稳定，Wasmtime 52 没有组件级 host crate，仅存在旧 preview1 witx 适配）、`wasi:url`（上游尚无标准 WIT 接口定义）、`wasi:threads`（preview1 核心线程 ABI，`wasmtime-wasi-threads` 最新仅到 Wasmtime 46 且官方明确声明不适合多租户嵌入，组件模型线程能力尚未上游稳定）。

Keep the existing bullets for `wasi:http`、`wasi:sockets`、`wasi:filesystem`、`wasi:config/store`、环境和 `wasi:cli`/`wasi:clocks`/`wasi:random`/`wasi:io` unchanged.

- [ ] **Step 2: Verify docs and full workspace**

Run:

```bash
rg -n "wasi:keyvalue|wasi:crypto|wasi:url|wasi:threads" README.md
cargo test --workspace -j 2
cargo check --workspace --all-targets -j 2
git status --short --branch
```

Expected: README mentions keyvalue and all three unsupported interfaces; both cargo commands succeed; git status shows only `README.md` modified plus untracked `sites/inkos/`.

- [ ] **Step 3: Commit**

```bash
git add README.md
git commit -m "docs: document wasm wasi keyvalue support and boundaries"
```
