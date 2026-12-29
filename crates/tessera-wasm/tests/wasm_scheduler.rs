mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tessera_config::{WasmMount, WasmMountSource};
use tessera_runtime::{RuntimeError, SiteRuntime};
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

fn scheduler_runtime(
    dir: &Path,
    timeout_ms: u64,
    schedule_interval: Option<Duration>,
) -> Arc<dyn SiteRuntime> {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(
        fixture("wasi_scheduler_guest.wasm"),
        dir.join("index.wasm"),
    )
    .unwrap();
    let mut config = cfg(dir, timeout_ms);
    config.wasm.schedule_interval = schedule_interval;
    tessera_wasm::spawn_wasm_runtime(config).unwrap()
}

async fn ticks(runtime: &Arc<dyn SiteRuntime>) -> (u64, u64) {
    let resp = runtime.handle(get("/ticks")).await.unwrap();
    assert_eq!(resp.status, 200);
    let body = String::from_utf8_lossy(&resp.body);
    let (count, last_now) = body
        .split_once(':')
        .unwrap_or_else(|| panic!("unexpected /ticks body: {body:?}"));
    (count.parse().unwrap(), last_now.parse().unwrap())
}

async fn wait_ticks(runtime: &Arc<dyn SiteRuntime>, min: u64, deadline_ms: u64) -> (u64, u64) {
    let deadline = Instant::now() + Duration::from_millis(deadline_ms);
    loop {
        let current = ticks(runtime).await;
        if current.0 >= min {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {min} ticks, last {current:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn ticks_fire_on_schedule_and_not_without_interval() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scheduler_runtime(
        dir.path(),
        2000,
        Some(Duration::from_millis(100)),
    );
    let (count, last_now) = wait_ticks(&runtime, 2, 3000).await;
    assert!(count >= 2);
    assert!(
        last_now > 1_600_000_000_000,
        "last_now should be Unix milliseconds, got {last_now}"
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    let later = ticks(&runtime).await;
    assert!(
        later.0 > count,
        "expected ticks to keep firing: before {count}, after {}",
        later.0
    );
    runtime.shutdown();

    // Without schedule_interval, even an exported tick is never invoked.
    let dir2 = tempfile::tempdir().unwrap();
    let runtime = scheduler_runtime(dir2.path(), 2000, None);
    tokio::time::sleep(Duration::from_millis(350)).await;
    let (count, _) = ticks(&runtime).await;
    assert_eq!(count, 0, "tick must not run when schedule_interval is unset");
    runtime.shutdown();
}

#[tokio::test]
async fn ticks_are_not_starved_by_continuous_requests() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scheduler_runtime(
        dir.path(),
        2000,
        Some(Duration::from_millis(100)),
    );
    let deadline = Instant::now() + Duration::from_millis(700);
    let mut last = (0, 0);
    while Instant::now() < deadline {
        last = ticks(&runtime).await;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        last.0 >= 2,
        "ticks must run between continuous requests, last {last:?}"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn tick_trap_and_timeout_rebuild_instance_and_continue() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scheduler_runtime(
        dir.path(),
        300,
        Some(Duration::from_millis(100)),
    );
    let (previous, _) = wait_ticks(&runtime, 3, 3000).await;
    assert!(previous >= 3);

    // Trap the next tick: the instance is destroyed and rebuilt on the next call.
    let resp = runtime.handle(get("/trap-tick")).await.unwrap();
    assert_eq!(resp.status, 200);
    let deadline = Instant::now() + Duration::from_millis(3000);
    loop {
        let current = ticks(&runtime).await;
        if current.0 < previous {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for instance rebuild after trap, last {current:?} (previous {previous})"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_ticks(&runtime, 1, 3000).await;

    // Hang the next tick: it times out, the instance is destroyed, and both
    // requests and future ticks continue on a fresh instance.
    let resp = runtime.handle(get("/hang-tick")).await.unwrap();
    assert_eq!(resp.status, 200);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let deadline = Instant::now() + Duration::from_millis(3000);
    loop {
        match runtime.handle(get("/ticks")).await {
            Ok(resp) if resp.status == 200 => break,
            _ if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            other => panic!("timed out waiting for rebuild after hanging tick: {other:?}"),
        }
    }
    wait_ticks(&runtime, 1, 3000).await;
    let resp = runtime.handle(get("/")).await.unwrap();
    assert_eq!(resp.status, 200);
    runtime.shutdown();
}

#[tokio::test]
async fn stop_background_stops_ticks_while_http_requests_continue() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scheduler_runtime(dir.path(), 2000, Some(Duration::from_millis(100)));
    wait_ticks(&runtime, 1, 3000).await;
    runtime.stop_background();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let settled = ticks(&runtime).await.0;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let later = ticks(&runtime).await.0;
    assert_eq!(
        later, settled,
        "ticks must stop after stop_background while HTTP requests still work"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn shutdown_stops_worker() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = scheduler_runtime(
        dir.path(),
        2000,
        Some(Duration::from_millis(100)),
    );
    wait_ticks(&runtime, 1, 3000).await;
    runtime.shutdown();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let err = runtime.handle(get("/ticks")).await.unwrap_err();
    assert!(matches!(err, RuntimeError::Unavailable(_)), "{err:?}");
}

fn workers_scheduler_runtime(
    dir: &Path,
    workers: usize,
    timeout_ms: u64,
    schedule_interval: Option<Duration>,
) -> Arc<dyn SiteRuntime> {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(
        fixture("wasi_scheduler_guest.wasm"),
        dir.join("index.wasm"),
    )
    .unwrap();
    let mut config = cfg(dir, timeout_ms);
    config.wasm.workers = workers;
    config.wasm.schedule_interval = schedule_interval;
    config.wasm.mounts = vec![WasmMount {
        guest: "/data".into(),
        source: WasmMountSource::Data,
        path: "shared".into(),
        writable: true,
    }];
    tessera_wasm::spawn_wasm_runtime(config).unwrap()
}

fn parse_tick_record(text: &str) -> Option<(u64, u64)> {
    let (count, now_ms) = text.split_once(':')?;
    Some((count.parse().ok()?, now_ms.parse().ok()?))
}

async fn file_ticks(runtime: &Arc<dyn SiteRuntime>) -> String {
    let resp = runtime.handle(get("/file-ticks")).await.unwrap();
    assert_eq!(resp.status, 200);
    String::from_utf8_lossy(&resp.body).into_owned()
}

async fn wait_file_ticks(
    runtime: &Arc<dyn SiteRuntime>,
    predicate: impl Fn(&str) -> bool,
    deadline_ms: u64,
) -> String {
    let deadline = Instant::now() + Duration::from_millis(deadline_ms);
    loop {
        let current = file_ticks(runtime).await;
        if predicate(&current) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for file ticks, last {current:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[tokio::test]
async fn workers_two_scheduler_runs_on_dedicated_worker() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = workers_scheduler_runtime(
        dir.path(),
        2,
        400,
        Some(Duration::from_millis(100)),
    );
    let record = wait_file_ticks(
        &runtime,
        |text| parse_tick_record(text).is_some(),
        3000,
    )
    .await;
    let (count, now_ms) = parse_tick_record(&record).unwrap();
    assert!(count >= 1);
    assert!(now_ms > 1_600_000_000_000);

    for _ in 0..4 {
        let (http_count, _) = ticks(&runtime).await;
        assert_eq!(http_count, 0, "HTTP workers must never run tick");
    }
    runtime.shutdown();
}

#[tokio::test]
async fn scheduler_hang_does_not_block_http_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = workers_scheduler_runtime(
        dir.path(),
        2,
        400,
        Some(Duration::from_millis(100)),
    );
    let before = wait_file_ticks(
        &runtime,
        |text| parse_tick_record(text).is_some_and(|(count, _)| count >= 2),
        3000,
    )
    .await;
    let before_count = parse_tick_record(&before).unwrap().0;

    let resp = runtime.handle(get("/file-hang")).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(String::from_utf8_lossy(&resp.body), "ok");
    let hang_at = unix_ms();
    tokio::time::sleep(Duration::from_millis(50)).await;

    for _ in 0..3 {
        let start = Instant::now();
        let resp = runtime.handle(get("/")).await.unwrap();
        assert_eq!(resp.status, 200);
        assert!(
            start.elapsed() < Duration::from_millis(200),
            "scheduler hang blocked HTTP requests: {:?}",
            start.elapsed()
        );
    }

    // A rebuilt scheduler instance restarts its in-memory tick counter at 1.
    let recovered = wait_file_ticks(
        &runtime,
        |text| {
            parse_tick_record(text)
                .is_some_and(|(count, now_ms)| count == 1 && now_ms > hang_at)
        },
        3000,
    )
    .await;
    let (count, _) = parse_tick_record(&recovered).unwrap();
    assert_eq!(count, 1);
    assert!(count < before_count);
    let resp = runtime.handle(get("/")).await.unwrap();
    assert_eq!(resp.status, 200);
    runtime.shutdown();
}

#[tokio::test]
async fn scheduler_trap_does_not_block_http_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = workers_scheduler_runtime(
        dir.path(),
        2,
        400,
        Some(Duration::from_millis(100)),
    );
    let before = wait_file_ticks(
        &runtime,
        |text| parse_tick_record(text).is_some_and(|(count, _)| count >= 2),
        3000,
    )
    .await;
    let before_count = parse_tick_record(&before).unwrap().0;

    let resp = runtime.handle(get("/file-trap")).await.unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(String::from_utf8_lossy(&resp.body), "ok");

    let start = Instant::now();
    let resp = runtime.handle(get("/")).await.unwrap();
    assert_eq!(resp.status, 200);
    assert!(
        start.elapsed() < Duration::from_millis(200),
        "scheduler trap blocked HTTP requests: {:?}",
        start.elapsed()
    );

    let recovered = wait_file_ticks(
        &runtime,
        |text| parse_tick_record(text).is_some_and(|(count, _)| count == 1),
        3000,
    )
    .await;
    let (count, _) = parse_tick_record(&recovered).unwrap();
    assert_eq!(count, 1);
    assert!(count < before_count);
    let resp = runtime.handle(get("/")).await.unwrap();
    assert_eq!(resp.status, 200);
    runtime.shutdown();
}

#[tokio::test]
async fn failed_spawn_has_no_scheduler_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path()).unwrap();
    std::fs::copy(
        fixture("wasi_scheduler_guest.wasm"),
        dir.path().join("index.wasm"),
    )
    .unwrap();
    std::fs::write(dir.path().join("__test_delay_worker_1.ms"), "350").unwrap();
    std::fs::write(dir.path().join("__test_fail_worker_1"), "1").unwrap();
    let mut config = cfg(dir.path(), 2000);
    config.wasm.workers = 2;
    config.wasm.schedule_interval = Some(Duration::from_millis(100));
    config.wasm.mounts = vec![WasmMount {
        guest: "/data".into(),
        source: WasmMountSource::Data,
        path: "shared".into(),
        writable: true,
    }];
    match tessera_wasm::spawn_wasm_runtime(config) {
        Err(WasmError::Load(message)) => {
            assert!(
                message.contains("injected worker init failure"),
                "unexpected error: {message}"
            );
        }
        Err(other) => panic!("expected Load error, got {other:?}"),
        Ok(runtime) => {
            runtime.shutdown();
            panic!("expected startup failure, got a running runtime");
        }
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let ticks = dir.path().join("data").join("shared").join("ticks");
    assert!(
        !ticks.exists(),
        "scheduler must not tick before all HTTP workers initialize"
    );
}

#[tokio::test]
async fn file_control_reports_write_failure_without_writable_mount() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path()).unwrap();
    std::fs::copy(
        fixture("wasi_scheduler_guest.wasm"),
        dir.path().join("index.wasm"),
    )
    .unwrap();
    let mut config = cfg(dir.path(), 400);
    config.wasm.workers = 2;
    config.wasm.schedule_interval = Some(Duration::from_millis(100));
    config.wasm.mounts = vec![WasmMount {
        guest: "/data".into(),
        source: WasmMountSource::Data,
        path: "shared".into(),
        writable: false,
    }];
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();

    for path in ["/file-hang", "/file-trap"] {
        let resp = runtime.handle(get(path)).await.unwrap();
        assert_eq!(resp.status, 500, "{path}");
        assert_eq!(
            String::from_utf8_lossy(&resp.body),
            "write-failed",
            "{path}"
        );
    }
    runtime.shutdown();
}

#[tokio::test]
async fn workers_two_scheduler_export_still_required() {
    let dir = tempfile::tempdir().unwrap();
    write_fixture_bytes(dir.path(), "wasi_http_guest.wasm");

    let mut config = cfg(dir.path(), 2000);
    config.wasm.workers = 2;
    config.wasm.schedule_interval = None;
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    let resp = runtime.handle(get("/")).await.unwrap();
    assert_eq!(resp.status, 200);
    runtime.shutdown();

    let mut config = cfg(dir.path(), 2000);
    config.wasm.workers = 2;
    config.wasm.schedule_interval = Some(Duration::from_millis(100));
    match tessera_wasm::spawn_wasm_runtime(config) {
        Err(WasmError::MissingExport(message)) => {
            assert!(message.contains("tessera:scheduler/handler@0.1.0"));
        }
        Err(other) => panic!("expected MissingExport, got {other:?}"),
        Ok(_) => panic!("expected MissingExport, got a running runtime"),
    }
}

#[tokio::test]
async fn workers_two_stop_background_stops_scheduler() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = workers_scheduler_runtime(
        dir.path(),
        2,
        400,
        Some(Duration::from_millis(100)),
    );
    wait_file_ticks(&runtime, |text| parse_tick_record(text).is_some(), 3000).await;
    runtime.stop_background();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let settled = file_ticks(&runtime).await;
    tokio::time::sleep(Duration::from_millis(350)).await;
    let later = file_ticks(&runtime).await;
    assert_eq!(
        later, settled,
        "ticks must stop after stop_background while HTTP requests still work"
    );
    let resp = runtime.handle(get("/")).await.unwrap();
    assert_eq!(resp.status, 200);
    runtime.shutdown();
}
