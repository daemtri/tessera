mod common;
use common::*;
use http::StatusCode;
use std::time::{Duration, Instant};
use tessera_js::spawn_js_runtime;
use tessera_runtime::RuntimeError;

#[tokio::test]
async fn pending_requests_and_timers_interleave_without_outcome_clobber() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var slots = [];
      app.every(10, function () {
        var fn = slots.shift();
        if (fn) fn();
      });
      app.get("/slow", function (ctx) {
        return new Promise(function (resolve) {
          slots.push(function () { resolve({ slow: ctx.query.id }); });
        });
      });
      app.get("/fast", function () { return { fast: true }; });
      app.get("/pending", function () { return { n: slots.length }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    let slow_a = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            let req = get(runtime.as_ref(), "/slow?id=a");
            runtime.handle(req).await
        }
    });
    let slow_b = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            let req = get(runtime.as_ref(), "/slow?id=b");
            runtime.handle(req).await
        }
    });

    // Let both spawned tasks enqueue their requests before we sample state so
    // the first timer tick cannot race ahead of them.
    tokio::task::yield_now().await;
    tokio::task::yield_now().await;

    let pending = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/pending"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["n"].as_u64() == Some(2) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    assert!(
        pending.is_ok(),
        "two pending requests must both be accepted while neither resolved"
    );

    let started = Instant::now();
    let fast = runtime
        .handle(get(runtime.as_ref(), "/fast"))
        .await
        .unwrap();
    assert_eq!(fast.status, StatusCode::OK);
    assert!(started.elapsed() < Duration::from_millis(500));
    let body: serde_json::Value = serde_json::from_slice(&fast.body).unwrap();
    assert_eq!(body["fast"], true);

    let slow_a = tokio::time::timeout(Duration::from_secs(2), slow_a)
        .await
        .expect("slow /slow?id=a did not complete")
        .unwrap()
        .unwrap();
    let slow_b = tokio::time::timeout(Duration::from_secs(2), slow_b)
        .await
        .expect("slow /slow?id=b did not complete")
        .unwrap()
        .unwrap();
    let body_a: serde_json::Value = serde_json::from_slice(&slow_a.body).unwrap();
    let body_b: serde_json::Value = serde_json::from_slice(&slow_b.body).unwrap();
    assert_eq!(body_a["slow"], "a");
    assert_eq!(body_b["slow"], "b");
    runtime.shutdown();
}

#[tokio::test]
async fn async_not_found_static_fallback_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("public")).unwrap();
    std::fs::write(dir.path().join("public/hello.txt"), "static").unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.static("/static", "public");
      app.notFound(async function (ctx) {
        await Promise.resolve();
        return ctx.text(404, "nf:" + ctx.path);
      });
      app.get("/throw", function () { throw new Error("boom"); });
      app.get("/hang", function () { return new Promise(function () {}); });
      app.get("/ok", function () { return { ok: true }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 50)).unwrap();

    let served = runtime
        .handle(get(runtime.as_ref(), "/static/hello.txt"))
        .await
        .unwrap();
    assert_eq!(served.status, StatusCode::OK);
    assert_eq!(&served.body[..], b"static");

    let not_found = runtime
        .handle(get(runtime.as_ref(), "/missing"))
        .await
        .unwrap();
    assert_eq!(not_found.status, StatusCode::NOT_FOUND);
    assert_eq!(&not_found.body[..], b"nf:/missing");

    let thrown = runtime
        .handle(get(runtime.as_ref(), "/throw"))
        .await
        .unwrap();
    assert_eq!(thrown.status, StatusCode::INTERNAL_SERVER_ERROR);

    let started = Instant::now();
    let err = runtime
        .handle(get(runtime.as_ref(), "/hang"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(2));

    let recovered = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
    assert_eq!(recovered.status, StatusCode::OK);
    runtime.shutdown();
}

#[tokio::test]
async fn timers_are_serial_and_timeout_continues_scheduling() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var started = 0;
      var finished = 0;
      var active = 0;
      var overlaps = 0;
      var release = null;
      app.every(10, function () {
        started += 1;
        if (active > 0) overlaps += 1;
        active += 1;
        if (started === 1) {
          return new Promise(function (resolve) {
            release = function () {
              finished += 1;
              active -= 1;
              resolve();
            };
          });
        }
        finished += 1;
        active -= 1;
      });
      app.get("/state", function () {
        return { started: started, finished: finished, overlaps: overlaps };
      });
      app.get("/release", function () {
        if (release) {
          var fn = release;
          release = null;
          fn();
        }
        return { released: true };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/state"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["started"].as_u64() == Some(1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("first timer callback must start");

    // While the first callback promise is pending, the timer must not overlap
    // and normal requests must keep being served.
    tokio::time::sleep(Duration::from_millis(60)).await;
    let state = runtime
        .handle(get(runtime.as_ref(), "/state"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&state.body).unwrap();
    assert_eq!(body["started"], 1, "{body}");
    assert_eq!(body["overlaps"], 0, "{body}");

    runtime
        .handle(get(runtime.as_ref(), "/release"))
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/state"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["started"].as_u64().unwrap_or(0) >= 2
                && body["finished"].as_u64().unwrap_or(0) >= 1
            {
                assert_eq!(body["overlaps"], 0, "{body}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timer must continue scheduling after pending promise resolved");
    runtime.shutdown();

    let timeout_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        timeout_dir.path().join("index.js"),
        r#"
      var runs = 0;
      var ok = 0;
      app.every(10, function () {
        runs += 1;
        if (runs === 1) {
          return new Promise(function () {});
        }
        ok += 1;
      });
      app.get("/state", function () { return { runs: runs, ok: ok }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(timeout_dir.path(), 40)).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    let state = runtime
        .handle(get(runtime.as_ref(), "/state"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&state.body).unwrap();
    assert!(body["runs"].as_u64().unwrap_or(0) >= 1, "{body}");

    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/state"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["runs"].as_u64().unwrap_or(0) >= 2 {
                assert!(body["ok"].as_u64().unwrap_or(0) >= 1, "{body}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timer scheduling must continue after a timeout");
    runtime.shutdown();
}

#[tokio::test]
async fn timed_out_operation_late_resolution_is_abandoned() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var release = null;
      app.get("/late", function () {
        return new Promise(function (resolve) {
          release = function () { resolve({ data: "x".repeat(4096) }); };
        });
      });
      app.get("/release", function () {
        if (release) {
          var fn = release;
          release = null;
          fn();
        }
        return { released: true };
      });
      app.get("/probe", function (ctx) {
        return { outcome: __tessera_take_outcome(Number(ctx.query.op)) };
      });
      app.get("/ok", function () { return { ok: true }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 50)).unwrap();

    // First operation in this runtime is op 1.
    let err = runtime
        .handle(get(runtime.as_ref(), "/late"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");

    let released = runtime
        .handle(get(runtime.as_ref(), "/release"))
        .await
        .unwrap();
    assert_eq!(released.status, StatusCode::OK);

    let probe = runtime
        .handle(get(runtime.as_ref(), "/probe?op=1"))
        .await
        .unwrap();
    assert_eq!(probe.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&probe.body).unwrap();
    assert!(
        body["outcome"].is_null(),
        "late settlement must not retain an outcome for a finished op"
    );

    let ok = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    runtime.shutdown();
}

#[tokio::test]
async fn shutdown_cancels_pending_operations() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/pending\", function () { return new Promise(function () {}); });",
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let task_runtime = runtime.clone();
    let pending = tokio::spawn(async move {
        let req = get(task_runtime.as_ref(), "/pending");
        task_runtime.handle(req).await
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    let started = Instant::now();
    runtime.shutdown();
    let result = tokio::time::timeout(Duration::from_millis(500), pending)
        .await
        .expect("pending handle did not unblock after shutdown")
        .expect("pending task panicked");
    assert!(
        matches!(result, Err(RuntimeError::Unavailable(_))),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_millis(500));

    let after = runtime
        .handle(get(runtime.as_ref(), "/pending"))
        .await
        .unwrap_err();
    assert!(matches!(after, RuntimeError::Unavailable(_)), "{after:?}");
}
