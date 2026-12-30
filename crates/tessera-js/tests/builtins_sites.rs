mod common;

use std::sync::Arc;

use common::*;
use tessera_js::sites::{SitesCapability, SitesError};
use tessera_js::spawn_js_runtime;

struct EchoSites;

impl SitesCapability for EchoSites {
    fn call(
        &self,
        method: &str,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, SitesError> {
        if method == "fail" {
            return Err(SitesError::new("forbidden", "target not allowed"));
        }
        Ok(serde_json::json!({"method": method, "params": params}))
    }
}

#[tokio::test]
async fn sites_builtin_only_exists_with_capability() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var sites = require("sites");
      var frozen = Object.isFrozen(sites);
      app.get("/api/frozen", function () {
        return { frozen: frozen };
      });
    "#,
    )
    .unwrap();

    let result = spawn_js_runtime(cfg(dir.path(), 2000));
    let err = match result {
        Ok(_) => panic!("ordinary site must not load the sites builtin"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("unknown builtin module"), "{err}");

    let mut config = cfg(dir.path(), 2000);
    config.sites = Some(Arc::new(EchoSites));
    let runtime = spawn_js_runtime(config).expect("authorized site should load sites builtin");
    let response = runtime
        .handle(get(runtime.as_ref(), "/api/frozen"))
        .await
        .expect("runtime response");
    assert_eq!(response.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(body["frozen"], true);
}

#[tokio::test]
async fn sites_call_roundtrips_json_and_reports_error_code() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var sites = require("sites");
      function capture(fn) {
        try {
          fn();
          return { threw: false };
        } catch (e) {
          return {
            threw: true,
            typeError: e instanceof TypeError,
            name: e.name
          };
        }
      }
      app.get("/api/echo", function () {
        var fail;
        try {
          sites.call("fail", {});
        } catch (e) {
          fail = {
            code: e.code,
            message: e.message,
            isError: e instanceof Error
          };
        }
        return {
          ok: sites.call("sites.list", {a: 1, nested: [true, "x"]}),
          omittedParams: sites.call("sites.ping"),
          nullParams: sites.call("sites.ping", null),
          fail: fail,
          emptyMethod: capture(function () { sites.call("", {}); }),
          arrayParams: capture(function () { sites.call("x", []); }),
          nonStringMethod: capture(function () { sites.call(1, {}); })
        };
      });
    "#,
    )
    .unwrap();

    let mut config = cfg(dir.path(), 2000);
    config.sites = Some(Arc::new(EchoSites));
    let runtime = spawn_js_runtime(config).unwrap();
    let response = runtime
        .handle(get(runtime.as_ref(), "/api/echo"))
        .await
        .expect("runtime response");
    assert_eq!(response.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(
        body["ok"],
        serde_json::json!({
            "method": "sites.list",
            "params": {"a": 1, "nested": [true, "x"]}
        })
    );
    assert_eq!(body["omittedParams"]["method"], "sites.ping");
    assert_eq!(body["omittedParams"]["params"], serde_json::json!({}));
    assert_eq!(body["nullParams"]["method"], "sites.ping");
    assert_eq!(body["nullParams"]["params"], serde_json::json!({}));
    assert_eq!(body["fail"]["code"], "forbidden");
    assert_eq!(body["fail"]["message"], "forbidden: target not allowed");
    assert_eq!(body["fail"]["isError"], true);
    assert_eq!(body["emptyMethod"]["threw"], true);
    assert_eq!(body["emptyMethod"]["typeError"], true);
    assert_eq!(body["arrayParams"]["threw"], true);
    assert_eq!(body["arrayParams"]["typeError"], true);
    assert_eq!(body["nonStringMethod"]["threw"], true);
    assert_eq!(body["nonStringMethod"]["typeError"], true);
}

#[tokio::test]
async fn sites_call_rejects_params_that_serialize_to_non_object() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var sites = require("sites");
      function capture(fn) {
        try {
          fn();
          return { threw: false };
        } catch (e) {
          return {
            threw: true,
            typeError: e instanceof TypeError,
            name: e.name
          };
        }
      }
      app.get("/api/tojson", function () {
        return {
          numberParams: capture(function () {
            sites.call("sites.ping", { toJSON: function () { return 42; } });
          }),
          stringParams: capture(function () {
            sites.call("sites.ping", { toJSON: function () { return "x"; } });
          }),
          nullParams: capture(function () {
            sites.call("sites.ping", { toJSON: function () { return null; } });
          }),
          objectParams: sites.call("sites.ping", {
            toJSON: function () { return { ok: true }; }
          })
        };
      });
    "#,
    )
    .unwrap();

    let mut config = cfg(dir.path(), 2000);
    config.sites = Some(Arc::new(EchoSites));
    let runtime = spawn_js_runtime(config).unwrap();
    let response = runtime
        .handle(get(runtime.as_ref(), "/api/tojson"))
        .await
        .expect("runtime response");
    assert_eq!(response.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    for key in ["numberParams", "stringParams", "nullParams"] {
        assert_eq!(body[key]["threw"], true, "{key}: {body}");
        assert_eq!(body[key]["typeError"], true, "{key}: {body}");
        assert_eq!(body[key]["name"], "TypeError", "{key}: {body}");
    }
    assert_eq!(
        body["objectParams"],
        serde_json::json!({
            "method": "sites.ping",
            "params": {"ok": true}
        })
    );
}

#[test]
fn sites_call_is_rejected_during_load() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"require("sites").call("x", {});"#,
    )
    .unwrap();

    let mut config = cfg(dir.path(), 2000);
    config.sites = Some(Arc::new(EchoSites));
    let err = match spawn_js_runtime(config) {
        Ok(_) => panic!("calling sites during load must fail"),
        Err(err) => err.to_string(),
    };
    assert!(
        err.contains("sites is only available during an operation"),
        "{err}"
    );
}
