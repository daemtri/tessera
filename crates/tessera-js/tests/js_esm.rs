mod common;

use common::*;
use http::StatusCode;
use tessera_js::{JsConfig, JsError, check_js_syntax, spawn_js_runtime};

fn write(path: &std::path::Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn spawn_err(config: JsConfig) -> JsError {
    match spawn_js_runtime(config) {
        Ok(runtime) => {
            runtime.shutdown();
            panic!("expected load error, but runtime started");
        }
        Err(err) => err,
    }
}

#[tokio::test]
async fn esm_entry_imports_esm_cjs_builtins_and_top_level_await() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        r#"import { digest } from "hash";
import url, { encodeQuery } from "url";
import { randomUUID } from "crypto";
import http, { get as httpGet, delete as httpDelete } from "http";
import jwt, { sign as jwtSign } from "jwt";
import legacy from "./lib/legacy.js";
import { helperValue, greet, sameLegacy } from "./lib/helper";
import dirValue from "./lib/dir";
import { combined } from "./lib/circle-a.js";

const awaited = await Promise.resolve("awaited");
let ticks = 0;

app.get("/api/esm", function () {
  return {
    digest: digest("sha256", "abc"),
    query: encodeQuery({ a: "x y" }),
    urlPath: url.parse("https://example.com/a/b?x=1").pathname,
    uuidLength: randomUUID().length,
    httpTypes: [typeof http.request, typeof httpGet, typeof httpDelete],
    jwtTypes: [typeof jwt.sign, typeof jwtSign],
    legacyKind: legacy.kind,
    legacyBase: legacy.fromBase,
    legacySame: sameLegacy(legacy),
    helperValue: helperValue,
    greeting: greet("Ada"),
    dirValue: dirValue,
    circle: combined(),
    awaited: awaited
  };
});
app.get("/api/ticks", function () {
  return { ticks: ticks };
});
app.every(40, function () {
  ticks += 1;
});
"#,
    );
    write(
        &dir.path().join("lib/base.js"),
        "module.exports = \"base-cjs\";\n",
    );
    write(
        &dir.path().join("lib/legacy.js"),
        "const base = require(\"./base.js\");\nmodule.exports = { kind: typeof require, fromBase: base };\n",
    );
    write(
        &dir.path().join("lib/helper.js"),
        "import legacy from \"./legacy.js\";\nexport const helperValue = \"helper:\" + legacy.fromBase;\nexport function greet(name) { return \"hi \" + name; }\nexport function sameLegacy(other) { return other === legacy; }\n",
    );
    write(
        &dir.path().join("lib/dir/index.js"),
        "export default \"dir-index\";\n",
    );
    write(
        &dir.path().join("lib/circle-a.js"),
        "import { bValue } from \"./circle-b.js\";\nexport function aValue() { return \"a\"; }\nexport function combined() { return aValue() + bValue; }\n",
    );
    write(
        &dir.path().join("lib/circle-b.js"),
        "import { aValue } from \"./circle-a.js\";\nexport const bValue = \"b\";\nexport function callA() { return aValue(); }\n",
    );

    let mut config = cfg(dir.path(), 3000);
    let runtime = spawn_js_runtime(config.clone()).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/esm"))
        .await
        .unwrap();
    assert_eq!(resp.status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(
        body["digest"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(body["query"], "a=x+y");
    assert_eq!(body["urlPath"], "/a/b");
    assert_eq!(body["uuidLength"], 36);
    assert_eq!(
        body["httpTypes"],
        serde_json::json!(["function", "function", "function"])
    );
    assert_eq!(
        body["jwtTypes"],
        serde_json::json!(["function", "function"])
    );
    assert_eq!(body["legacyKind"], "function");
    assert_eq!(body["legacyBase"], "base-cjs");
    assert_eq!(body["legacySame"], true);
    assert_eq!(body["helperValue"], "helper:base-cjs");
    assert_eq!(body["greeting"], "hi Ada");
    assert_eq!(body["dirValue"], "dir-index");
    assert_eq!(body["circle"], "ab");
    assert_eq!(body["awaited"], "awaited");

    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let ticks: serde_json::Value = serde_json::from_slice(
        &runtime
            .handle(get(runtime.as_ref(), "/api/ticks"))
            .await
            .unwrap()
            .body,
    )
    .unwrap();
    assert!(ticks["ticks"].as_u64().unwrap() >= 1, "{ticks}");
    runtime.shutdown();

    check_js_syntax(dir.path()).expect("valid ESM/CJS site should pass check");
    // Reuse the same config to make sure the clone path is exercised too.
    config.runtime_timeout = std::time::Duration::from_secs(3);
    let runtime = spawn_js_runtime(config).unwrap();
    assert_eq!(
        runtime
            .handle(get(runtime.as_ref(), "/api/ticks"))
            .await
            .unwrap()
            .status,
        StatusCode::OK
    );
    runtime.shutdown();
}

#[tokio::test]
async fn esm_entry_works_with_frontend_ssr_loader() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        r#"import { digest } from "hash";
import { marker } from "./lib/pages.js";
app.get("/", function (ctx) {
  return ctx.page({ title: "ESM+FE", hash: digest("sha256", marker) });
});
"#,
    );
    write(
        &dir.path().join("lib/pages.js"),
        "export const marker = \"server-lib\";\n",
    );
    write(
        &dir.path().join("frontend/index.js"),
        r#"import { html, useSignal } from "tessera";
export default function App(props) {
  const n = useSignal(7);
  return html.div({ id: "app-root" }, () => {
    html.text("from-frontend:");
    html.text(props.title);
    html.text(":");
    html.text(n);
  });
}
"#,
    );
    let runtime = spawn_js_runtime(cfg(dir.path(), 3000)).unwrap();
    let page = runtime.handle(get(runtime.as_ref(), "/")).await.unwrap();
    assert_eq!(page.status, StatusCode::OK);
    let html = String::from_utf8(page.body.to_vec()).unwrap();
    assert!(html.contains("<title>ESM+FE</title>"), "{html}");
    assert!(html.contains("from-frontend:"), "{html}");
    runtime.shutdown();
}

#[tokio::test]
async fn cjs_require_rejects_esm_and_esm_reports_import_errors() {
    // CJS entry requiring an ESM module fails with a clear error.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        "const mod = require(\"./lib/mod.js\");\napp.get(\"/\", function () { return mod; });\n",
    );
    write(&dir.path().join("lib/mod.js"), "export const value = 1;\n");
    let err = spawn_err(cfg(dir.path(), 2000));
    assert!(
        err.to_string().contains("require cannot load ES module"),
        "{err}"
    );
    assert!(err.to_string().contains("mod.js"), "{err}");

    // ESM importing named exports from a CommonJS module is rejected at link time.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        "import { foo } from \"./lib/legacy.js\";\napp.get(\"/\", function () { return foo; });\n",
    );
    write(
        &dir.path().join("lib/legacy.js"),
        "module.exports = { foo: 1 };\n",
    );
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err());

    // Missing module / non-js extension / bare unknown package / syntax errors.
    for (source, needle) in [
        (
            "import x from \"./lib/missing.js\";\napp.get(\"/\", function () { return x; });\n",
            "missing.js",
        ),
        (
            "import x from \"./lib/data.json\";\napp.get(\"/\", function () { return x; });\n",
            ".js",
        ),
        (
            "import x from \"some-package\";\napp.get(\"/\", function () { return x; });\n",
            "relative paths",
        ),
        (
            "import { x } from \"./lib/bad-syntax.js\";\napp.get(\"/\", function () { return x; });\n",
            "bad-syntax.js",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write(&dir.path().join("index.js"), source);
        write(&dir.path().join("lib/data.json"), "{}");
        write(&dir.path().join("lib/bad-syntax.js"), "export const = ;\n");
        let err = spawn_err(cfg(dir.path(), 2000));
        assert!(
            err.to_string().contains(needle),
            "expected {needle} in {err}"
        );
        let check = check_js_syntax(dir.path());
        assert!(check.is_err(), "check should fail for {needle}");
    }

    // ESM syntax error in the entry itself fails load and check.
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("index.js"), "export default function (");
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err());
    assert!(check_js_syntax(dir.path()).is_err());

    // ESM import resolution respects the site root.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        "import x from \"../outside.js\";\napp.get(\"/\", function () { return x; });\n",
    );
    let err = spawn_err(cfg(dir.path(), 2000));
    assert!(err.to_string().contains("../outside.js"), "{err}");
    assert!(check_js_syntax(dir.path()).is_err());
}

#[tokio::test]
async fn esm_check_rejects_missing_imports_exports_and_bad_syntax() {
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        "import { value } from \"./lib/value.js\";\napp.get(\"/\", function () { return value; });\n",
    );
    write(
        &dir.path().join("lib/value.js"),
        "export const value = 2;\n",
    );
    check_js_syntax(dir.path()).unwrap();

    write(
        &dir.path().join("lib/value.js"),
        "export const other = 2;\n",
    );
    assert!(check_js_syntax(dir.path()).is_err());

    write(
        &dir.path().join("lib/value.js"),
        "export const value = 2;\nexport const broken = ;\n",
    );
    assert!(check_js_syntax(dir.path()).is_err());

    // CJS logic and ESM logic can coexist across files in the same site.
    let dir = tempfile::tempdir().unwrap();
    write(
        &dir.path().join("index.js"),
        "const legacy = require(\"./lib/legacy.js\");\napp.get(\"/api/legacy\", function () { return legacy; });\n",
    );
    write(
        &dir.path().join("lib/legacy.js"),
        "module.exports = { ok: true };\n",
    );
    write(
        &dir.path().join("lib/extra.js"),
        "export const unused = 1;\n",
    );
    check_js_syntax(dir.path()).unwrap();
}
