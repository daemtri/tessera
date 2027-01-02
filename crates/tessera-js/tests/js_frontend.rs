mod common;

use bytes::Bytes;
use common::*;
use http::{HeaderMap, Method, StatusCode};
use tessera_js::{JsConfig, JsError, check_js_syntax, spawn_js_runtime};
use tessera_runtime::RuntimeRequest;

fn spawn_err(config: JsConfig) -> JsError {
    match spawn_js_runtime(config) {
        Ok(runtime) => {
            runtime.shutdown();
            panic!("expected frontend load error, but runtime started");
        }
        Err(err) => err,
    }
}

fn write(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn request(method: Method, uri: &str) -> RuntimeRequest {
    RuntimeRequest {
        method,
        uri: uri.parse().unwrap(),
        host: "demo.example.com".into(),
        headers: HeaderMap::new(),
        body: Bytes::new(),
    }
}

fn extract_asset_prefix(html: &str) -> String {
    let marker = "/_tessera/frontend/";
    let start = html.find(marker).expect("frontend asset marker") + marker.len();
    let rest = &html[start..];
    let end = rest.find('/').expect("asset version separator");
    format!("{marker}{}", &rest[..end])
}

fn extract_data(html: &str) -> serde_json::Value {
    let open = "<script id=\"__tessera_data__\" type=\"application/json\">";
    let start = html.find(open).expect("data script") + open.len();
    let rest = &html[start..];
    let end = rest.find("</script>").expect("data script end");
    serde_json::from_str(&rest[..end]).expect("valid data json")
}

fn frontend_site() -> String {
    r#"import { html, signal, computed, useSignal, router, link } from "tessera";

const Home = (props) => {
  const count = useSignal(2);
  const name = signal("Ada");
  const doubled = computed(function () { return count() * 2; });
  return html.section({ class: ["home", { active: true }] }, () => {
    html.h1(() => {
      html.text("Home ");
      html.text(props.who);
    });
    html.p({ id: "count" }, () => {
      html.text("count=");
      html.text(count);
      html.text(", doubled=");
      html.text(doubled);
    });
    html.input({ id: "name", model: name, placeholder: "Name" });
    html.div({ style: { color: "red", marginTop: 4 } }, "style");
    html(Child, { value: name });
  });
};

function Child(props) {
  const label = useSignal("child");
  return html.span({ id: "child" }, () => {
    html.text(props.value);
    html.text("/");
    html.text(label);
  });
}

const routes = {
  "/": Home,
  "/about/:id": (props) => html.div({ id: "about" }, () => {
    html.text("about ");
    html.text(props.params.id);
    html.text(" q=");
    html.text(props.query.q || "");
    html.text(" who=");
    html.text(props.who);
  }),
  "*": () => html.div({ id: "missing" }, "not found")
};

export default function App(props) {
  return html.div({ id: "shell" }, () => {
    html.nav(() => {
      link("/", "Home");
      link("/about/7?q=hi", "About");
    });
    html.main(() => {
      html.text(router(routes, { who: props.who }));
    });
  });
}
"#
    .to_string()
}

#[tokio::test]
async fn frontend_ssr_assets_and_routes() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("frontend/index.js"), &frontend_site());
    write(
        &dir.path().join("frontend/index.css"),
        ".home { color: red; }\n",
    );
    write(
        &dir.path().join("index.js"),
        r#"
      app.get("/", function (ctx) { return ctx.page({ who: "<Ada>", title: "首页" }); });
      app.get("/about", function (ctx) { return ctx.page({ who: "Bob" }, { title: "About", lang: "en" }); });
      app.get("/about/7", function (ctx) { return ctx.page({ who: "Bob" }, { title: "About", lang: "en", favicon: "/favicon.ico" }); });
      app.get("/csr", function (ctx) { return ctx.page({ who: "CSR" }, { ssr: false, title: "CSR" }); });
      app.get("/bad-option", function (ctx) { return ctx.page({}, { bogus: true }); });
      app.get("/bad-props", function (ctx) { return ctx.page("nope"); });
      app.get("/api/ping", function () { return { ok: true }; });
      app.notFound(function (ctx) { return ctx.page({}, { ssr: true }); });
    "#,
    );
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();

    let home = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(home.status, StatusCode::OK);
    assert_eq!(
        home.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(home.headers.get("cache-control").unwrap(), "no-cache");
    let html = String::from_utf8(home.body.to_vec()).unwrap();
    assert!(
        html.starts_with("<!doctype html>\n<html lang=\"zh-CN\">\n"),
        "{html}"
    );
    assert!(html.contains("<title>首页</title>"), "{html}");
    assert!(
        html.contains("<div id=\"app\"><!--t--><div id=\"shell\">"),
        "{html}"
    );
    assert!(html.contains("Home &lt;Ada&gt;"), "{html}");
    assert!(html.contains("count=2, doubled=4"), "{html}");
    assert!(html.contains("class=\"home active\""), "{html}");
    assert!(
        html.contains("style=\"color:red;margin-top:4px;\""),
        "{html}"
    );
    assert!(html.contains("placeholder=\"Name\""), "{html}");
    assert!(html.contains("value=\"Ada\""), "{html}");
    assert!(html.contains("href=\"/\""), "{html}");
    assert!(html.contains("href=\"/about/7?q=hi\""), "{html}");
    assert!(html.contains("id=\"child\">Ada/child</span>"), "{html}");
    assert!(
        html.contains(
            "<link rel=\"stylesheet\" href=\"https://demo.example.com/_tessera/frontend/"
        ),
        "{html}"
    );
    let prefix = extract_asset_prefix(&html);
    assert!(
        html.contains(&format!(
            "<script type=\"importmap\">{{\"imports\":{{\"tessera\":\"https://demo.example.com{prefix}/runtime.js\"}}}}</script>"
        )),
        "importmap missing in {html}"
    );
    assert!(html.contains(&format!(
        "<script type=\"module\" src=\"https://demo.example.com{prefix}/boot.js\"></script>"
    )));
    let data = extract_data(&html);
    assert_eq!(data["mode"], "ssr");
    assert_eq!(data["props"]["who"], "<Ada>");
    assert_eq!(data["basePath"], "");
    assert_eq!(data["state"], serde_json::json!([[], [2], ["child"]]));
    assert!(!html.contains("<script>alert"));

    // Assets are versioned, immutable, and respond correctly to GET/HEAD/other methods.
    let runtime_asset = runtime
        .handle(get(runtime.as_ref(), &format!("{prefix}/runtime.js")))
        .await
        .unwrap();
    assert_eq!(runtime_asset.status, StatusCode::OK);
    assert_eq!(
        runtime_asset.headers.get("content-type").unwrap(),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        runtime_asset.headers.get("cache-control").unwrap(),
        "public, max-age=31536000, immutable"
    );
    assert!(String::from_utf8_lossy(&runtime_asset.body).contains("export function signal"));
    let head = runtime
        .handle(request(Method::HEAD, &format!("{prefix}/runtime.js")))
        .await
        .unwrap();
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    let source = runtime
        .handle(get(runtime.as_ref(), &format!("{prefix}/src/index.js")))
        .await
        .unwrap();
    assert_eq!(source.status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&source.body).contains("export default function App"));
    let style = runtime
        .handle(get(runtime.as_ref(), &format!("{prefix}/style.css")))
        .await
        .unwrap();
    assert_eq!(style.status, StatusCode::OK);
    assert_eq!(
        style.headers.get("content-type").unwrap(),
        "text/css; charset=utf-8"
    );
    assert_eq!(&style.body[..], b".home { color: red; }\n");
    let missing_asset = runtime
        .handle(get(
            runtime.as_ref(),
            "/_tessera/frontend/deadbeef/runtime.js",
        ))
        .await
        .unwrap();
    assert_eq!(missing_asset.status, StatusCode::NOT_FOUND);
    let post_asset = runtime
        .handle(request(Method::POST, &format!("{prefix}/runtime.js")))
        .await
        .unwrap();
    assert_eq!(post_asset.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post_asset.headers.get("allow").unwrap(), "GET, HEAD");

    // Parameterized route with query + options.
    let about = runtime
        .handle(get(runtime.as_ref(), "/about/7?q=hi"))
        .await
        .unwrap();
    assert_eq!(about.status, StatusCode::OK);
    let about_html = String::from_utf8(about.body.to_vec()).unwrap();
    assert!(about_html.contains("<title>About</title>"));
    assert!(about_html.contains("<html lang=\"en\">"));
    assert!(about_html.contains("<link rel=\"icon\" href=\"/favicon.ico\">"));
    assert!(about_html.contains("about 7 q=hi who=Bob"), "{about_html}");
    assert!(about_html.contains("id=\"about\""));
    let about_data = extract_data(&about_html);
    assert_eq!(about_data["state"], serde_json::json!([[], []]));

    // notFound fallback renders the SPA wildcard route.
    let missing = runtime
        .handle(get(runtime.as_ref(), "/totally-unknown"))
        .await
        .unwrap();
    assert_eq!(missing.status, StatusCode::OK);
    let missing_html = String::from_utf8(missing.body.to_vec()).unwrap();
    assert!(
        missing_html.contains("id=\"missing\">not found</div>"),
        "{missing_html}"
    );

    // CSR shell has no rendered markup but carries props/mode.
    let csr = runtime.handle(get(runtime.as_ref(), "/csr")).await.unwrap();
    assert_eq!(csr.status, StatusCode::OK);
    let csr_html = String::from_utf8(csr.body.to_vec()).unwrap();
    assert!(csr_html.contains("<div id=\"app\"></div>"), "{csr_html}");
    assert!(csr_html.contains("<title>CSR</title>"));
    let csr_data = extract_data(&csr_html);
    assert_eq!(csr_data["mode"], "csr");
    assert_eq!(csr_data["props"]["who"], "CSR");
    assert_eq!(csr_data["state"], serde_json::Value::Null);
    assert!(!csr_html.contains("id=\"shell\""));

    // Invalid ctx.page arguments become 500 handler errors, while other routes keep working.
    for path in ["/bad-option", "/bad-props"] {
        let resp = runtime.handle(get(runtime.as_ref(), path)).await.unwrap();
        assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(&resp.body[..], "接口处理失败".as_bytes(), "{path}");
    }
    let ping = runtime
        .handle(get(runtime.as_ref(), "/api/ping"))
        .await
        .unwrap();
    assert_eq!(ping.status, StatusCode::OK);
    assert_eq!(&ping.body[..], b"{\"ok\":true}");

    runtime.shutdown();
}

#[tokio::test]
async fn frontend_ssr_form_controls_and_escaping() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        r#"import { html, signal } from "tessera";
export default function App() {
  const checked = signal(true);
  const picked = signal("b");
  const text = signal("line <1>");
  return html.form(() => {
    html.input({ type: "checkbox", id: "cb", model: checked });
    html.input({ type: "radio", name: "r", value: "a", id: "ra", model: signal("b") });
    html.input({ type: "radio", name: "r", value: "b", id: "rb", model: signal("b") });
    html.textarea({ id: "ta", model: text });
    html.select({ id: "sel", model: picked }, () => {
      html.option({ value: "a" }, "A");
      html.option({ value: "b" }, "B");
    });
    html.div({ id: "esc", title: "a\"b", "data-x": true }, "<script>&");
    html.input({ disabled: true, readOnly: true, id: "dis" });
  });
}
"#,
    );
    write(
        &dir.path().join("index.js"),
        "app.get(\"/\", function (ctx) { return ctx.page({}); });",
    );
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let page = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(page.status, StatusCode::OK);
    let html = String::from_utf8(page.body.to_vec()).unwrap();
    assert!(
        html.contains("<input checked id=\"cb\" type=\"checkbox\">"),
        "{html}"
    );
    assert!(
        html.contains("<input id=\"ra\" name=\"r\" type=\"radio\" value=\"a\">"),
        "{html}"
    );
    assert!(
        html.contains("<input checked id=\"rb\" name=\"r\" type=\"radio\" value=\"b\">"),
        "{html}"
    );
    assert!(
        html.contains("<textarea id=\"ta\">line &lt;1&gt;</textarea>"),
        "{html}"
    );
    assert!(
        html.contains("<option value=\"a\">A</option><option selected=\"\" value=\"b\">B</option>")
            || html
                .contains("<option value=\"a\">A</option><option selected value=\"b\">B</option>"),
        "{html}"
    );
    assert!(
        html.contains("data-x=\"true\" id=\"esc\" title=\"a&quot;b\">&lt;script&gt;&amp;</div>"),
        "{html}"
    );
    assert!(
        html.contains("<input disabled id=\"dis\" readonly>"),
        "{html}"
    );
    runtime.shutdown();
}

#[tokio::test]
async fn frontend_respects_base_path_and_asset_internal_paths() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        r#"import { html, link } from "tessera";
export default function App() {
  return html.div(() => {
    link("/about", "About");
  });
}
"#,
    );
    write(
        &dir.path().join("index.js"),
        "app.get(\"/\", function (ctx) { return ctx.page({}); });",
    );
    let mut config = cfg(dir.path(), 2000);
    config.base_url = "https://demo.example.com/site".into();
    let runtime = spawn_js_runtime(config).unwrap();
    let page = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(page.status, StatusCode::OK);
    let html = String::from_utf8(page.body.to_vec()).unwrap();
    assert!(html.contains("href=\"/site/about\""), "{html}");
    let prefix = extract_asset_prefix(&html);
    assert!(html.contains(&format!("https://demo.example.com/site{prefix}/runtime.js")));
    let data = extract_data(&html);
    assert_eq!(data["basePath"], "/site");

    // The host strips the mount prefix before calling the runtime, so asset paths
    // inside the runtime stay at the internal /_tessera/frontend/... prefix.
    let asset = runtime
        .handle(get(runtime.as_ref(), &format!("{prefix}/boot.js")))
        .await
        .unwrap();
    assert_eq!(asset.status, StatusCode::OK);
    runtime.shutdown();
}

#[tokio::test]
async fn frontend_errors_and_load_validation() {
    // A site without a frontend keeps working; ctx.page returns 500.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        "app.get(\"/page\", function (ctx) { return ctx.page({}); }); app.get(\"/ok\", function () { return { ok: true }; });",
    );
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let page = runtime
        .handle(get(runtime.as_ref(), "/page"))
        .await
        .unwrap();
    assert_eq!(page.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(&page.body[..], "接口处理失败".as_bytes());
    let ok = runtime.handle(get(runtime.as_ref(), "/ok")).await.unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    runtime.shutdown();

    // Runtime render exceptions yield 500 but do not kill the worker.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        r#"export default function App(props) {
  if (props.fail) { throw new Error("boom"); }
  return null;
}
"#,
    );
    write(
        &dir.path().join("index.js"),
        r#"
      app.get("/", function (ctx) { return ctx.page({ fail: true }); });
      app.get("/api/ok", function () { return { ok: true }; });
    "#,
    );
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let failed = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(failed.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(&failed.body[..], "接口处理失败".as_bytes());
    let ok = runtime
        .handle(get(runtime.as_ref(), "/api/ok"))
        .await
        .unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    runtime.shutdown();

    // Infinite component rendering is bounded by runtime_timeout (504) and does
    // not wedge the worker for later requests.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        r#"export default function App(props) {
  if (props.hang) { while (true) {} }
  return null;
}
"#,
    );
    write(
        &dir.path().join("index.js"),
        r#"
      app.get("/", function (ctx) { return ctx.page({ hang: true }); });
      app.get("/api/ok", function () { return { ok: true }; });
    "#,
    );
    let runtime = spawn_js_runtime(cfg(dir.path(), 500)).unwrap();
    let hung = runtime.handle(get(runtime.as_ref(), "/")).await;
    assert!(
        matches!(hung, Err(tessera_runtime::RuntimeError::Timeout)),
        "{hung:?}"
    );
    let ok = runtime
        .handle(get(runtime.as_ref(), "/api/ok"))
        .await
        .unwrap();
    assert_eq!(ok.status, StatusCode::OK);
    runtime.shutdown();

    // Syntax errors in frontend sources fail site load.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        "export default function () {",
    );
    write(
        &dir.path().join("index.js"),
        "app.get(\"/\", function (ctx) { return ctx.page(); });",
    );
    let err = spawn_err(cfg(dir.path(), 2000));
    assert!(err.to_string().contains("frontend"), "{err}");
    assert!(check_js_syntax(dir.path()).is_err());

    // Missing/extensionless/bare imports fail site load and check.
    for (source, needle) in [
        (
            "import { x } from \"./missing.js\";\nexport default function App() { return x; }\n",
            "missing.js",
        ),
        (
            "import { x } from \"./lib/x\";\nexport default function App() { return x; }\n",
            ".js",
        ),
        (
            "import x from \"pkg\";\nexport default function App() { return x; }\n",
            "relative",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("frontend/index.js"), source);
        write(
            &dir.path().join("index.js"),
            "app.get(\"/\", function (ctx) { return ctx.page(); });",
        );
        let err = spawn_err(cfg(dir.path(), 2000));
        assert!(
            err.to_string().contains(needle),
            "expected {needle} in {err}"
        );
        assert!(check_js_syntax(dir.path()).is_err());
    }

    // A missing entry or non-callable default export fails load.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("frontend")).unwrap();
    write(
        &dir.path().join("index.js"),
        "app.get(\"/\", function (ctx) { return ctx.page(); });",
    );
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err());

    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        "export default 42;\n",
    );
    write(
        &dir.path().join("index.js"),
        "app.get(\"/\", function (ctx) { return ctx.page(); });",
    );
    let err = spawn_err(cfg(dir.path(), 2000));
    assert!(err.to_string().contains("default export"), "{err}");

    // Valid frontend passes check_js_syntax.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("frontend/index.js"),
        "import { html } from \"tessera\";\nexport default function App() { return html.div(\"ok\"); }\n",
    );
    write(
        &dir.path().join("index.js"),
        "app.get(\"/\", function (ctx) { return ctx.page(); });",
    );
    check_js_syntax(dir.path()).unwrap();
}
