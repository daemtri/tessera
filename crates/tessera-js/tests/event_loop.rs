mod common;
use common::*;
use http::StatusCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tessera_js::spawn_js_runtime;
use tessera_runtime::RuntimeError;

async fn spawn_axum(base: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, base).await;
    });
    format!("http://{addr}")
}

fn js_lit(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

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

#[tokio::test]
async fn http_requests_pending_allow_timers_and_other_requests() {
    let router = axum::Router::new()
        .route(
            "/slow",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_millis(250)).await;
                "slow-ok"
            }),
        )
        .route("/fast", axum::routing::get(|| async { "fast-ok" }));
    let base = spawn_axum(router).await;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var http = require("http");
      var ticks = 0;
      app.every(10, function () { ticks += 1; });
      app.get("/slow", async function () {
        var res = await http.get(__SLOW__);
        return { body: res.body };
      });
      app.get("/fast", async function () {
        return { fast: true, ticks: ticks };
      });
    "#
        .replace("__SLOW__", &js_lit(&format!("{base}/slow"))),
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    let slow_task = tokio::spawn({
        let runtime = runtime.clone();
        async move {
            let req = get(runtime.as_ref(), "/slow");
            runtime.handle(req).await
        }
    });
    tokio::time::sleep(Duration::from_millis(60)).await;

    let started = Instant::now();
    let fast = runtime
        .handle(get(runtime.as_ref(), "/fast"))
        .await
        .unwrap();
    assert_eq!(fast.status, StatusCode::OK);
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "fast request must complete while slow HTTP is pending: {:?}",
        started.elapsed()
    );
    let body: serde_json::Value = serde_json::from_slice(&fast.body).unwrap();
    assert_eq!(body["fast"], true, "{body}");
    assert!(
        body["ticks"].as_u64().unwrap_or(0) >= 1,
        "timer must fire while slow HTTP is pending: {body}"
    );

    let slow = tokio::time::timeout(Duration::from_secs(2), slow_task)
        .await
        .expect("slow request did not complete")
        .unwrap()
        .unwrap();
    assert_eq!(slow.status, StatusCode::OK);
    let slow_body: serde_json::Value = serde_json::from_slice(&slow.body).unwrap();
    assert_eq!(slow_body["body"], "slow-ok", "{slow_body}");
    runtime.shutdown();
}

#[tokio::test]
async fn http_call_in_timer_resolved_continuation_uses_origin_operation() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_very_slow = hits.clone();
    let router = axum::Router::new()
        .route(
            "/slow",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_millis(220)).await;
                "slow-ok"
            }),
        )
        .route(
            "/very-slow",
            axum::routing::get(move || {
                let hits = hits_very_slow.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    "too-late"
                }
            }),
        );
    let base = spawn_axum(router).await;

    // Continuation resolved by a timer must bind to the originating request op
    // and survive the timer operation finishing/abandoning.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var http = require("http");
      var release = null;
      app.every(10, function () {
        if (release) {
          var fn = release;
          release = null;
          fn();
        }
      });
      app.get("/start", async function () {
        await new Promise(function (resolve) { release = resolve; });
        var res = await http.get(__SLOW__);
        return { body: res.body, status: res.status };
      });
    "#
        .replace("__SLOW__", &js_lit(&format!("{base}/slow"))),
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 3000)).unwrap();
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        runtime.handle(get(runtime.as_ref(), "/start")),
    )
    .await
    .expect("timer-resolved continuation HTTP request timed out")
    .unwrap();
    assert_eq!(response.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["body"], "slow-ok", "{body}");
    assert_eq!(body["status"], 200, "{body}");
    runtime.shutdown();

    // The originating request operation's deadline/cancellation must govern
    // the HTTP call made from the timer-resolved continuation.
    let deadline_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        deadline_dir.path().join("index.js"),
        r#"
      var http = require("http");
      var after = 0;
      var release = null;
      app.every(10, function () {
        if (release) {
          var fn = release;
          release = null;
          fn();
        }
      });
      app.get("/deadline", async function () {
        await new Promise(function (resolve) { release = resolve; });
        var res = await http.get(__VERY_SLOW__);
        after += 1;
        return { status: res.status };
      });
      app.get("/probe", function () { return { after: after }; });
    "#
        .replace("__VERY_SLOW__", &js_lit(&format!("{base}/very-slow"))),
    )
    .unwrap();
    let deadline_runtime = spawn_js_runtime(cfg(deadline_dir.path(), 120)).unwrap();
    let started = Instant::now();
    let err = deadline_runtime
        .handle(get(deadline_runtime.as_ref(), "/deadline"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "operation deadline should cancel the HTTP call: {:?}",
        started.elapsed()
    );
    assert!(
        hits.load(Ordering::SeqCst) >= 1,
        "HTTP request should have been in flight before the operation deadline"
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    let probe = deadline_runtime
        .handle(get(deadline_runtime.as_ref(), "/probe"))
        .await
        .unwrap();
    assert_eq!(probe.status, StatusCode::OK);
    let probe_body: serde_json::Value = serde_json::from_slice(&probe.body).unwrap();
    assert_eq!(
        probe_body["after"], 0,
        "late completion after operation deadline must not run continuation: {probe_body}"
    );
    deadline_runtime.shutdown();
}

#[tokio::test]
async fn timer_http_await_allows_normal_requests_and_remains_serial() {
    let slow_hits = Arc::new(AtomicUsize::new(0));
    let slow_hits_upstream = slow_hits.clone();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let gate_upstream = gate.clone();
    let router = axum::Router::new()
        .route(
            "/slow-tick",
            axum::routing::get(move || {
                let hits = slow_hits_upstream.clone();
                let gate = gate_upstream.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let _permit = gate.acquire_owned().await.unwrap();
                    "slow-ok"
                }
            }),
        )
        .route("/fast", axum::routing::get(|| async { "fast-ok" }));
    let base = spawn_axum(router).await;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var http = require("http");
      var base = __BASE__;
      var runs = 0;
      var completed = 0;
      var active = 0;
      var overlaps = 0;
      app.every(10, async function () {
        runs += 1;
        if (active > 0) overlaps += 1;
        active += 1;
        try {
          if (runs === 1) {
            await http.get(base + "/slow-tick");
          }
          completed += 1;
          active -= 1;
        } catch (err) {
          active -= 1;
          throw err;
        }
      });
      app.get("/fast", function () {
        return { fast: true, runs: runs, completed: completed, active: active, overlaps: overlaps };
      });
      app.get("/state", function () {
        return { runs: runs, completed: completed, active: active, overlaps: overlaps };
      });
    "#
        .replace("__BASE__", &js_lit(&base)),
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        while slow_hits.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timer HTTP callback never reached upstream");
    // While the timer callback is awaiting HTTP, a normal request must finish
    // promptly and the timer must not start another overlapping run.
    tokio::time::sleep(Duration::from_millis(40)).await;
    let fast = tokio::time::timeout(
        Duration::from_millis(500),
        runtime.handle(get(runtime.as_ref(), "/fast")),
    )
    .await
    .expect("normal request blocked behind timer HTTP await")
    .unwrap();
    assert_eq!(fast.status, StatusCode::OK);
    let fast_body: serde_json::Value = serde_json::from_slice(&fast.body).unwrap();
    assert_eq!(fast_body["fast"], true, "{fast_body}");
    assert_eq!(fast_body["overlaps"], 0, "{fast_body}");
    assert_eq!(fast_body["runs"], 1, "{fast_body}");

    gate.add_permits(1);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/state"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["completed"].as_u64().unwrap_or(0) >= 1
                && body["runs"].as_u64().unwrap_or(0) >= 3
            {
                assert_eq!(body["overlaps"], 0, "{body}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timer must continue after awaited HTTP response completes");
    runtime.shutdown();
}

#[tokio::test]
async fn timer_http_timeout_and_operation_timeout_continue_scheduling() {
    let router = axum::Router::new()
        .route(
            "/slow",
            axum::routing::get(|| async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                "slow-ok"
            }),
        )
        .route("/fast", axum::routing::get(|| async { "fast-ok" }));
    let base = spawn_axum(router).await;

    // Caught HTTP_TIMEOUT rejection inside a timer callback.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var http = require("http");
      var base = __BASE__;
      var runs = 0;
      var ok = 0;
      var timeouts = 0;
      var otherErrors = 0;
      app.every(10, async function () {
        runs += 1;
        try {
          if (runs === 1) {
            await http.get(base + "/slow", { timeoutMs: 40 });
          } else {
            await http.get(base + "/fast");
          }
          ok += 1;
        } catch (err) {
          if (err && err.code === "HTTP_TIMEOUT") {
            timeouts += 1;
          } else {
            otherErrors += 1;
          }
        }
      });
      app.get("/state", function () {
        return { runs: runs, ok: ok, timeouts: timeouts, otherErrors: otherErrors };
      });
    "#
        .replace("__BASE__", &js_lit(&base)),
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/state"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["timeouts"].as_u64().unwrap_or(0) >= 1
                && body["ok"].as_u64().unwrap_or(0) >= 1
                && body["runs"].as_u64().unwrap_or(0) >= 3
            {
                assert_eq!(body["otherErrors"], 0, "{body}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timer must continue scheduling after HTTP timeout rejection");
    runtime.shutdown();

    // Operation deadline abandons the in-flight timer HTTP call and continues.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var http = require("http");
      var base = __BASE__;
      var runs = 0;
      var ok = 0;
      app.every(10, async function () {
        runs += 1;
        try {
          if (runs === 1) {
            await http.get(base + "/slow");
          } else {
            await http.get(base + "/fast");
          }
          ok += 1;
        } catch (err) {}
      });
      app.get("/state", function () { return { runs: runs, ok: ok }; });
    "#
        .replace("__BASE__", &js_lit(&base)),
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 100)).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let resp = runtime
                .handle(get(runtime.as_ref(), "/state"))
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
            if body["runs"].as_u64().unwrap_or(0) >= 3
                && body["ok"].as_u64().unwrap_or(0) >= 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timer must continue scheduling after operation deadline timeout");
    runtime.shutdown();
}

#[tokio::test]
async fn shutdown_preempts_queued_events_and_due_timers() {
    let tick_hits = Arc::new(AtomicUsize::new(0));
    let tick_hits_upstream = tick_hits.clone();
    let entered_hits = Arc::new(AtomicUsize::new(0));
    let entered_hits_upstream = entered_hits.clone();
    let router = axum::Router::new()
        .route(
            "/tick",
            axum::routing::get(move || {
                let hits = tick_hits_upstream.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "tick"
                }
            }),
        )
        .route(
            "/block-entered",
            axum::routing::get(move || {
                let hits = entered_hits_upstream.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    "entered"
                }
            }),
        );
    let base = spawn_axum(router).await;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var http = require("http");
      var base = __BASE__;
      app.every(30, async function () {
        try { await http.get(base + "/tick"); } catch (err) {}
      });
      app.get("/block", async function () {
        await http.get(base + "/block-entered");
        var end = Date.now() + 400;
        while (Date.now() < end) {}
        return "blocked";
      });
      app.get("/queued", function () {
        return { queued: true };
      });
    "#
        .replace("__BASE__", &js_lit(&base)),
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    tokio::time::timeout(Duration::from_secs(2), async {
        while tick_hits.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timer must be active before shutdown regression test");

    let block_runtime = runtime.clone();
    let block_task = tokio::spawn(async move {
        let req = get(block_runtime.as_ref(), "/block");
        block_runtime.handle(req).await
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while entered_hits.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("block handler must start before shutdown");
    // Let the block handler enter its synchronous busy loop, then enqueue a
    // request that would otherwise run before the shutdown event is dequeued.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let queued_runtime = runtime.clone();
    let queued_task = tokio::spawn(async move {
        let req = get(queued_runtime.as_ref(), "/queued");
        queued_runtime.handle(req).await
    });
    tokio::time::sleep(Duration::from_millis(25)).await;
    runtime.shutdown();

    let queued = tokio::time::timeout(Duration::from_secs(2), queued_task)
        .await
        .expect("queued request did not unblock on shutdown")
        .unwrap();
    assert!(
        matches!(queued, Err(RuntimeError::Unavailable(_))),
        "queued event must not execute old JS after shutdown: {queued:?}"
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), block_task)
        .await
        .expect("block request did not unblock on shutdown");

    let baseline = tick_hits.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        tick_hits.load(Ordering::SeqCst),
        baseline,
        "due timer must not fire after shutdown"
    );
}
