mod common;
use common::*;
use http::{Method, StatusCode};
use std::time::{Duration, Instant};
use tessera_js::spawn_js_runtime;

#[tokio::test]
async fn sync_async_ctx_query_body_and_notfound() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var m = require("./lib/m");
      app.get("/api/hello", function (ctx) { return { m: m.v, q: ctx.query.x, h: ctx.headers["x-test"], s: app.settings.k }; });
      app.post("/api/echo", function (ctx) { return ctx.json(201, { body: ctx.body, text: ctx.bodyText }, { "X-A": "1" }); });
      app.get("/api/async", async function () { return { v: await Promise.resolve(42) }; });
      app.notFound(function (ctx) { return ctx.json(404, { path: ctx.path }); });
    "#,
    )
    .unwrap();
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(dir.path().join("lib/m.js"), "exports.v = 7;").unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let mut r = get(runtime.as_ref(), "/api/hello?x=1");
    r.headers.insert("x-test", "yes".parse().unwrap());
    let resp = runtime.handle(r).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["m"], 7);
    assert_eq!(body["q"], "1");
    assert_eq!(body["h"], "yes");
    assert_eq!(body["s"], "v");
    let resp = runtime
        .handle(rt(Method::POST, "/api/echo", r#"{"a":1}"#))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(resp.headers.get("x-a").unwrap(), "1");
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["body"]["a"], 1);
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/async"))
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&resp.body).unwrap()["v"],
        42
    );
    let resp = runtime
        .handle(get(runtime.as_ref(), "/missing"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    runtime.shutdown();
}

#[tokio::test]
async fn load_errors_invalid_returns_and_timeout() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/x\", function () { return 1; });",
    )
    .unwrap();
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_ok());
    std::fs::write(dir.path().join("index.js"), "app.get(\"/x\", function () {").unwrap();
    assert!(matches!(
        spawn_js_runtime(cfg(dir.path(), 2000)),
        Err(tessera_js::JsError::Syntax(_))
    ));
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/bad\", function () { return ctx.json(99, \"x\"); });",
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/bad")).await.unwrap();
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/hang\", function () { while (true) {} });",
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 20)).unwrap();
    let err = runtime
        .handle(get(runtime.as_ref(), "/hang"))
        .await
        .unwrap_err();
    assert!(matches!(err, tessera_runtime::RuntimeError::Timeout));
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/never\", function () { return new Promise(function () {}); });",
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 20)).unwrap();
    let err = runtime
        .handle(get(runtime.as_ref(), "/never"))
        .await
        .unwrap_err();
    assert!(matches!(err, tessera_runtime::RuntimeError::Timeout));
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/req\", function () { require(\"../escape\"); });",
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/req")).await.unwrap();
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn ctx_helpers_errors_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.get("/text", function (ctx) { return ctx.text(202, "hi"); });
      app.get("/empty", function () {});
      app.get("/null", function () { return null; });
      app.get("/badstatus", function (ctx) { return ctx.json(99, "x"); });
      app.get("/api/badstatus", function (ctx) { return ctx.json(99, "x"); });
      app.get("/api/throw", function () { throw new Error("boom"); });
      app.get("/circular", function () { var a = {}; a.self = a; return a; });
      app.get("/getter", function () {
        var o = {};
        Object.defineProperty(o, "x", { get: function () { throw new Error("boom"); }, enumerable: true });
        return o;
      });
      app.get("/throw", function () { throw new Error("boom"); });
      app.post("/onlypost", function () { return { ok: true }; });
      app.get("/ok", function () { return { ok: true }; });
      app.get("/late", function () { app.get("/late2", function () { return {}; }); return {}; });
      app.post("/body", function (ctx) {
        return { body: ctx.body, bodyText: ctx.bodyText, bodyError: ctx.bodyError, host: ctx.host, q: ctx.query };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    let resp = runtime
        .handle(get(runtime.as_ref(), "/text"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::ACCEPTED);
    assert_eq!(
        resp.headers.get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    assert_eq!(resp.headers.get("cache-control").unwrap(), "no-store");
    assert_eq!(&resp.body[..], b"hi");

    let resp = runtime
        .handle(get(runtime.as_ref(), "/empty"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::NO_CONTENT);
    assert!(resp.body.is_empty());

    let resp = runtime
        .handle(get(runtime.as_ref(), "/null"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::NO_CONTENT);
    assert!(resp.body.is_empty());

    for path in ["/badstatus", "/circular", "/getter", "/throw", "/late"] {
        let resp = runtime.handle(get(runtime.as_ref(), path)).await.unwrap();
        assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(
            resp.headers.get("content-type").unwrap(),
            "text/plain; charset=utf-8"
        );
        assert_eq!(&resp.body[..], "接口处理失败".as_bytes());
    }
    for path in ["/api/badstatus", "/api/throw"] {
        let resp = runtime.handle(get(runtime.as_ref(), path)).await.unwrap();
        assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(
            resp.headers.get("content-type").unwrap(),
            "application/json; charset=utf-8"
        );
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["ok"], false);
        assert_eq!(body["error"], "接口处理失败");
    }

    let resp = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/onlypost"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::METHOD_NOT_ALLOWED);
    let allow = resp.headers.get("allow").unwrap().to_str().unwrap();
    assert!(
        allow.split(',').map(str::trim).any(|m| m == "POST"),
        "{allow}"
    );
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["ok"], false);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/missing"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["error"], "接口不存在");

    let mut req = rt(Method::POST, "/body?x=1&x=2&y=a+b%20c", "{bad");
    req.host = "Demo.Example.COM:8080".into();
    let resp = runtime.handle(req).await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(body["body"].is_null());
    assert_eq!(body["bodyText"], "{bad");
    assert!(!body["bodyError"].as_str().unwrap().is_empty());
    assert_eq!(body["host"], "demo.example.com");
    assert_eq!(body["q"]["x"], "1");
    assert_eq!(body["q"]["y"], "a b c");

    runtime.shutdown();
}

#[tokio::test]
async fn require_cache_cycles_and_load_restrictions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var a = require("./lib/a");
      var again = require("./lib/a");
      app.get("/r", function () { return { a: a, same: a === again }; });
    "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("lib/a.js"),
        r#"
      exports.name = "a";
      var b = require("./b");
      exports.b = b.name;
      exports.cycle = require("./a").name;
    "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("lib/b.js"),
        r#"
      var a = require("./a");
      exports.name = "b";
      exports.aNameAtLoad = a.name;
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/r")).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["a"]["name"], "a");
    assert_eq!(body["a"]["b"], "b");
    assert_eq!(body["a"]["cycle"], "a");
    assert_eq!(body["same"], true);
    runtime.shutdown();

    let bad_cases = [
        "require(\"/etc/passwd\");",
        "require(\"./lib/data.json\");",
        "require(\"./lib/bad\");",
    ];
    std::fs::write(dir.path().join("lib/bad.js"), "var = ;").unwrap();
    for src in bad_cases {
        std::fs::write(dir.path().join("index.js"), src).unwrap();
        assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err(), "{src}");
    }

    let outer = tempfile::tempdir().unwrap();
    std::fs::write(outer.path().join("escape.js"), "exports.x = 1;").unwrap();
    let site = outer.path().join("site");
    std::fs::create_dir(&site).unwrap();
    std::fs::write(site.join("index.js"), "require(\"../escape\");").unwrap();
    assert!(spawn_js_runtime(cfg(&site, 2000)).is_err());

    let registration_cases = [
        "app.get(\"x\", function () {});",
        "app.get(\"a?b\", function () {});",
        "app.get(\"/a..b\", function () {});",
        "app.get(\"/api/healthz\", function () {});",
        "app.get(\"/dup\", function () {}); app.get(\"/dup\", function () {});",
        "app.get(\"/x\", 1);",
        "app.static(\"/s\", \".\");",
    ];
    std::fs::write(
        dir.path().join("index.js"),
        "app.get(\"/x\", function () {});",
    )
    .unwrap();
    for src in registration_cases {
        std::fs::write(dir.path().join("index.js"), src).unwrap();
        assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err(), "{src}");
    }
}

#[tokio::test]
async fn scalar_returns_settings_freeze_and_header_validation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.get("/scalar", function () { return "hi"; });
      app.get("/freeze", function () {
        app.settings.k = "changed";
        app.settings.added = 1;
        return { k: app.settings.k, added: Object.prototype.hasOwnProperty.call(app.settings, "added") };
      });
      app.get("/badheader", function (ctx) { return ctx.json(200, {}, { "X-Bad": "a\nb" }); });
      app.post("/plain", function (ctx) {
        return { body: ctx.body, bodyError: ctx.bodyError, text: ctx.bodyText, h: ctx.headers["x-multi"] };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/scalar"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(&resp.body[..], b"\"hi\"");

    let resp = runtime
        .handle(get(runtime.as_ref(), "/freeze"))
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["k"], "v");
    assert_eq!(body["added"], false);

    let resp = runtime
        .handle(get(runtime.as_ref(), "/badheader"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);

    let mut req = rt(Method::POST, "/plain", "hello");
    req.headers
        .insert("content-type", "text/plain".parse().unwrap());
    req.headers.append("x-multi", "a".parse().unwrap());
    req.headers.append("x-multi", "b".parse().unwrap());
    let resp = runtime.handle(req).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert!(body["body"].is_null());
    assert_eq!(body["bodyError"], "");
    assert_eq!(body["text"], "hello");
    assert_eq!(body["h"], "a, b");
    runtime.shutdown();
}

#[tokio::test]
async fn thenables_rejections_and_microtask_timeouts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.get("/then-getter", function () {
        return { get then() { throw new Error("getter boom"); } };
      });
      app.get("/then-throws", function () {
        return { then: function () { throw new Error("then boom"); } };
      });
      app.get("/then-resolve", function () {
        return { then: function (resolve) { resolve({ ok: true, via: "thenable" }); } };
      });
      app.get("/reject", function () {
        return Promise.reject(new Error("rejected boom"));
      });
      app.get("/async-throw", async function () {
        throw new Error("async boom");
      });
      app.get("/microtasks", function () {
        return Promise.resolve().then(function f() {
          Promise.resolve().then(f);
        });
      });
      app.get("/self-thenable", function () {
        var t = {};
        t.then = function (resolve) { resolve(t); };
        return Promise.resolve(t);
      });
      app.get("/ok", function () { return { ok: true }; });
      app.get("/async-ok", async function () { return { v: await Promise.resolve(1) }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 100)).unwrap();

    for path in ["/then-getter", "/then-throws", "/reject", "/async-throw"] {
        let resp = runtime.handle(get(runtime.as_ref(), path)).await.unwrap();
        assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(&resp.body[..], "接口处理失败".as_bytes());
        let resp = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
        assert_eq!(resp.status, StatusCode::OK, "next request after {path}");
    }

    let resp = runtime
        .handle(get(runtime.as_ref(), "/then-resolve"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(body["via"], "thenable");

    for path in ["/microtasks", "/self-thenable"] {
        let started = Instant::now();
        let err = runtime
            .handle(get(runtime.as_ref(), path))
            .await
            .unwrap_err();
        assert!(
            matches!(err, tessera_runtime::RuntimeError::Timeout),
            "{path}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{path} took too long"
        );
        let resp = runtime
            .handle(get(runtime.as_ref(), "/async-ok"))
            .await
            .unwrap();
        assert_eq!(resp.status, StatusCode::OK, "next request after {path}");
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(body["v"], 1);
    }
    runtime.shutdown();

    let load_cases = [
        "Promise.resolve().then(function f() { Promise.resolve().then(f); });",
        "var t = {}; t.then = function (resolve) { resolve(t); }; Promise.resolve(t);",
    ];
    for src in load_cases {
        let load_dir = tempfile::tempdir().unwrap();
        std::fs::write(load_dir.path().join("index.js"), src).unwrap();
        let started = Instant::now();
        let result = spawn_js_runtime(cfg(load_dir.path(), 100));
        assert!(
            matches!(result, Err(tessera_js::JsError::Runtime(_))),
            "expected load timeout for: {src}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}

#[tokio::test]
async fn async_loop_timeout_limits_and_worker_survival() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.get("/hang", function () { while (true) {} });
      app.get("/hang2", async function () { await Promise.resolve(); while (true) {} });
      app.get("/ok", function () { return { ok: true }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 20)).unwrap();
    let err = runtime
        .handle(get(runtime.as_ref(), "/hang"))
        .await
        .unwrap_err();
    assert!(matches!(err, tessera_runtime::RuntimeError::Timeout));
    let resp = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let err = runtime
        .handle(get(runtime.as_ref(), "/hang2"))
        .await
        .unwrap_err();
    assert!(matches!(err, tessera_runtime::RuntimeError::Timeout));
    let resp = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    runtime.shutdown();

    let big_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        big_dir.path().join("index.js"),
        "app.get(\"/big\", function (ctx) { return ctx.text(200, \"0123456789abcdef\"); });",
    )
    .unwrap();
    let mut config = cfg(big_dir.path(), 2000);
    config.max_response_body = 10;
    let runtime = spawn_js_runtime(config).unwrap();
    let resp = runtime.handle(get(runtime.as_ref(), "/big")).await.unwrap();
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    runtime.shutdown();
}
