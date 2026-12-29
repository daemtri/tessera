//! Optional `tessera:scheduler@0.1.0` export validation and invocation.

use wasmtime::component::types::{ComponentFunc, ComponentItem};
use wasmtime::component::{Accessor, Component, HasData, InstancePre};
use wasmtime::Engine;

use crate::WasmError;
use crate::wasi::HostState;

mod bindings {
    wasmtime::component::bindgen!({
        path: "wit",
        world: "scheduler-export",
    });
}

pub(crate) use bindings::SchedulerExport;

pub(crate) const SCHEDULER_HANDLER_INTERFACE: &str = "tessera:scheduler/handler@0.1.0";

fn project_scheduler_tick(
    component: &Component,
    engine: &Engine,
) -> Result<Option<ComponentFunc>, WasmError> {
    for (name, export) in component.component_type().exports(engine) {
        if name != SCHEDULER_HANDLER_INTERFACE {
            continue;
        }
        let ComponentItem::ComponentInstance(instance) = export.ty else {
            return Err(WasmError::MissingExport(format!(
                "scheduler export {SCHEDULER_HANDLER_INTERFACE} is not an interface instance"
            )));
        };
        let Some(tick_export) = instance.get_export(engine, "tick") else {
            return Err(WasmError::MissingExport(format!(
                "scheduler export {SCHEDULER_HANDLER_INTERFACE} is missing callable `tick`"
            )));
        };
        let ComponentItem::ComponentFunc(tick) = tick_export.ty else {
            return Err(WasmError::MissingExport(format!(
                "scheduler export {SCHEDULER_HANDLER_INTERFACE} has a non-function `tick`"
            )));
        };
        return Ok(Some(tick));
    }
    Ok(None)
}

pub(crate) fn validate_scheduler_export(
    instance_pre: &InstancePre<HostState>,
    component: &Component,
    engine: &Engine,
) -> Result<bool, WasmError> {
    let Some(tick) = project_scheduler_tick(component, engine)? else {
        return Ok(false);
    };
    if !tick.async_() {
        return Err(WasmError::MissingExport(format!(
            "scheduler export {SCHEDULER_HANDLER_INTERFACE} has an incompatible tick signature: expected async func(now-ms: u64)"
        )));
    }
    tick.typecheck::<(u64,), ()>(&instance_pre.instance_type())
        .map_err(|err| {
            WasmError::MissingExport(format!(
                "scheduler export {SCHEDULER_HANDLER_INTERFACE} has an incompatible tick signature: {err:#}"
            ))
        })?;
    Ok(true)
}

pub(crate) async fn call_tick<T, D>(
    exports: &SchedulerExport,
    accessor: &Accessor<T, D>,
    now_ms: u64,
) -> wasmtime::Result<()>
where
    T: Send,
    D: HasData,
{
    let handler = exports.tessera_scheduler_handler();
    handler.call_tick(accessor, now_ms).await
}
