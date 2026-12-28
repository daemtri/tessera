//! WASI Preview 2 host context for Wasm site instances.
//!
//! Task 6 wires an empty-but-network-capable WASI context. Task 7 extends
//! [`build_wasi_ctx`] and [`build_host_state`] with `[wasm.env]`, filesystem
//! preopens, captured stdio and the `wasi:config/store` implementation.

// The config-store crate is wired in Task 7; keep the dependency visible here
// so the crate manifest stays warning-free until then.
use wasmtime_wasi_config as _;

use wasmtime::component::ResourceTable;
use wasmtime::{StoreLimits, StoreLimitsBuilder};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

/// Per-store state shared by WASI and `wasi:http` host implementations.
pub(crate) struct HostState {
    pub(crate) wasi: WasiCtx,
    pub(crate) http: WasiHttpCtx,
    pub(crate) table: ResourceTable,
    pub(crate) limits: StoreLimits,
}

/// Build the store state for a new component instance.
pub(crate) fn build_host_state(config: &crate::WasmConfig) -> HostState {
    let max_memory = usize::try_from(config.wasm.max_memory_bytes).unwrap_or(usize::MAX);
    let limits = StoreLimitsBuilder::new()
        .memory_size(max_memory)
        .trap_on_grow_failure(true)
        .build();
    HostState {
        wasi: build_wasi_ctx(config),
        http: WasiHttpCtx::new(),
        table: ResourceTable::new(),
        limits,
    }
}

/// Build the WASI context shared by all requests handled by one instance.
pub(crate) fn build_wasi_ctx(_config: &crate::WasmConfig) -> WasiCtx {
    let mut builder = WasiCtxBuilder::new();
    // Standard WASI networking is open by default; no target/address/port
    // restrictions are applied. Task 7 adds env, mounts, settings and stdio
    // capture on top of this baseline.
    builder.inherit_network();
    builder.allow_ip_name_lookup(true);
    builder.build()
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl WasiHttpView for HostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: Default::default(),
        }
    }
}
