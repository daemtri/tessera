mod common;
use common::*;
use http::Method;
use tessera_js::spawn_js_runtime;

#[tokio::test]
async fn render_static_priority_timers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("templates")).unwrap();
    std::fs::create_dir_all(dir.path().join("public")).unwrap();
    std::fs::write(
        dir.path().join("templates/home.html"),
        "{{ base_url }}|{{ title }}|{{ html }}",
    )
    .unwrap();
    std::fs::write(dir.path().join("public/hello.txt"), "file").unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var n = 0;
      app.static("/static", "public");
      app.get("/", function (ctx) { return ctx.render("home.html", { title: "T", html: "<b>x</b>" }); });
      app.get("/api/count", function () { return { n: n }; });
      app.get("/static/override", function () { return "route"; });
      app.notFound(function (ctx) { return ctx.text(404, "nf:" + ctx.path); });
      app.every(20, function () { n++; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let home = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(
        String::from_utf8(home.body.to_vec()).unwrap(),
        "https://demo.example.com|T|&lt;b&gt;x&lt;/b&gt;"
    );
    assert_eq!(
        runtime
            .handle(get(runtime.as_ref(), "/static/hello.txt"))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"file")
    );
    // Plain JS string returns are JSON-encoded per spec 7.3 (same as js_core scalar test).
    assert_eq!(
        runtime
            .handle(get(runtime.as_ref(), "/static/override"))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"\"route\"")
    );
    let missing = runtime
        .handle(get(runtime.as_ref(), "/static/missing"))
        .await
        .unwrap();
    assert_eq!(missing.status, http::StatusCode::NOT_FOUND);
    assert_eq!(
        missing.body,
        bytes::Bytes::from_static(b"nf:/static/missing")
    );
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let count: serde_json::Value = serde_json::from_slice(
        &runtime
            .handle(get(runtime.as_ref(), "/api/count"))
            .await
            .unwrap()
            .body,
    )
    .unwrap();
    assert!(count["n"].as_u64().unwrap() >= 1);
    assert_eq!(
        runtime
            .handle(get(runtime.as_ref(), "/static/nope"))
            .await
            .unwrap()
            .status,
        http::StatusCode::NOT_FOUND
    );
    let bad_cron = tempfile::tempdir().unwrap();
    std::fs::write(
        bad_cron.path().join("index.js"),
        "app.cron(\"bad\", function(){});",
    )
    .unwrap();
    assert!(spawn_js_runtime(cfg(bad_cron.path(), 2000)).is_err());
    let bad_tpl = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(bad_tpl.path().join("templates")).unwrap();
    std::fs::write(bad_tpl.path().join("templates/bad.html"), "{{ unclosed").unwrap();
    std::fs::write(
        bad_tpl.path().join("index.js"),
        "app.get(\"/\", function(ctx){ return ctx.render(\"bad.html\", {}); });",
    )
    .unwrap();
    assert!(spawn_js_runtime(cfg(bad_tpl.path(), 2000)).is_err());
}

#[tokio::test]
async fn render_details_static_methods_timer_errors_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("templates")).unwrap();
    std::fs::create_dir_all(dir.path().join("public")).unwrap();
    std::fs::write(
        dir.path().join("templates/info.html"),
        "{{ asset_version }}|{{ current_path }}|{{ canonical }}|{{ title }}|{{ year }}",
    )
    .unwrap();
    std::fs::write(dir.path().join("public/hello.txt"), "hello").unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var count = 0;
      var promised = 0;
      app.static("/static", "public");
      app.get("/info", function (ctx) { return ctx.render("info.html", { title: "X" }, 201); });
      app.get("/missing-tpl", function (ctx) { return ctx.render("missing.html", {}); });
      app.get("/bad-data", function (ctx) { return ctx.render("info.html", "not-object"); });
      app.get("/api/ok", function () { return { ok: true }; });
      app.get("/api/counts", function () { return { count: count, promised: promised }; });
      app.get("/late-register", function () {
        app.every(10, function () {});
        return { ok: true };
      });
      app.every(10, function () {
        count++;
        if (count === 1) { throw new Error("timer boom"); }
      });
      app.every(15, async function () {
        await Promise.resolve();
        promised++;
      });
      app.notFound(function (ctx) { return ctx.text(404, "nf:" + ctx.path); });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let info = runtime
        .handle(get(runtime.as_ref(), "/info"))
        .await
        .unwrap();
    assert_eq!(info.status, http::StatusCode::CREATED);
    assert_eq!(
        info.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(info.headers.get("cache-control").unwrap(), "no-cache");
    let year = time::OffsetDateTime::now_utc().year();
    let body = String::from_utf8(info.body.to_vec()).unwrap();
    assert_eq!(
        body,
        format!("v1|/info|https://demo.example.com/info|X|{year}")
    );

    for path in ["/missing-tpl", "/bad-data"] {
        let resp = runtime.handle(get(runtime.as_ref(), path)).await.unwrap();
        assert_eq!(
            resp.status,
            http::StatusCode::INTERNAL_SERVER_ERROR,
            "{path}"
        );
        assert_eq!(&resp.body[..], "接口处理失败".as_bytes());
    }

    let head = runtime
        .handle(rt(Method::HEAD, "/static/hello.txt", ""))
        .await
        .unwrap();
    assert_eq!(head.status, http::StatusCode::OK);
    assert!(head.body.is_empty());
    assert_eq!(head.headers.get("content-length").unwrap(), "5");
    let post = runtime
        .handle(rt(Method::POST, "/static/hello.txt", ""))
        .await
        .unwrap();
    assert_eq!(post.status, http::StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post.headers.get("allow").unwrap(), "GET, HEAD");
    let api_missing = runtime
        .handle(get(runtime.as_ref(), "/api/missing"))
        .await
        .unwrap();
    assert_eq!(api_missing.status, http::StatusCode::NOT_FOUND);
    let body: serde_json::Value = serde_json::from_slice(&api_missing.body).unwrap();
    assert_eq!(body["error"], "接口不存在");
    let late = runtime
        .handle(get(runtime.as_ref(), "/late-register"))
        .await
        .unwrap();
    assert_eq!(late.status, http::StatusCode::INTERNAL_SERVER_ERROR);

    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let counts: serde_json::Value = serde_json::from_slice(
        &runtime
            .handle(get(runtime.as_ref(), "/api/counts"))
            .await
            .unwrap()
            .body,
    )
    .unwrap();
    assert!(counts["count"].as_u64().unwrap() >= 2, "{counts}");
    assert!(counts["promised"].as_u64().unwrap() >= 1, "{counts}");
    runtime.shutdown();

    let invalid_cases = [
        "app.static(\"bad\", \"public\");",
        "app.static(\"/api/x\", \"public\");",
        "app.static(\"/a?b\", \"public\");",
        "app.static(\"/a..b\", \"public\");",
        "app.static(\"/a//b\", \"public\");",
        "app.static(\"/s\", \"missing\");",
        "app.static(\"/s\", \"../outside\");",
        "app.static(\"/s\", \"public\"); app.static(\"/s\", \"public\");",
        "app.every(0, function () {});",
        "app.every(-5, function () {});",
        "app.every(1.5, function () {});",
        "app.every(\"10\", function () {});",
        "app.every(10, 5);",
        "app.cron(\"* * * *\", function () {});",
        "app.cron(\"60 * * * *\", function () {});",
        "app.cron(\"* 24 * * *\", function () {});",
        "app.cron(\"* * 0 * *\", function () {});",
        "app.cron(\"* * * 13 *\", function () {});",
        "app.cron(\"* * * * 8\", function () {});",
        "app.cron(\"5-3 * * * *\", function () {});",
        "app.cron(\"*/0 * * * *\", function () {});",
        "app.cron(\"* * * * *\", 5);",
    ];
    for src in invalid_cases {
        let case_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(case_dir.path().join("public")).unwrap();
        std::fs::write(case_dir.path().join("index.js"), src).unwrap();
        assert!(
            spawn_js_runtime(cfg(case_dir.path(), 2000)).is_err(),
            "{src}"
        );
    }

    let cron_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        cron_dir.path().join("index.js"),
        "app.cron(\"*/15 0-5 1,15 * 1-5\", function () {});",
    )
    .unwrap();
    let cron_runtime = spawn_js_runtime(cfg(cron_dir.path(), 2000)).unwrap();
    cron_runtime.shutdown();
}

#[tokio::test]
async fn root_static_404_fallback_headers_and_not_found_precedence() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("public")).unwrap();
    std::fs::write(dir.path().join("public/404.html"), "<h1>missing page</h1>").unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.static("/", "public");
      app.get("/api/ok", function () { return { ok: true }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    let get_resp = runtime
        .handle(get(runtime.as_ref(), "/missing"))
        .await
        .unwrap();
    assert_eq!(get_resp.status, http::StatusCode::NOT_FOUND);
    assert_eq!(
        get_resp.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(get_resp.headers.get("cache-control").unwrap(), "no-cache");
    assert_eq!(&get_resp.body[..], b"<h1>missing page</h1>");

    let head = runtime
        .handle(rt(Method::HEAD, "/missing", ""))
        .await
        .unwrap();
    assert_eq!(head.status, http::StatusCode::NOT_FOUND);
    assert_eq!(
        head.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(head.headers.get("cache-control").unwrap(), "no-cache");
    assert!(head.body.is_empty());

    let api_missing = runtime
        .handle(get(runtime.as_ref(), "/api/missing"))
        .await
        .unwrap();
    assert_eq!(api_missing.status, http::StatusCode::NOT_FOUND);
    assert_eq!(
        api_missing.headers.get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    let body: serde_json::Value = serde_json::from_slice(&api_missing.body).unwrap();
    assert_eq!(body["error"], "接口不存在");

    // Static mount method handling still wins when the mount prefix matches.
    let post_static = runtime
        .handle(rt(Method::POST, "/missing", ""))
        .await
        .unwrap();
    assert_eq!(post_static.status, http::StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post_static.headers.get("allow").unwrap(), "GET, HEAD");
    // Non-GET/HEAD route misses that fall through static lookup still use the
    // root 404.html fallback.
    let post_fallback = runtime
        .handle(rt(Method::POST, "/a%2fb", ""))
        .await
        .unwrap();
    assert_eq!(post_fallback.status, http::StatusCode::NOT_FOUND);
    assert_eq!(
        post_fallback.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(&post_fallback.body[..], b"<h1>missing page</h1>");
    runtime.shutdown();

    // app.notFound takes precedence over root static 404.html.
    let nf_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(nf_dir.path().join("public")).unwrap();
    std::fs::write(nf_dir.path().join("public/404.html"), "static-404").unwrap();
    std::fs::write(
        nf_dir.path().join("index.js"),
        r#"
      app.static("/", "public");
      app.notFound(function (ctx) { return ctx.text(410, "custom:" + ctx.path); });
    "#,
    )
    .unwrap();
    let nf_runtime = spawn_js_runtime(cfg(nf_dir.path(), 2000)).unwrap();
    let nf = nf_runtime
        .handle(get(nf_runtime.as_ref(), "/missing"))
        .await
        .unwrap();
    assert_eq!(nf.status, http::StatusCode::GONE);
    assert_eq!(&nf.body[..], b"custom:/missing");
    // Non-GET misses do not invoke app.notFound and use the 404.html fallback.
    let nf_post = nf_runtime
        .handle(rt(Method::POST, "/a%2fb", ""))
        .await
        .unwrap();
    assert_eq!(nf_post.status, http::StatusCode::NOT_FOUND);
    assert_eq!(&nf_post.body[..], b"static-404");
    nf_runtime.shutdown();

    // Without a 404.html the fallback is plain-text 404.
    let plain_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(plain_dir.path().join("public")).unwrap();
    std::fs::write(
        plain_dir.path().join("index.js"),
        r#"app.static("/", "public");"#,
    )
    .unwrap();
    let plain_runtime = spawn_js_runtime(cfg(plain_dir.path(), 2000)).unwrap();
    let plain = plain_runtime
        .handle(get(plain_runtime.as_ref(), "/missing"))
        .await
        .unwrap();
    assert_eq!(plain.status, http::StatusCode::NOT_FOUND);
    assert_eq!(
        plain.headers.get("content-type").unwrap(),
        "text/plain; charset=utf-8"
    );
    assert_eq!(&plain.body[..], b"404 Not Found");
    plain_runtime.shutdown();
}

#[tokio::test]
async fn oversized_static_file_is_rejected_for_get_and_head() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("public")).unwrap();
    std::fs::write(dir.path().join("public/small.txt"), "ok").unwrap();
    let big = std::fs::File::create(dir.path().join("public/big.bin")).unwrap();
    big.set_len((16 << 20) + 1).unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        "app.static(\"/static\", \"public\");",
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let small = runtime
        .handle(get(runtime.as_ref(), "/static/small.txt"))
        .await
        .unwrap();
    assert_eq!(small.status, http::StatusCode::OK);
    assert_eq!(&small.body[..], b"ok");
    for method in [Method::GET, Method::HEAD] {
        let resp = runtime
            .handle(rt(method, "/static/big.bin", ""))
            .await
            .unwrap();
        assert_eq!(resp.status, http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(&resp.body[..], "接口处理失败".as_bytes());
    }
    runtime.shutdown();
}

#[tokio::test]
async fn timer_timeout_does_not_kill_worker() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      app.every(25, function () { while (true) {} });
      app.get("/api/ok", function () { return { ok: true }; });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 40)).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/ok"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["ok"], true);
    runtime.shutdown();
}
