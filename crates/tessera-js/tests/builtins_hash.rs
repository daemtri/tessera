mod common;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use common::*;
use tessera_js::spawn_js_runtime;

#[tokio::test]
async fn builtin_hash_loads_caches_freezes_and_matches_vectors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var h = require("hash");
      var same = h === require("hash");
      var frozen = Object.isFrozen(h);
      var atLoad = h.digest("sha256", "abc");
      app.get("/api/hash", function () {
        return {
          same: same,
          frozen: frozen,
          atLoad: atLoad,
          loaderHidden: typeof __tessera_load_builtin,
          md5: h.digest("md5", "abc"),
          sha1: h.digest("sha1", "abc"),
          sha256: h.digest("sha256", "abc"),
          sha384: h.digest("sha384", "abc"),
          sha512: h.digest("sha512", "abc"),
          hmac: h.hmac("sha256", "key", "The quick brown fox jumps over the lazy dog"),
          hmacAbc: h.hmac("sha256", "key", "abc"),
          base64: h.digest("sha256", "abc", { outputEncoding: "base64" }),
          base64url: h.digest("sha256", "abc", { outputEncoding: "base64url" }),
          upperAlg: h.digest("  SHA256  ", "abc"),
          utf8Alias: h.digest("sha256", "abc", { inputEncoding: " UTF-8 " }),
          base64Input: h.digest("sha256", "YWJj", { inputEncoding: "base64" }),
          base64urlPaddedInput: h.digest("sha256", "YQ==", { inputEncoding: "base64url" }),
          base64urlUnpaddedInput: h.digest("sha256", "YQ", { inputEncoding: "base64url" }),
          hexInput: h.digest("sha256", "616263", { inputEncoding: "hex" }),
          nullOptions: h.digest("sha256", "abc", null),
          undefinedFields: h.digest("sha256", "abc", { inputEncoding: undefined, outputEncoding: null }),
          hmacHexKey: h.hmac("sha256", "6b6579", "abc", { keyEncoding: "hex" })
        };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/hash"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["same"], true);
    assert_eq!(body["frozen"], true);
    assert_eq!(body["loaderHidden"], "undefined");
    assert_eq!(
        body["atLoad"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(body["md5"], "900150983cd24fb0d6963f7d28e17f72");
    assert_eq!(body["sha1"], "a9993e364706816aba3e25717850c26c9cd0d89d");
    assert_eq!(
        body["sha256"],
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        body["sha384"],
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
    );
    assert_eq!(
        body["sha512"],
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
    );
    assert_eq!(
        body["hmac"],
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
    );
    let sha256_bytes =
        hex::decode("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad").unwrap();
    assert_eq!(body["base64"], STANDARD.encode(&sha256_bytes));
    assert_eq!(body["base64url"], URL_SAFE_NO_PAD.encode(&sha256_bytes));
    assert_eq!(body["upperAlg"], body["sha256"]);
    assert_eq!(body["utf8Alias"], body["sha256"]);
    assert_eq!(body["base64Input"], body["sha256"]);
    assert_eq!(
        body["base64urlPaddedInput"],
        "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"
    );
    assert_eq!(body["base64urlUnpaddedInput"], body["base64urlPaddedInput"]);
    assert_eq!(body["hexInput"], body["sha256"]);
    assert_eq!(body["nullOptions"], body["sha256"]);
    assert_eq!(body["undefinedFields"], body["sha256"]);
    assert_eq!(body["hmacHexKey"], body["hmacAbc"]);
    runtime.shutdown();
}

#[tokio::test]
async fn hash_rejects_bad_arguments_and_unknown_builtins() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("lib")).unwrap();
    std::fs::write(dir.path().join("lib/rel.js"), "exports.v = 7;").unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var h = require("hash");
      var rel = require("./lib/rel");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      app.get("/api/errors", function () {
        return {
          rel: rel.v,
          alg: errName(function () { h.digest("sha999", "abc"); }),
          algType: errName(function () { h.digest(1, "abc"); }),
          dataType: errName(function () { h.digest("sha256", 1); }),
          optionsType: errName(function () { h.digest("sha256", "abc", "hex"); }),
          optionsArray: errName(function () { h.digest("sha256", "abc", []); }),
          optionsFunction: errName(function () { h.digest("sha256", "abc", function () {}); }),
          unknownOption: errName(function () { h.digest("sha256", "abc", { bogus: true }); }),
          unknownUndefined: errName(function () { h.digest("sha256", "abc", { bogus: undefined }); }),
          fieldType: errName(function () { h.digest("sha256", "abc", { outputEncoding: 1 }); }),
          badEncoding: errName(function () { h.digest("sha256", "abc", { outputEncoding: "rot13" }); }),
          invalidHex: errName(function () { h.digest("sha256", "zz", { inputEncoding: "hex" }); }),
          oddHex: errName(function () { h.digest("sha256", "abc", { inputEncoding: "hex" }); }),
          hexWhitespace: errName(function () { h.digest("sha256", "61 62", { inputEncoding: "hex" }); }),
          badBase64: errName(function () { h.digest("sha256", "YQ", { inputEncoding: "base64" }); }),
          base64Whitespace: errName(function () { h.digest("sha256", "YW Jj", { inputEncoding: "base64" }); }),
          badBase64urlPadding: errName(function () { h.digest("sha256", "YQ=", { inputEncoding: "base64url" }); }),
          badUtf8Output: errName(function () { h.digest("sha256", "abc", { outputEncoding: "utf8" }); }),
          hmacAlg: errName(function () { h.hmac("nope", "k", "d"); }),
          hmacKeyType: errName(function () { h.hmac("sha256", 1, "d"); }),
          hmacDataType: errName(function () { h.hmac("sha256", "k", 1); }),
          hmacOptionsType: errName(function () { h.hmac("sha256", "k", "d", 1); }),
          hmacUnknownOption: errName(function () { h.hmac("sha256", "k", "d", { outputEncoding: "hex", bogus: 1 }); }),
          hmacBadKeyHex: errName(function () { h.hmac("sha256", "zz", "d", { keyEncoding: "hex" }); })
        };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/errors"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
    assert_eq!(body["rel"], 7);
    for key in [
        "alg",
        "algType",
        "dataType",
        "optionsType",
        "optionsArray",
        "optionsFunction",
        "unknownOption",
        "unknownUndefined",
        "fieldType",
        "badEncoding",
        "hmacAlg",
        "hmacKeyType",
        "hmacDataType",
        "hmacOptionsType",
        "hmacUnknownOption",
    ] {
        assert_eq!(body[key], "TypeError", "case {key}: {}", body[key]);
    }
    for key in [
        "invalidHex",
        "oddHex",
        "hexWhitespace",
        "badBase64",
        "base64Whitespace",
        "badBase64urlPadding",
        "badUtf8Output",
        "hmacBadKeyHex",
    ] {
        assert_eq!(body[key], "Error", "case {key}: {}", body[key]);
    }
    runtime.shutdown();

    std::fs::write(dir.path().join("index.js"), "require(\"fs\");").unwrap();
    assert!(spawn_js_runtime(cfg(dir.path(), 2000)).is_err());
}
