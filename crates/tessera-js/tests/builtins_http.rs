mod common;

use std::convert::Infallible;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, Request as AxumRequest, StatusCode};
use axum::response::Response;
use base64::Engine as _;
use bytes::Bytes;
use common::*;
use flate2::Compression;
use flate2::write::GzEncoder;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::PrivateKeyDer;
use rustls::server::WebPkiClientVerifier;
use rustls::{RootCertStore, ServerConfig};
use serde_json::{Value, json};
use tessera_js::{JsError, spawn_js_runtime};
use tessera_runtime::RuntimeError;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

fn js_lit(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    query: Option<String>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RecordedRequest {
    fn to_json(&self) -> Value {
        let mut headers = serde_json::Map::new();
        for (name, value) in &self.headers {
            let key = name.to_ascii_lowercase();
            let entry = headers
                .entry(key)
                .or_insert_with(|| Value::String(String::new()));
            let current = entry.as_str().unwrap_or("").to_string();
            if current.is_empty() {
                *entry = Value::String(value.clone());
            } else {
                *entry = Value::String(format!("{current}, {value}"));
            }
        }
        json!({
            "method": self.method,
            "path": self.path,
            "query": self.query.clone().unwrap_or_default(),
            "headers": headers,
            "body": String::from_utf8_lossy(&self.body),
        })
    }
}

#[derive(Clone)]
struct TestResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    delay: Option<Duration>,
}

impl TestResponse {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
            delay: None,
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            delay: None,
        }
    }

    fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    fn delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    fn redirect(status: u16, location: &str) -> Self {
        Self::status(status).header("location", location)
    }
}

struct TestState {
    requests: Mutex<Vec<RecordedRequest>>,
    handler: Box<dyn Fn(&RecordedRequest) -> TestResponse + Send + Sync>,
}

#[derive(Clone)]
struct TestServer {
    base: String,
    state: Arc<TestState>,
}

impl TestServer {
    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

async fn handle_test_request(
    State(state): State<Arc<TestState>>,
    request: AxumRequest<Body>,
) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 64 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let recorded = RecordedRequest {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().map(ToOwned::to_owned),
        headers: parts
            .headers
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: bytes.to_vec(),
    };
    state.requests.lock().unwrap().push(recorded.clone());
    let response = (state.handler)(&recorded);
    if let Some(delay) = response.delay {
        tokio::time::sleep(delay).await;
    }
    let mut result = Response::new(Body::from(response.body));
    *result.status_mut() = StatusCode::from_u16(response.status).unwrap();
    for (name, value) in response.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
        let value = HeaderValue::from_str(&value).unwrap();
        result.headers_mut().append(name, value);
    }
    result
}

async fn spawn_server(
    handler: impl Fn(&RecordedRequest) -> TestResponse + Send + Sync + 'static,
) -> TestServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = Arc::new(TestState {
        requests: Mutex::new(Vec::new()),
        handler: Box::new(handler),
    });
    let app = Router::new()
        .fallback(handle_test_request)
        .with_state(state.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    TestServer {
        base: format!("http://{addr}"),
        state,
    }
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn write_site(dir: &tempfile::TempDir, source: &str) {
    std::fs::write(dir.path().join("index.js"), source).unwrap();
}

async fn get_status(
    runtime: &dyn tessera_runtime::SiteRuntime,
    uri: &str,
) -> Result<(StatusCode, Value), RuntimeError> {
    let response = runtime.handle(get(runtime, uri)).await?;
    let status = response.status;
    let body: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
    Ok((status, body))
}

#[tokio::test]
async fn http_request_options_response_and_load_stage() {
    let server = spawn_server(|req| match req.path.as_str() {
        "/echo" => TestResponse::ok(req.to_json().to_string().into_bytes())
            .header("x-multi", "one")
            .header("x-multi", "two")
            .header("X-Case", "Value"),
        "/binary" => TestResponse::ok(vec![0xff, 0x00, b'A']),
        "/missing" => TestResponse::status(404).body("gone"),
        _ => TestResponse::status(500),
    })
    .await;

    // Calling http at load stage must fail the site load.
    let load_dir = tempfile::tempdir().unwrap();
    write_site(
        &load_dir,
        &format!(
            "var http = require(\"http\");\nhttp.get({});\n",
            js_lit(&server.url("/echo"))
        ),
    );
    let err = spawn_js_runtime(cfg(load_dir.path(), 1000))
        .err()
        .expect("load-stage http call must fail site load");
    assert!(
        matches!(err, JsError::Load(_)),
        "load-stage http call should fail load: {err:?}"
    );

    let source = r#"
      var http = require("http");
      var hashModule = require("hash");
      var cryptoModule = require("crypto");
      var jwtModule = require("jwt");
      var urlModule = require("url");
      var echoUrl = __ECHO__;
      var binaryUrl = __BINARY__;
      var missingUrl = __MISSING__;
      var builtinNames = ["http", "hash", "crypto", "jwt", "url"];
      var builtinSame = true;
      var builtinFrozen = true;
      for (var bi = 0; bi < builtinNames.length; bi++) {
        var firstModule = require(builtinNames[bi]);
        var secondModule = require(builtinNames[bi]);
        if (firstModule !== secondModule) builtinSame = false;
        if (!Object.isFrozen(firstModule)) builtinFrozen = false;
        var moduleKeys = Object.keys(firstModule);
        for (var mk = 0; mk < moduleKeys.length; mk++) {
          var moduleValue = firstModule[moduleKeys[mk]];
          if (moduleValue !== null && typeof moduleValue === "object" && !Object.isFrozen(moduleValue)) {
            builtinFrozen = false;
          }
          if (moduleValue !== null && typeof moduleValue === "object") {
            var subKeys = Object.keys(moduleValue);
            for (var sk2 = 0; sk2 < subKeys.length; sk2++) {
              var subValue = moduleValue[subKeys[sk2]];
              if (subValue !== null && typeof subValue === "object" && !Object.isFrozen(subValue)) {
                builtinFrozen = false;
              }
            }
          }
        }
      }
      var loadDigestValue = hashModule.digest("sha256", "abc");
      function attempt(fn) {
        try {
          var value = fn();
          if (value && typeof value.then === "function") {
            value.then(function () {}, function () {});
          }
          return { threw: false };
        } catch (e) {
          return {
            threw: true,
            name: e && e.name ? String(e.name) : "",
            message: e && e.message ? String(e.message) : ""
          };
        }
      }
      app.get("/builtins", function () {
        return {
          same: builtinSame,
          frozen: builtinFrozen,
          loadDigest: loadDigestValue
        };
      });
      app.get("/validate", function () {
        var good = echoUrl;
        var cyclic = {};
        cyclic.self = cyclic;
        var out = {};
        out.badUrl = attempt(function () { http.get("not a url"); });
        out.badScheme = attempt(function () { http.get("ftp://127.0.0.1/x"); });
        out.userinfo = attempt(function () { http.get("http://user:SECRET_PASS_MARKER@127.0.0.1:1/x"); });
        out.unknownOption = attempt(function () { http.get(good, { bogus: true }); });
        out.hostHeader = attempt(function () { http.get(good, { headers: { Host: "evil" } }); });
        out.contentLength = attempt(function () { http.get(good, { headers: { "Content-Length": "1" } }); });
        out.proxyHeader = attempt(function () { http.get(good, { headers: { "Proxy-Foo": "bar" } }); });
        out.connectionHeader = attempt(function () { http.get(good, { headers: { Connection: "keep-alive" } }); });
        out.crlfValue = attempt(function () { http.get(good, { headers: { "X-Test": "a\r\nInjected: 1" } }); });
        out.crlfName = attempt(function () { http.get(good, { headers: { "X\r\nBad": "1" } }); });
        out.nulValue = attempt(function () { http.get(good, { headers: { "X-Test": "a\0b" } }); });
        out.bodyLimit = attempt(function () {
          return http.post(good, { body: "0123456789", maxRequestBytes: 5 });
        });
        out.jsonBodyLimit = attempt(function () {
          return http.post(good, { body: { value: "0123456789" }, maxRequestBytes: 8 });
        });
        out.shorthandMethod = attempt(function () { return http.get(good, { method: "POST" }); });
        out.deleteMethod = attempt(function () { return http.delete(good, { method: "GET" }); });
        out.badMethod = attempt(function () { return http.request(good, { method: "GE T" }); });
        out.maxResponseTooLarge = attempt(function () {
          return http.get(good, { maxResponseBytes: 16 * 1024 * 1024 + 1 });
        });
        out.maxRequestTooLarge = attempt(function () {
          return http.get(good, { maxRequestBytes: 16 * 1024 * 1024 + 1 });
        });
        out.timeoutZero = attempt(function () { return http.get(good, { timeoutMs: 0 }); });
        out.timeoutFrac = attempt(function () { return http.get(good, { timeoutMs: 1.5 }); });
        out.timeoutInf = attempt(function () { return http.get(good, { timeoutMs: Infinity }); });
        out.maxRedirectsNeg = attempt(function () { return http.get(good, { maxRedirects: -1 }); });
        out.badResponseType = attempt(function () { return http.get(good, { responseType: "json" }); });
        out.tlsOnHttp = attempt(function () { return http.get(good, { tls: {} }); });
        out.headersArray = attempt(function () { return http.get(good, { headers: [] }); });
        out.bodyNumber = attempt(function () { return http.post(good, { body: 42 }); });
        out.queryNested = attempt(function () { return http.get(good, { query: { a: { b: 1 } } }); });
        out.cyclicBody = attempt(function () { return http.post(good, { body: cyclic }); });
        var vp = http.get(good);
        out.validPromise = { threw: false, isPromise: vp instanceof Promise };
        vp.then(function () {}, function () {});
        return out;
      });
      app.get("/get", async function () {
        var res = await http.get(echoUrl + "?x=1&y=2", {
          query: { x: "override", z: "3" },
          headers: {
            "X-Multi": ["one", "two"],
            "X-Single": "s",
            "X-Null": null,
            "X-Undefined": undefined
          }
        });
        return res;
      });
      app.get("/query-array", async function () {
        var res = await http.get(echoUrl + "?c=keep&b=old", {
          query: { a: ["x y", "z"], b: ["1", "2"] }
        });
        return JSON.parse(res.body).query;
      });
      app.get("/post-json", async function () {
        var res = await http.post(echoUrl, {
          body: { a: 1, b: [2, "x"] },
          headers: { "X-Test": "json" }
        });
        return JSON.parse(res.body);
      });
      app.get("/post-json-explicit", async function () {
        var res = await http.post(echoUrl, {
          body: { a: 1 },
          headers: { "Content-Type": "text/custom" }
        });
        return JSON.parse(res.body);
      });
      app.get("/methods", async function () {
        var out = {};
        var g = await http.get(echoUrl);
        out.get = JSON.parse(g.body).method;
        var h = await http.head(echoUrl);
        out.headStatus = h.status;
        out.headBody = h.body;
        var p = await http.post(echoUrl, { body: "p" });
        out.post = JSON.parse(p.body).method;
        var u = await http.put(echoUrl, { body: "u" });
        out.put = JSON.parse(u.body).method;
        var pa = await http.patch(echoUrl, { body: "t" });
        out.patch = JSON.parse(pa.body).method;
        var d = await http.delete(echoUrl);
        out.delete = JSON.parse(d.body).method;
        var rd = await http.request(echoUrl);
        out.requestDefault = JSON.parse(rd.body).method;
        var rc = await http.request(echoUrl, { method: "patch" });
        out.requestCustom = JSON.parse(rc.body).method;
        return out;
      });
      app.get("/base64", async function () {
        var b = await http.get(binaryUrl, { responseType: "base64" });
        var t = await http.get(binaryUrl);
        return { b: b, t: t };
      });
      app.get("/notfound", async function () {
        var res = await http.get(missingUrl);
        return { status: res.status, ok: res.ok, body: res.body, bytes: res.bytes };
      });
    "#
    .replace("__ECHO__", &js_lit(&server.url("/echo")))
    .replace("__BINARY__", &js_lit(&server.url("/binary")))
    .replace("__MISSING__", &js_lit(&server.url("/missing")));

    let dir = tempfile::tempdir().unwrap();
    write_site(&dir, &source);
    let runtime = spawn_js_runtime(cfg(dir.path(), 3000)).unwrap();

    let (status, builtins) = get_status(runtime.as_ref(), "/builtins").await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(builtins["same"], true, "{builtins}");
    assert_eq!(builtins["frozen"], true, "{builtins}");
    assert_eq!(
        builtins["loadDigest"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let (status, validation) = get_status(runtime.as_ref(), "/validate").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{validation}");
    let fields = [
        "badUrl",
        "badScheme",
        "userinfo",
        "unknownOption",
        "hostHeader",
        "contentLength",
        "proxyHeader",
        "connectionHeader",
        "crlfValue",
        "crlfName",
        "nulValue",
        "bodyLimit",
        "jsonBodyLimit",
        "shorthandMethod",
        "deleteMethod",
        "badMethod",
        "maxResponseTooLarge",
        "maxRequestTooLarge",
        "timeoutZero",
        "timeoutFrac",
        "timeoutInf",
        "maxRedirectsNeg",
        "badResponseType",
        "tlsOnHttp",
        "headersArray",
        "bodyNumber",
        "queryNested",
        "cyclicBody",
    ];
    for field in fields {
        assert_eq!(
            validation[field]["threw"], true,
            "validation {field} must throw synchronously: {}",
            validation[field]
        );
    }
    for field in [
        "unknownOption",
        "shorthandMethod",
        "deleteMethod",
        "badMethod",
        "maxResponseTooLarge",
        "maxRequestTooLarge",
        "timeoutZero",
        "timeoutFrac",
        "timeoutInf",
        "maxRedirectsNeg",
        "badResponseType",
        "tlsOnHttp",
        "headersArray",
        "bodyNumber",
        "queryNested",
        "cyclicBody",
    ] {
        assert_eq!(
            validation[field]["name"], "TypeError",
            "{field} should throw TypeError: {}",
            validation[field]
        );
    }
    for field in ["bodyLimit", "jsonBodyLimit"] {
        assert_eq!(
            validation[field]["name"], "Error",
            "{field} should throw Error: {}",
            validation[field]
        );
    }
    assert!(
        !validation["userinfo"]["message"]
            .as_str()
            .unwrap()
            .contains("SECRET_PASS_MARKER"),
        "userinfo error must not leak credentials: {}",
        validation["userinfo"]
    );
    assert!(
        !validation["bodyLimit"]["message"]
            .as_str()
            .unwrap()
            .contains("0123456789"),
        "body limit error must not leak body: {}",
        validation["bodyLimit"]
    );
    assert_eq!(validation["validPromise"]["threw"], false);
    assert_eq!(validation["validPromise"]["isPromise"], true);

    let (status, body) = get_status(runtime.as_ref(), "/get").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], 200);
    assert_eq!(body["ok"], true);
    assert!(
        body["url"]
            .as_str()
            .unwrap()
            .ends_with("/echo?y=2&x=override&z=3"),
        "query override order/encoding wrong: {}",
        body["url"]
    );
    assert_eq!(
        body["headers"]["x-multi"], "one, two",
        "{}",
        body["headers"]
    );
    assert_eq!(body["headers"]["x-case"], "Value", "{}", body["headers"]);
    assert!(
        body["headers"]
            .as_object()
            .unwrap()
            .keys()
            .all(|key| key == &key.to_ascii_lowercase()),
        "response header keys must be lowercase: {}",
        body["headers"]
    );
    let echo: Value = serde_json::from_str(body["body"].as_str().unwrap()).unwrap();
    assert_eq!(echo["method"], "GET");
    assert_eq!(echo["path"], "/echo");
    assert_eq!(echo["query"], "y=2&x=override&z=3");
    assert_eq!(echo["headers"]["x-multi"], "one, two");
    assert_eq!(echo["headers"]["x-single"], "s");
    assert!(echo["headers"].get("x-null").is_none(), "{echo}");
    assert!(echo["headers"].get("x-undefined").is_none(), "{echo}");
    assert_eq!(
        body["bytes"].as_u64().unwrap() as usize,
        body["body"].as_str().unwrap().len()
    );

    let (status, query) = get_status(runtime.as_ref(), "/query-array").await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(query, "c=keep&a=x+y&a=z&b=1&b=2");

    let (status, post_json) = get_status(runtime.as_ref(), "/post-json").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{post_json}");
    assert_eq!(post_json["method"], "POST");
    assert_eq!(post_json["headers"]["content-type"], "application/json");
    assert_eq!(post_json["headers"]["x-test"], "json");
    assert_eq!(post_json["body"], r#"{"a":1,"b":[2,"x"]}"#);

    let (status, explicit) = get_status(runtime.as_ref(), "/post-json-explicit")
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{explicit}");
    assert_eq!(explicit["headers"]["content-type"], "text/custom");
    assert_eq!(explicit["body"], r#"{"a":1}"#);

    let (status, methods) = get_status(runtime.as_ref(), "/methods").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{methods}");
    assert_eq!(methods["get"], "GET");
    assert_eq!(methods["headStatus"], 200);
    assert_eq!(methods["headBody"], "");
    assert_eq!(methods["post"], "POST");
    assert_eq!(methods["put"], "PUT");
    assert_eq!(methods["patch"], "PATCH");
    assert_eq!(methods["delete"], "DELETE");
    assert_eq!(methods["requestDefault"], "GET");
    assert_eq!(methods["requestCustom"], "PATCH");

    let (status, binary) = get_status(runtime.as_ref(), "/base64").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{binary}");
    assert_eq!(binary["b"]["status"], 200);
    assert_eq!(binary["b"]["ok"], true);
    assert_eq!(binary["b"]["bytes"], 3);
    assert_eq!(
        binary["b"]["body"],
        base64::engine::general_purpose::STANDARD.encode([0xff, 0x00, b'A'])
    );
    let expected_text = String::from_utf8_lossy(&[0xff, 0x00, b'A']).into_owned();
    assert_eq!(binary["t"]["body"], expected_text);
    assert_eq!(binary["t"]["bytes"], 3);

    let (status, not_found) = get_status(runtime.as_ref(), "/notfound").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{not_found}");
    assert_eq!(not_found["status"], 404);
    assert_eq!(not_found["ok"], false);
    assert_eq!(not_found["body"], "gone");
    assert_eq!(not_found["bytes"], 4);

    runtime.shutdown();
}

#[tokio::test]
async fn http_redirects_gzip_limits_and_timeouts() {
    let target = spawn_server(|req| match req.path.as_str() {
        "/echo" => TestResponse::ok(req.to_json().to_string().into_bytes()),
        _ => TestResponse::status(404),
    })
    .await;
    let target_base = target.base.clone();
    let gz_payload = b"hello gzip world".repeat(20);
    let gz_bytes = gzip(&gz_payload);
    let gz_for_server = gz_bytes.clone();
    let empty_gz = gzip(b"");
    let bomb = gzip(&vec![b'a'; 4096]);

    let source = spawn_server(move |req| match req.path.as_str() {
        "/r302" => TestResponse::redirect(302, "/echo"),
        "/r303" => TestResponse::redirect(303, "/echo"),
        "/r307" => TestResponse::redirect(307, "/echo"),
        "/r308" => TestResponse::redirect(308, "/echo"),
        "/r-cross" => TestResponse::redirect(302, &format!("{target_base}/echo")),
        "/r-loop" => TestResponse::redirect(302, "/r-loop"),
        "/r-missing" => TestResponse::status(302),
        "/echo" => TestResponse::ok(req.to_json().to_string().into_bytes()),
        "/gzip" => TestResponse::ok(gz_for_server.clone()).header("content-encoding", "gzip"),
        "/empty-gzip" => TestResponse::ok(empty_gz.clone()).header("content-encoding", "gzip"),
        "/bomb" => TestResponse::ok(bomb.clone()).header("content-encoding", "gzip"),
        "/slow" => TestResponse::ok("slow-ok").delay(Duration::from_millis(350)),
        "/timeout-secret" => TestResponse::ok("never").delay(Duration::from_millis(400)),
        _ => TestResponse::status(404),
    })
    .await;

    let main_source = r#"
      var http = require("http");
      var base = __SOURCE__;
      app.get("/redirects", async function () {
        var posted = await http.post(base + "/r302", {
          body: "hello",
          headers: {
            "Content-Type": "text/plain",
            "Authorization": "Bearer same",
            "Cookie": "a=b",
            "X-Keep": "yes"
          }
        });
        var echo302 = JSON.parse(posted.body);
        var preserved = await http.post(base + "/r307", {
          body: "payload",
          headers: {
            "Content-Type": "text/plain",
            "Authorization": "Bearer same"
          }
        });
        var echo307 = JSON.parse(preserved.body);
        var seeOther = await http.post(base + "/r303", {
          body: "see",
          headers: { "Content-Type": "text/plain" }
        });
        var echo303 = JSON.parse(seeOther.body);
        var cross = await http.get(base + "/r-cross", {
          headers: {
            "Authorization": "Bearer cross",
            "Cookie": "s=1",
            "X-Keep": "yes"
          }
        });
        var echoCross = JSON.parse(cross.body);
        var noFollow = await http.get(base + "/r302", { followRedirects: false });
        var redirectCode = null;
        try {
          await http.get(base + "/r-loop", { maxRedirects: 2 });
        } catch (e) {
          redirectCode = e && e.code;
        }
        var missingCode = null;
        try {
          await http.get(base + "/r-missing");
        } catch (e) {
          missingCode = e && e.code;
        }
        return {
          echo302: echo302,
          url302: posted.url,
          status302: posted.status,
          echo307: echo307,
          url307: preserved.url,
          echo303: echo303,
          echoCross: echoCross,
          crossUrl: cross.url,
          noFollowStatus: noFollow.status,
          noFollowOk: noFollow.ok,
          noFollowLocation: noFollow.headers.location,
          redirectCode: redirectCode,
          missingCode: missingCode
        };
      });
      app.get("/gzip", async function () {
        var good = await http.get(base + "/gzip");
        var empty = await http.get(base + "/empty-gzip");
        var tooLarge = null;
        try {
          await http.get(base + "/bomb", { maxResponseBytes: 1024 });
        } catch (e) {
          tooLarge = e && e.code;
        }
        var raw = await http.get(base + "/gzip", {
          decompress: false,
          responseType: "base64"
        });
        return {
          goodBody: good.body,
          goodBytes: good.bytes,
          emptyBody: empty.body,
          emptyBytes: empty.bytes,
          tooLarge: tooLarge,
          rawBytes: raw.bytes,
          rawBody: raw.body
        };
      });
      app.get("/timeouts", async function () {
        var timeoutCode = null;
        var timeoutMessage = "";
        try {
          await http.get(base + "/timeout-secret?token=TIMEOUT_SECRET_MARKER", {
            timeoutMs: 50
          });
        } catch (e) {
          timeoutCode = e && e.code;
          timeoutMessage = e && e.message ? String(e.message) : "";
        }
        return { timeoutCode: timeoutCode, timeoutMessage: timeoutMessage };
      });
    "#
    .replace("__SOURCE__", &js_lit(&source.base));

    let dir = tempfile::tempdir().unwrap();
    write_site(&dir, &main_source);
    let runtime = spawn_js_runtime(cfg(dir.path(), 3000)).unwrap();

    let (status, redirects) = get_status(runtime.as_ref(), "/redirects").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{redirects}");
    assert_eq!(redirects["status302"], 200);
    assert_eq!(redirects["echo302"]["method"], "GET");
    assert_eq!(redirects["echo302"]["body"], "");
    assert!(
        redirects["echo302"]["headers"]
            .get("content-type")
            .is_none()
    );
    assert_eq!(
        redirects["echo302"]["headers"]["authorization"],
        "Bearer same"
    );
    assert_eq!(redirects["echo302"]["headers"]["cookie"], "a=b");
    assert!(
        redirects["url302"].as_str().unwrap().ends_with("/echo"),
        "{}",
        redirects["url302"]
    );

    assert_eq!(redirects["echo307"]["method"], "POST");
    assert_eq!(redirects["echo307"]["body"], "payload");
    assert_eq!(
        redirects["echo307"]["headers"]["content-type"],
        "text/plain"
    );
    assert_eq!(
        redirects["echo307"]["headers"]["authorization"],
        "Bearer same"
    );
    assert!(redirects["url307"].as_str().unwrap().ends_with("/echo"));

    assert_eq!(redirects["echo303"]["method"], "GET");
    assert_eq!(redirects["echo303"]["body"], "");

    assert_eq!(redirects["echoCross"]["method"], "GET");
    assert!(
        redirects["echoCross"]["headers"]
            .get("authorization")
            .is_none()
    );
    assert!(redirects["echoCross"]["headers"].get("cookie").is_none());
    assert_eq!(redirects["echoCross"]["headers"]["x-keep"], "yes");
    assert_eq!(redirects["crossUrl"], format!("{}/echo", target.base));

    assert_eq!(redirects["noFollowStatus"], 302);
    assert_eq!(redirects["noFollowOk"], false);
    assert_eq!(redirects["noFollowLocation"], "/echo");
    assert_eq!(redirects["redirectCode"], "HTTP_REDIRECT");
    assert_eq!(redirects["missingCode"], "HTTP_REDIRECT");

    let (status, gzip_result) = get_status(runtime.as_ref(), "/gzip").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{gzip_result}");
    assert_eq!(
        gzip_result["goodBody"].as_str().unwrap().as_bytes(),
        gz_payload.as_slice()
    );
    assert_eq!(gzip_result["goodBytes"], gz_payload.len());
    assert_eq!(gzip_result["emptyBody"], "");
    assert_eq!(gzip_result["emptyBytes"], 0);
    assert_eq!(gzip_result["tooLarge"], "HTTP_TOO_LARGE");
    assert_eq!(gzip_result["rawBytes"], gz_bytes.len());
    let raw_decoded = base64::engine::general_purpose::STANDARD
        .decode(gzip_result["rawBody"].as_str().unwrap())
        .unwrap();
    assert_eq!(raw_decoded, gz_bytes);

    let (status, timeout) = get_status(runtime.as_ref(), "/timeouts").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{timeout}");
    assert_eq!(timeout["timeoutCode"], "HTTP_TIMEOUT");
    assert!(
        !timeout["timeoutMessage"]
            .as_str()
            .unwrap()
            .contains("TIMEOUT_SECRET_MARKER"),
        "timeout error leaked query: {}",
        timeout["timeoutMessage"]
    );

    runtime.shutdown();

    // Operation timeout must produce 504 semantics (RuntimeError::Timeout) and
    // late completion must never resume the timed-out JS operation.
    let op_source = r#"
      var http = require("http");
      var after = 0;
      app.get("/op-timeout", async function () {
        var res = await http.get(__SLOW__);
        after += 1;
        return { status: res.status };
      });
      app.get("/after", function () { return { after: after }; });
    "#
    .replace("__SLOW__", &js_lit(&source.url("/slow")));
    let op_dir = tempfile::tempdir().unwrap();
    write_site(&op_dir, &op_source);
    let op_runtime = spawn_js_runtime(cfg(op_dir.path(), 120)).unwrap();
    let started = Instant::now();
    let err = op_runtime
        .handle(get(op_runtime.as_ref(), "/op-timeout"))
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "operation timeout should fire promptly: {:?}",
        started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (status, after) = get_status(op_runtime.as_ref(), "/after").await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        after["after"], 0,
        "late HTTP completion must not run JS after op timeout: {after}"
    );
    op_runtime.shutdown();
}

#[derive(Clone)]
struct TlsFixtures {
    ca_pem: String,
    server_cert_pem: String,
    server_key_pem: String,
    client_cert_pem: String,
    client_key_pem: String,
}

fn generate_ca_fixtures(server_names: Vec<String>) -> TlsFixtures {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "Tessera Test CA");
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);

    let server_key = KeyPair::generate().unwrap();
    let mut server_params = CertificateParams::new(server_names).unwrap();
    server_params
        .distinguished_name
        .push(DnType::CommonName, "test-server");
    server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server_cert = server_params.signed_by(&server_key, &issuer).unwrap();

    let client_key = KeyPair::generate().unwrap();
    let mut client_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    client_params
        .distinguished_name
        .push(DnType::CommonName, "test-client");
    client_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let client_cert = client_params.signed_by(&client_key, &issuer).unwrap();

    TlsFixtures {
        ca_pem: ca_cert.pem(),
        server_cert_pem: server_cert.pem(),
        server_key_pem: server_key.serialize_pem(),
        client_cert_pem: client_cert.pem(),
        client_key_pem: client_key.serialize_pem(),
    }
}

fn generate_self_signed_fixtures() -> TlsFixtures {
    let key = KeyPair::generate().unwrap();
    let mut params =
        CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params.self_signed(&key).unwrap();
    TlsFixtures {
        ca_pem: String::new(),
        server_cert_pem: cert.pem(),
        server_key_pem: key.serialize_pem(),
        client_cert_pem: String::new(),
        client_key_pem: String::new(),
    }
}

fn parse_certs(pem: &str) -> Vec<rustls::pki_types::CertificateDer<'static>> {
    rustls_pemfile::certs(&mut std::io::Cursor::new(pem.as_bytes()))
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

fn parse_key(pem: &str) -> PrivateKeyDer<'static> {
    rustls_pemfile::private_key(&mut std::io::Cursor::new(pem.as_bytes()))
        .unwrap()
        .unwrap()
}

#[allow(deprecated)]
fn build_tls_server_config(
    cert_pem: &str,
    key_pem: &str,
    client_ca_pem: Option<&str>,
) -> Arc<ServerConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap();
    let builder = match client_ca_pem {
        Some(ca_pem) => {
            let mut roots = RootCertStore::empty();
            for cert in parse_certs(ca_pem) {
                roots.add(cert).unwrap();
            }
            let verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider)
                .build()
                .unwrap();
            builder.with_client_cert_verifier(verifier)
        }
        None => builder.with_no_client_auth(),
    };
    Arc::new(
        builder
            .with_single_cert(parse_certs(cert_pem), parse_key(key_pem))
            .unwrap(),
    )
}

async fn spawn_tls_test_server(config: Arc<ServerConfig>, body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(config);
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let tls = match acceptor.accept(tcp).into_fallible().await {
                    Ok(tls) => tls,
                    Err((_error, mut io)) => {
                        // Let the fatal TLS alert reach the client before closing.
                        let mut buf = [0u8; 1024];
                        let _ = tokio::time::timeout(
                            Duration::from_millis(200),
                            tokio::io::AsyncReadExt::read(&mut io, &mut buf),
                        )
                        .await;
                        let _ = tokio::io::AsyncWriteExt::shutdown(&mut io).await;
                        return;
                    }
                };
                let io = TokioIo::new(tls);
                let service = service_fn(move |_req: hyper::Request<Incoming>| async move {
                    Ok::<_, Infallible>(hyper::Response::new(Full::new(Bytes::from_static(
                        body.as_bytes(),
                    ))))
                });
                let _ = http1::Builder::new().serve_connection(io, service).await;
            });
        }
    });
    format!("https://{addr}")
}

#[tokio::test]
async fn http_tls_options_and_busy_limit() {
    let self_signed = generate_self_signed_fixtures();
    let self_signed_config = build_tls_server_config(
        &self_signed.server_cert_pem,
        &self_signed.server_key_pem,
        None,
    );
    let self_signed_url = spawn_tls_test_server(self_signed_config, "tls-ok").await;

    let ca_fixtures = generate_ca_fixtures(vec!["localhost".to_string()]);
    let ca_config = build_tls_server_config(
        &ca_fixtures.server_cert_pem,
        &ca_fixtures.server_key_pem,
        None,
    );
    let ca_url = spawn_tls_test_server(ca_config, "ca-ok").await;

    let mtls_config = build_tls_server_config(
        &ca_fixtures.server_cert_pem,
        &ca_fixtures.server_key_pem,
        Some(&ca_fixtures.ca_pem),
    );
    let mtls_url = spawn_tls_test_server(mtls_config, "mtls-ok").await;

    let http_server = spawn_server(|req| match req.path.as_str() {
        "/slow" => TestResponse::ok("slow").delay(Duration::from_millis(150)),
        "/fast" => TestResponse::ok("fast"),
        _ => TestResponse::status(404),
    })
    .await;

    let source = r#"
      var http = require("http");
      var selfSignedUrl = __SELF_SIGNED__;
      var caUrl = __CA_URL__;
      var mtlsUrl = __MTLS_URL__;
      var slowUrl = __SLOW__;
      var fastUrl = __FAST__;
      app.get("/tls", async function () {
        var result = {};
        try {
          await http.get(selfSignedUrl);
          result.selfSigned = "resolved";
        } catch (e) {
          result.selfSigned = e && e.code;
        }
        try {
          var insecure = await http.get(selfSignedUrl, {
            tls: { insecureSkipVerify: true }
          });
          result.insecureBody = insecure.body;
        } catch (e) {
          result.insecureError = e && e.code;
        }
        try {
          await http.get(caUrl, { tls: { caPem: __CA_PEM__ } });
          result.caNoName = "resolved";
        } catch (e) {
          result.caNoName = e && e.code;
        }
        try {
          var ca = await http.get(caUrl, {
            tls: { caPem: __CA_PEM__, serverName: "localhost" }
          });
          result.caBody = ca.body;
        } catch (e) {
          result.caError = e && e.code;
        }
        try {
          var mtls = await http.get(mtlsUrl, {
            tls: {
              caPem: __CA_PEM__,
              serverName: "localhost",
              clientCertPem: __CLIENT_CERT__,
              clientKeyPem: __CLIENT_KEY__
            }
          });
          result.mtlsBody = mtls.body;
        } catch (e) {
          result.mtlsError = e && e.code;
        }
        try {
          await http.get(mtlsUrl, {
            tls: { caPem: __CA_PEM__, serverName: "localhost" }
          });
          result.mtlsMissing = "resolved";
        } catch (e) {
          result.mtlsMissing = e && e.code;
        }
        try {
          http.get(caUrl, {
            tls: {
              caPem: "-----BEGIN CERTIFICATE-----\nSECRET_PEM_MARKER\n-----END CERTIFICATE-----"
            }
          });
          result.badPem = { threw: false };
        } catch (e) {
          result.badPem = {
            threw: true,
            name: e && e.name,
            message: e && e.message ? String(e.message) : ""
          };
        }
        try {
          http.get(caUrl, { tls: { clientCertPem: __CLIENT_CERT__ } });
          result.halfPair = { threw: false };
        } catch (e) {
          result.halfPair = {
            threw: true,
            name: e && e.name,
            message: e && e.message ? String(e.message) : ""
          };
        }
        try {
          http.get(caUrl, { tls: { bogus: true } });
          result.unknownTls = { threw: false };
        } catch (e) {
          result.unknownTls = { threw: true, name: e && e.name };
        }
        return result;
      });
      app.get("/burst", async function () {
        var reqs = [];
        for (var i = 0; i < 65; i++) reqs.push(http.get(slowUrl));
        var busyCount = 0;
        var okCount = 0;
        var otherCodes = [];
        var checked = [];
        for (var j = 0; j < reqs.length; j++) {
          checked.push(reqs[j].then(
            function (res) { if (res.status === 200) okCount++; },
            function (err) {
              var code = err && err.code;
              if (code === "HTTP_BUSY") busyCount++;
              else otherCodes.push(String(code));
            }
          ));
        }
        await Promise.all(checked);
        var later = await http.get(fastUrl);
        return {
          busyCount: busyCount,
          okCount: okCount,
          otherCodes: otherCodes,
          later: later.body
        };
      });
    "#
    .replace("__SELF_SIGNED__", &js_lit(&self_signed_url))
    .replace("__CA_URL__", &js_lit(&ca_url))
    .replace("__MTLS_URL__", &js_lit(&mtls_url))
    .replace("__CA_PEM__", &js_lit(&ca_fixtures.ca_pem))
    .replace("__CLIENT_CERT__", &js_lit(&ca_fixtures.client_cert_pem))
    .replace("__CLIENT_KEY__", &js_lit(&ca_fixtures.client_key_pem))
    .replace("__SLOW__", &js_lit(&http_server.url("/slow")))
    .replace("__FAST__", &js_lit(&http_server.url("/fast")));

    let dir = tempfile::tempdir().unwrap();
    write_site(&dir, &source);
    let runtime = spawn_js_runtime(cfg(dir.path(), 3000)).unwrap();

    let (status, tls) = get_status(runtime.as_ref(), "/tls").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{tls}");
    assert_eq!(tls["selfSigned"], "HTTP_TLS", "{tls}");
    assert_eq!(tls["insecureBody"], "tls-ok", "{tls}");
    assert_eq!(tls["caNoName"], "HTTP_TLS", "{tls}");
    assert_eq!(tls["caBody"], "ca-ok", "{tls}");
    assert_eq!(tls["mtlsBody"], "mtls-ok", "{tls}");
    assert_eq!(tls["mtlsMissing"], "HTTP_TLS", "{tls}");
    assert_eq!(tls["badPem"]["threw"], true, "{tls}");
    assert_eq!(tls["badPem"]["name"], "Error", "{tls}");
    assert!(
        !tls["badPem"]["message"]
            .as_str()
            .unwrap()
            .contains("SECRET_PEM_MARKER"),
        "TLS error leaked PEM: {}",
        tls["badPem"]
    );
    assert!(
        !tls["badPem"]["message"]
            .as_str()
            .unwrap()
            .contains("BEGIN CERTIFICATE"),
        "TLS error leaked PEM header: {}",
        tls["badPem"]
    );
    assert_eq!(tls["halfPair"]["threw"], true, "{tls}");
    assert_eq!(tls["halfPair"]["name"], "Error", "{tls}");
    assert_eq!(tls["unknownTls"]["threw"], true, "{tls}");
    assert_eq!(tls["unknownTls"]["name"], "TypeError", "{tls}");

    let before_burst = http_server.requests().len();
    let (status, burst) = get_status(runtime.as_ref(), "/burst").await.unwrap();
    assert_eq!(status, StatusCode::OK, "{burst}");
    assert_eq!(burst["busyCount"], 1, "{burst}");
    assert_eq!(burst["okCount"], 64, "{burst}");
    assert_eq!(burst["otherCodes"], json!([]), "{burst}");
    assert_eq!(burst["later"], "fast", "{burst}");
    let recorded = http_server.requests();
    let slow_count = recorded[before_burst..]
        .iter()
        .filter(|req| req.path == "/slow")
        .count();
    let fast_count = recorded[before_burst..]
        .iter()
        .filter(|req| req.path == "/fast")
        .count();
    assert_eq!(slow_count, 64, "only 64 slow requests should be sent");
    assert_eq!(
        fast_count, 1,
        "later request must succeed after slots release"
    );

    runtime.shutdown();
}
