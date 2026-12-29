mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tessera_wasm::{WasmError, check_wasm_component, check_wasm_component_with_schedule};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn write_fixture_bytes(dir: &Path, source: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(fixture(source), dir.join("index.wasm")).unwrap();
}

#[test]
fn scheduler_export_is_optional_and_checked() {
    let http_guest = fixture("wasi_http_guest.wasm");
    let scheduler_guest = fixture("wasi_scheduler_guest.wasm");

    // Components without a scheduler export remain valid when no schedule is configured.
    check_wasm_component(&http_guest).unwrap();
    check_wasm_component(&scheduler_guest).unwrap();

    // Configuring schedule_interval requires the scheduler export.
    let err = check_wasm_component_with_schedule(&http_guest, Some(Duration::from_millis(100)))
        .unwrap_err();
    match err {
        WasmError::MissingExport(message) => {
            assert!(
                message.contains("tessera:scheduler/handler@0.1.0"),
                "unexpected error: {message}"
            );
        }
        other => panic!("expected MissingExport, got {other:?}"),
    }
    check_wasm_component_with_schedule(&scheduler_guest, Some(Duration::from_millis(100))).unwrap();
    check_wasm_component_with_schedule(&http_guest, None).unwrap();

    // A malformed scheduler export is rejected even without a configured schedule.
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad-scheduler.wasm");
    std::fs::write(
        &bad,
        r#"(component
            (core module $m (func (export "tick")))
            (core instance $i (instantiate $m))
            (func $t (canon lift (core func $i "tick")))
            (instance $inst (export "tick" (func $t)))
            (export "tessera:scheduler/handler@0.1.0" (instance $inst))
        )"#,
    )
    .unwrap();
    match check_wasm_component(&bad) {
        Err(WasmError::MissingExport(message)) => {
            assert!(
                message.contains("tessera:scheduler/handler@0.1.0"),
                "unexpected error: {message}"
            );
        }
        other => panic!("expected MissingExport for malformed scheduler export, got {other:?}"),
    }
}

#[test]
fn spawn_requires_scheduler_export_only_when_schedule_interval_is_set() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture_bytes(dir.path(), "wasi_http_guest.wasm");
    let mut config = cfg(dir.path(), 2000);
    config.wasm.schedule_interval = Some(Duration::from_millis(100));
    match tessera_wasm::spawn_wasm_runtime(config) {
        Err(WasmError::MissingExport(message)) => {
            assert!(message.contains("tessera:scheduler/handler@0.1.0"));
        }
        Err(other) => panic!("expected MissingExport, got {other:?}"),
        Ok(_) => panic!("expected MissingExport, got a running runtime"),
    }

    // Same component loads when no schedule is configured.
    let mut config = cfg(dir.path(), 2000);
    config.wasm.schedule_interval = None;
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    runtime.shutdown();

    // Scheduler fixture loads with a configured schedule.
    let dir2 = tempfile::tempdir().unwrap();
    write_fixture_bytes(dir2.path(), "wasi_scheduler_guest.wasm");
    let mut config = cfg(dir2.path(), 2000);
    config.wasm.schedule_interval = Some(Duration::from_millis(100));
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    runtime.shutdown();
}
