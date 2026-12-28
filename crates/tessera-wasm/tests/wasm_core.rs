mod common;
use bytes::Bytes;
use common::*;
use http::{Method, StatusCode};
use std::future::Future;
use std::task::{Context, Waker};
use tessera_runtime::RuntimeError;

#[tokio::test]
async fn basic_http_and_rebuild_after_trap_or_timeout() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)).unwrap();
    let r = runtime.handle(req(Method::GET, "/", "")).await.unwrap();
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body, Bytes::from_static(b"hello from wasm"));
    assert_eq!(r.headers.get("content-type").unwrap(), "text/plain");
    let r = runtime
        .handle(req(Method::GET, "/status/404", ""))
        .await
        .unwrap();
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    assert_eq!(r.body, Bytes::from_static(b"not found from wasm"));
    let err = runtime
        .handle(req(Method::GET, "/trap", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    let rt2 = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 20)).unwrap();
    let err = rt2.handle(req(Method::GET, "/hang", "")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout));
    assert_eq!(
        rt2.handle(req(Method::GET, "/", "")).await.unwrap().status,
        StatusCode::OK
    );
    let err = runtime
        .handle(req(Method::GET, "/big", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
    // The oversized response must also destroy the instance and recover.
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    runtime.shutdown();
    rt2.shutdown();
}

#[tokio::test]
async fn echo_method_path_query_header_body_and_state_reuse() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)).unwrap();

    let mut request = req(Method::POST, "/echo?x=1", "payload-here");
    request.headers.insert("x-test", "yes".parse().unwrap());
    let r = runtime.handle(request).await.unwrap();
    assert_eq!(r.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(body["method"], "POST");
    assert_eq!(body["path"], "/echo");
    assert_eq!(body["query"], "x=1");
    assert_eq!(body["header"], "yes");
    assert_eq!(body["body"], "payload-here");

    // A successful request keeps the store/instance alive between requests.
    let first: usize = std::str::from_utf8(
        &runtime
            .handle(req(Method::GET, "/counter", ""))
            .await
            .unwrap()
            .body,
    )
    .unwrap()
    .parse()
    .unwrap();
    let second: usize = std::str::from_utf8(
        &runtime
            .handle(req(Method::GET, "/counter", ""))
            .await
            .unwrap()
            .body,
    )
    .unwrap()
    .parse()
    .unwrap();
    assert_eq!(first, 1);
    assert_eq!(second, 2);

    runtime.shutdown();
}

#[tokio::test]
async fn request_body_limit_is_enforced_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let mut config = cfg(dir.path(), 2000);
    config.max_request_body = 4;
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    let err = runtime
        .handle(req(Method::POST, "/echo", "12345"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
    let ok = runtime
        .handle(req(Method::POST, "/echo", "1234"))
        .await
        .unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    runtime.shutdown();
}

#[tokio::test]
async fn fuel_trap_and_response_limit_are_failures() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let mut config = cfg(dir.path(), 5000);
    config.max_response_body = 1024;
    config.wasm.fuel = Some(50_000_000);
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    let ok = runtime.handle(req(Method::GET, "/", "")).await.unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    let err = runtime
        .handle(req(Method::GET, "/big", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );

    let mut fuel_config = cfg(dir.path(), 5000);
    fuel_config.wasm.fuel = Some(1_000_000);
    let runtime = tessera_wasm::spawn_wasm_runtime(fuel_config).unwrap();
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    let err = runtime
        .handle(req(Method::GET, "/hang", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)));
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    runtime.shutdown();
}

#[test]
fn check_wasm_component_accepts_fixture_and_rejects_bad_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("index.wasm");
    std::fs::write(&fixture, include_bytes!("fixtures/wasi_http_guest.wasm")).unwrap();
    tessera_wasm::check_wasm_component(&fixture).unwrap();

    let missing = dir.path().join("missing.wasm");
    assert!(matches!(
        tessera_wasm::check_wasm_component(&missing),
        Err(tessera_wasm::WasmError::Io(_))
    ));

    let corrupt = dir.path().join("corrupt.wasm");
    std::fs::write(&corrupt, b"not wasm at all").unwrap();
    assert!(matches!(
        tessera_wasm::check_wasm_component(&corrupt),
        Err(tessera_wasm::WasmError::Compile(_))
    ));

    let core = dir.path().join("core.wasm");
    // Minimal core wasm module: magic + version 1 (core module layer).
    std::fs::write(&core, [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]).unwrap();
    assert!(matches!(
        tessera_wasm::check_wasm_component(&core),
        Err(tessera_wasm::WasmError::MissingExport(_))
    ));

    let no_export = dir.path().join("no-export.wasm");
    std::fs::write(&no_export, "(component)").unwrap();
    assert!(matches!(
        tessera_wasm::check_wasm_component(&no_export),
        Err(tessera_wasm::WasmError::MissingExport(_))
    ));

    let wrong_export = dir.path().join("wrong-export.wasm");
    std::fs::write(
        &wrong_export,
        r#"(component
            (core module $m (func (export "f")))
            (core instance $i (instantiate $m))
            (func (export "wasi:http/incoming-handler") (canon lift (core func $i "f")))
        )"#,
    )
    .unwrap();
    assert!(matches!(
        tessera_wasm::check_wasm_component(&wrong_export),
        Err(tessera_wasm::WasmError::MissingExport(_))
    ));

    // An unversioned interface instance export must be rejected.
    let unversioned = dir.path().join("unversioned.wasm");
    std::fs::write(
        &unversioned,
        r#"(component
            (core module $m (func (export "handle")))
            (core instance $i (instantiate $m))
            (func $h (canon lift (core func $i "handle")))
            (instance $inst (export "handle" (func $h)))
            (export "wasi:http/incoming-handler" (instance $inst))
        )"#,
    )
    .unwrap();
    let result = tessera_wasm::check_wasm_component(&unversioned);
    assert!(
        matches!(result, Err(tessera_wasm::WasmError::MissingExport(_))),
        "unversioned: {result:?}"
    );

    // Non-patch-versioned names are not valid component interface exports.
    let no_patch = dir.path().join("no-patch.wasm");
    std::fs::write(
        &no_patch,
        r#"(component
            (core module $m (func (export "handle")))
            (core instance $i (instantiate $m))
            (func $h (canon lift (core func $i "handle")))
            (instance $inst (export "handle" (func $h)))
            (export "wasi:http/incoming-handler@0.2" (instance $inst))
        )"#,
    )
    .unwrap();
    let result = tessera_wasm::check_wasm_component(&no_patch);
    assert!(
        matches!(
            result,
            Err(tessera_wasm::WasmError::MissingExport(_))
                | Err(tessera_wasm::WasmError::Compile(_))
        ),
        "no-patch: {result:?}"
    );

    // A versioned interface exporting `handle` with the wrong signature must fail.
    let bad_signature = dir.path().join("bad-signature.wasm");
    std::fs::write(
        &bad_signature,
        r#"(component
            (core module $m (func (export "handle")))
            (core instance $i (instantiate $m))
            (func $h (canon lift (core func $i "handle")))
            (instance $inst (export "handle" (func $h)))
            (export "wasi:http/incoming-handler@0.2.0" (instance $inst))
        )"#,
    )
    .unwrap();
    assert!(matches!(
        tessera_wasm::check_wasm_component(&bad_signature),
        Err(tessera_wasm::WasmError::MissingExport(_))
    ));
}

#[tokio::test]
async fn spawn_reports_load_errors_and_shutdown_stops_worker() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)),
        Err(tessera_wasm::WasmError::Io(_))
    ));
    std::fs::write(dir.path().join("index.wasm"), "(component)").unwrap();
    assert!(matches!(
        tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)),
        Err(tessera_wasm::WasmError::MissingExport(_))
    ));
    std::fs::write(
        dir.path().join("index.wasm"),
        [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00],
    )
    .unwrap();
    assert!(matches!(
        tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)),
        Err(tessera_wasm::WasmError::MissingExport(_))
    ));

    write_fixture(dir.path());
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)).unwrap();
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    runtime.shutdown();
    // After shutdown the worker is gone or rejects further work.
    let result = runtime.handle(req(Method::GET, "/", "")).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn memory_limit_is_enforced_without_killing_host() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let mut config = cfg(dir.path(), 2000);
    config.wasm.max_memory_bytes = 4096;
    match tessera_wasm::spawn_wasm_runtime(config) {
        Err(tessera_wasm::WasmError::Load(_)) | Err(tessera_wasm::WasmError::MissingExport(_)) => {}
        Err(other) => panic!("unexpected spawn error: {other}"),
        Ok(runtime) => {
            let err = runtime.handle(req(Method::GET, "/", "")).await.unwrap_err();
            assert!(matches!(
                err,
                RuntimeError::Failed(_) | RuntimeError::Unavailable(_)
            ));
            runtime.shutdown();
        }
    }
}

#[tokio::test]
async fn guest_exit_maps_to_failed_and_rebuilds_instance() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 2000)).unwrap();
    let first = runtime
        .handle(req(Method::GET, "/counter", ""))
        .await
        .unwrap();
    assert_eq!(&first.body[..], b"1");
    let err = runtime
        .handle(req(Method::GET, "/exit", ""))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Failed(_)), "{err:?}");
    let rebuilt = runtime
        .handle(req(Method::GET, "/counter", ""))
        .await
        .unwrap();
    assert_eq!(rebuilt.status, StatusCode::OK);
    // Instance state was reset by the rebuild after guest exit.
    assert_eq!(&rebuilt.body[..], b"1");
    runtime.shutdown();
}

#[tokio::test]
async fn shutdown_drains_requests_queued_before_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture(dir.path());
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(dir.path(), 100)).unwrap();
    assert_eq!(
        runtime
            .handle(req(Method::GET, "/", ""))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );

    let mut hang = Box::pin(runtime.handle(req(Method::GET, "/hang", "")));
    let mut queued = Box::pin(runtime.handle(req(Method::GET, "/", "")));
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    // Poll once: each handle() sends its command and then waits for the reply.
    assert!(hang.as_mut().poll(&mut cx).is_pending());
    assert!(queued.as_mut().poll(&mut cx).is_pending());
    // Queue order is now: /hang Request, / Request, Shutdown.
    runtime.shutdown();

    let first = hang.await.unwrap_err();
    assert!(matches!(first, RuntimeError::Timeout));
    let second = queued.await.unwrap();
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(second.body, Bytes::from_static(b"hello from wasm"));

    let after = runtime.handle(req(Method::GET, "/", "")).await;
    assert!(matches!(after, Err(RuntimeError::Unavailable(_))));
}

#[test]
fn wasm_runtime_trait_object_is_send_sync() {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<dyn tessera_runtime::SiteRuntime>();
}
