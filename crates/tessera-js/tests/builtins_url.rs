mod common;

use common::*;
use tessera_js::spawn_js_runtime;

#[tokio::test]
async fn url_parse_format_and_ipv6_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r##"
      var u = require("url");
      var same = u === require("url");
      var frozen = Object.isFrozen(u);
      var loadHost = u.parse("https://example.com/load").hostname;
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      var parsed = u.parse("  https://API.Example.com:8443/a%20b?x=1&x=2&y=a+b%20c#frag%20x  ");
      var roundtrip = u.format(parsed);
      var reparsed = u.parse(roundtrip);
      var roundtripStable = u.format(reparsed) === roundtrip;
      var ipv6 = u.parse("http://[::1]:8080/");
      var defaultPort = u.parse("https://example.com:443/");
      var formattedHost = u.format({
        protocol: "https",
        host: "example.com:8443",
        pathname: "/a b",
        query: { b: "x y", a: ["1", "2"], n: 3, skip: null },
        hash: "frag"
      });
      var formattedHostname = u.format({
        protocol: "http:",
        hostname: "::1",
        port: "8080",
        pathname: "/",
        search: "?a=1",
        hash: "#h"
      });
      var formattedIpv6NumberPort = u.format({
        protocol: "http",
        hostname: "::1",
        port: 8080,
        search: "?a=1"
      });
      var formattedEmpty = u.format({
        protocol: "https:",
        hostname: "Example.COM",
        pathname: ""
      });
      var queryWins = u.format({
        protocol: "https",
        hostname: "example.com",
        query: { b: "2", a: "1" },
        search: "?ignored=1"
      });
      app.get("/api/url", function () {
        return {
          same: same,
          frozen: frozen,
          loadHost: loadHost,
          parsed: parsed,
          roundtrip: roundtrip,
          reparsed: reparsed,
          roundtripStable: roundtripStable,
          ipv6: ipv6,
          defaultPort: defaultPort,
          formattedHost: formattedHost,
          formattedHostname: formattedHostname,
          formattedIpv6NumberPort: formattedIpv6NumberPort,
          formattedEmpty: formattedEmpty,
          queryWins: queryWins,
          errors: {
            parseRelative: errName(function () { u.parse("/relative/path"); }),
            parseEmpty: errName(function () { u.parse("   "); }),
            parseBad: errName(function () { u.parse("http://exa mple.com"); }),
            parseType: errName(function () { u.parse(1); }),
            parseMissing: errName(function () { u.parse(); }),
            parseBadPercent: errName(function () { u.parse("https://example.com/?a=%ZZ"); }),
            formatType: errName(function () { u.format(null); }),
            formatString: errName(function () { u.format("https://example.com"); }),
            formatArray: errName(function () { u.format([]); }),
            formatNoProtocol: errName(function () { u.format({ host: "example.com" }); }),
            formatProtocolType: errName(function () { u.format({ protocol: 1, host: "example.com" }); }),
            formatNoHost: errName(function () { u.format({ protocol: "https" }); }),
            formatHostType: errName(function () { u.format({ protocol: "https", host: 1, hostname: "example.com" }); }),
            formatHostnameType: errName(function () { u.format({ protocol: "https", hostname: 1 }); }),
            formatPortNegative: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: -1 }); }),
            formatPortFloat: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: 1.5 }); }),
            formatPortType: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: true }); }),
            formatBadPort: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: "abc" }); }),
            formatBadPath: errName(function () { u.format({ protocol: "https", hostname: "example.com", pathname: "abc" }); }),
            formatBadPathType: errName(function () { u.format({ protocol: "https", hostname: "example.com", pathname: 1 }); }),
            formatBadSearchType: errName(function () { u.format({ protocol: "https", hostname: "example.com", search: 1 }); }),
            formatBadHashType: errName(function () { u.format({ protocol: "https", hostname: "example.com", hash: 1 }); }),
            formatBadProtocol: errName(function () { u.format({ protocol: "1http", hostname: "example.com" }); })
          }
        };
      });
    "##,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/url"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(body["same"], true);
    assert_eq!(body["frozen"], true);
    assert_eq!(body["loadHost"], "example.com");

    let parsed = &body["parsed"];
    assert_eq!(parsed["protocol"], "https:");
    assert_eq!(parsed["hostname"], "api.example.com");
    assert_eq!(parsed["port"], "8443");
    assert_eq!(parsed["host"], "api.example.com:8443");
    assert_eq!(parsed["pathname"], "/a%20b");
    assert_eq!(parsed["search"], "?x=1&x=2&y=a+b%20c");
    assert_eq!(parsed["query"]["x"][0], "1");
    assert_eq!(parsed["query"]["x"][1], "2");
    assert_eq!(parsed["query"]["y"], "a b c");
    assert_eq!(parsed["hash"], "#frag%20x");
    assert_eq!(
        body["roundtrip"],
        "https://api.example.com:8443/a%20b?x=1&x=2&y=a+b+c#frag%20x"
    );
    assert_eq!(body["roundtripStable"], true);
    let reparsed = &body["reparsed"];
    assert_eq!(reparsed["protocol"], parsed["protocol"]);
    assert_eq!(reparsed["hostname"], parsed["hostname"]);
    assert_eq!(reparsed["port"], parsed["port"]);
    assert_eq!(reparsed["host"], parsed["host"]);
    assert_eq!(reparsed["pathname"], parsed["pathname"]);
    assert_eq!(reparsed["query"], parsed["query"]);
    assert_eq!(reparsed["hash"], parsed["hash"]);

    let ipv6 = &body["ipv6"];
    assert_eq!(ipv6["protocol"], "http:");
    assert_eq!(ipv6["hostname"], "::1");
    assert_eq!(ipv6["port"], "8080");
    assert_eq!(ipv6["host"], "[::1]:8080");
    assert_eq!(ipv6["pathname"], "/");
    assert_eq!(ipv6["search"], "");
    assert_eq!(ipv6["hash"], "");
    assert!(ipv6["query"].as_object().unwrap().is_empty());

    assert_eq!(body["defaultPort"]["port"], "");
    assert_eq!(body["defaultPort"]["host"], "example.com");

    assert_eq!(
        body["formattedHost"],
        "https://example.com:8443/a%20b?a=1&a=2&b=x+y&n=3#frag"
    );
    assert_eq!(body["formattedHostname"], "http://[::1]:8080/?a=1#h");
    assert_eq!(body["formattedIpv6NumberPort"], "http://[::1]:8080/?a=1");
    assert_eq!(body["formattedEmpty"], "https://example.com/");
    assert_eq!(body["queryWins"], "https://example.com/?a=1&b=2");

    let errors = &body["errors"];
    for key in [
        "parseRelative",
        "parseEmpty",
        "parseBad",
        "parseBadPercent",
        "formatBadPort",
        "formatBadPath",
        "formatBadProtocol",
    ] {
        assert_eq!(errors[key], "Error", "case {key}: {}", errors[key]);
    }
    for key in [
        "parseType",
        "parseMissing",
        "formatType",
        "formatString",
        "formatArray",
        "formatNoProtocol",
        "formatProtocolType",
        "formatNoHost",
        "formatHostType",
        "formatHostnameType",
        "formatPortNegative",
        "formatPortFloat",
        "formatPortType",
        "formatBadPathType",
        "formatBadSearchType",
        "formatBadHashType",
    ] {
        assert_eq!(errors[key], "TypeError", "case {key}: {}", errors[key]);
    }
    runtime.shutdown();
}

#[tokio::test]
async fn url_query_and_percent_encode() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r##"
      var u = require("url");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      var encoded = u.encodeQuery({ b: "x y", a: ["1", "2"], n: 3, skip: null });
      var decoded = u.decodeQuery("?a=1&a=2&b=x+y%20z");
      var plainDecoded = u.decodeQuery("a=1&b=hello+world");
      var empty1 = u.decodeQuery("");
      var empty2 = u.decodeQuery("?");
      var encodedEmpty = u.encodeQuery({});
      var percent = u.percentEncode("a b*c~!");
      var unicode = u.percentEncode("浣犲ソ");
      var roundSource = {
        z: "last",
        a: ["x y", "~", "a+b"],
        flag: true,
        zero: 0,
        none: null,
        undef: undefined,
        empty: [],
        name: "café"
      };
      var roundtrip = u.decodeQuery(u.encodeQuery(roundSource));
      app.get("/api/url-query", function () {
        var errors = {};
        errors.invalidPercent = errName(function () { u.decodeQuery("a=%ZZ"); });
        errors.truncatedPercent = errName(function () { u.decodeQuery("a=%2"); });
        errors.badUtf8 = errName(function () { u.decodeQuery("a=%FF"); });
        errors.decodeType = errName(function () { u.decodeQuery(1); });
        errors.encodePlain = errName(function () { u.encodeQuery([1]); });
        errors.encodeNull = errName(function () { u.encodeQuery(null); });
        errors.encodeString = errName(function () { u.encodeQuery("a=1"); });
        errors.encodeDate = errName(function () { u.encodeQuery(new Date()); });
        errors.nestedObject = errName(function () { u.encodeQuery({ a: { b: 1 } }); });
        errors.nestedArray = errName(function () { u.encodeQuery({ a: [[1]] }); });
        errors.functionValue = errName(function () { u.encodeQuery({ a: function () {} }); });
        errors.symbolValue = errName(function () { u.encodeQuery({ a: Symbol("x") }); });
        errors.bigintValue = errName(function () { u.encodeQuery({ a: 1n }); });
        errors.nanValue = errName(function () { u.encodeQuery({ a: NaN }); });
        errors.infValue = errName(function () { u.encodeQuery({ a: Infinity }); });
        errors.arrayNull = errName(function () { u.encodeQuery({ a: [null] }); });
        errors.arrayObject = errName(function () { u.encodeQuery({ a: [{}] }); });
        errors.arrayFunction = errName(function () { u.encodeQuery({ a: [function () {}] }); });
        errors.percentType = errName(function () { u.percentEncode(1); });
        errors.percentMissing = errName(function () { u.percentEncode(); });
        return {
          encoded: encoded,
          decoded: decoded,
          plainDecoded: plainDecoded,
          empty1: empty1,
          empty2: empty2,
          encodedEmpty: encodedEmpty,
          percent: percent,
          unicode: unicode,
          roundtrip: roundtrip,
          roundKeys: Object.keys(roundtrip),
          hasNone: "none" in roundtrip,
          hasUndef: "undef" in roundtrip,
          hasEmpty: "empty" in roundtrip,
          errors: errors
        };
      });
    "##,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/url-query"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(body["encoded"], "a=1&a=2&b=x+y&n=3");
    assert_eq!(body["decoded"]["a"][0], "1");
    assert_eq!(body["decoded"]["a"][1], "2");
    assert_eq!(body["decoded"]["b"], "x y z");
    assert_eq!(body["plainDecoded"]["a"], "1");
    assert_eq!(body["plainDecoded"]["b"], "hello world");
    assert!(body["empty1"].as_object().unwrap().is_empty());
    assert!(body["empty2"].as_object().unwrap().is_empty());
    assert_eq!(body["encodedEmpty"], "");
    assert_eq!(body["percent"], "a%20b%2Ac~%21");
    assert_eq!(body["unicode"], "%E6%B5%A3%E7%8A%B2%E3%82%BD");
    assert_eq!(
        body["roundtrip"]["a"],
        serde_json::json!(["x y", "~", "a+b"])
    );
    assert_eq!(body["roundtrip"]["flag"], "true");
    assert_eq!(body["roundtrip"]["zero"], "0");
    assert_eq!(body["roundtrip"]["name"], "café");
    assert_eq!(body["roundtrip"]["z"], "last");
    assert_eq!(
        body["roundKeys"],
        serde_json::json!(["a", "flag", "name", "z", "zero"])
    );
    assert_eq!(body["hasNone"], false);
    assert_eq!(body["hasUndef"], false);
    assert_eq!(body["hasEmpty"], false);

    let errors = &body["errors"];
    for key in ["invalidPercent", "truncatedPercent", "badUtf8"] {
        assert_eq!(errors[key], "Error", "case {key}: {}", errors[key]);
    }
    for key in [
        "decodeType",
        "encodePlain",
        "encodeNull",
        "encodeString",
        "encodeDate",
        "nestedObject",
        "nestedArray",
        "functionValue",
        "symbolValue",
        "bigintValue",
        "nanValue",
        "infValue",
        "arrayNull",
        "arrayObject",
        "arrayFunction",
        "percentType",
        "percentMissing",
    ] {
        assert_eq!(errors[key], "TypeError", "case {key}: {}", errors[key]);
    }
    runtime.shutdown();
}

#[tokio::test]
async fn url_format_rejects_component_injection() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r##"
      var u = require("url");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      var pathInjection = u.format({
        protocol: "https",
        host: "example.com",
        pathname: "/a?b",
        hash: "h"
      });
      var pathHashInjection = u.format({
        protocol: "https",
        host: "example.com",
        pathname: "/a#b"
      });
      var searchInjection = u.format({
        protocol: "https",
        host: "example.com",
        search: "?a=1#frag"
      });
      var hashInjection = u.format({
        protocol: "https",
        host: "example.com",
        hash: "#frag x?y=1"
      });
      var validPortString = u.format({ protocol: "https", hostname: "example.com", port: "8443" });
      var validPortNumber = u.format({ protocol: "https", hostname: "example.com", port: 8443 });
      var defaultPortString = u.format({ protocol: "https", hostname: "example.com", port: "443" });
      var validHost = u.format({ protocol: "https", host: "trusted.com:8443" });
      app.get("/api/url-injection", function () {
        return {
          pathInjection: pathInjection,
          pathHashInjection: pathHashInjection,
          searchInjection: searchInjection,
          hashInjection: hashInjection,
          validPortString: validPortString,
          validPortNumber: validPortNumber,
          defaultPortString: defaultPortString,
          validHost: validHost,
          errors: {
            protocolOrigin: errName(function () { u.format({ protocol: "https://evil.com", host: "trusted.com" }); }),
            protocolPath: errName(function () { u.format({ protocol: "https:evil", host: "trusted.com" }); }),
            protocolDigitStart: errName(function () { u.format({ protocol: "1https", host: "trusted.com" }); }),
            hostUserinfo: errName(function () { u.format({ protocol: "https", host: "trusted.com@evil.com" }); }),
            hostPath: errName(function () { u.format({ protocol: "https", host: "evil.com/x" }); }),
            hostBackslash: errName(function () { u.format({ protocol: "https", host: "evil.com\\x" }); }),
            hostQuery: errName(function () { u.format({ protocol: "https", host: "evil.com?x" }); }),
            hostHash: errName(function () { u.format({ protocol: "https", host: "evil.com#x" }); }),
            hostSpace: errName(function () { u.format({ protocol: "https", host: "evil .com" }); }),
            hostControl: errName(function () { u.format({ protocol: "https", host: "evil.com\t" }); }),
            hostnameUserinfo: errName(function () { u.format({ protocol: "https", hostname: "trusted.com@evil.com" }); }),
            hostnamePath: errName(function () { u.format({ protocol: "https", hostname: "evil.com/x" }); }),
            hostnameQuery: errName(function () { u.format({ protocol: "https", hostname: "evil.com?x" }); }),
            hostnameHash: errName(function () { u.format({ protocol: "https", hostname: "evil.com#x" }); }),
            hostnameWhitespace: errName(function () { u.format({ protocol: "https", hostname: "evil .com" }); }),
            hostnameColonPort: errName(function () { u.format({ protocol: "https", hostname: "evil.com:80" }); }),
            portUserinfo: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: "443@evil.com" }); }),
            portNonDigit: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: "44 3" }); }),
            portTooLargeString: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: "70000" }); }),
            portTooLargeNumber: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: 70000 }); }),
            portNegativeString: errName(function () { u.format({ protocol: "https", hostname: "example.com", port: "-1" }); })
          }
        };
      });
    "##,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/url-injection"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(body["pathInjection"], "https://example.com/a%3Fb#h");
    assert_eq!(body["pathHashInjection"], "https://example.com/a%23b");
    assert_eq!(body["searchInjection"], "https://example.com/?a=1%23frag");
    assert_eq!(body["hashInjection"], "https://example.com/#frag%20x?y=1");
    assert_eq!(body["validPortString"], "https://example.com:8443/");
    assert_eq!(body["validPortNumber"], "https://example.com:8443/");
    assert_eq!(body["defaultPortString"], "https://example.com/");
    assert_eq!(body["validHost"], "https://trusted.com:8443/");

    let errors = &body["errors"];
    for key in [
        "protocolOrigin",
        "protocolPath",
        "protocolDigitStart",
        "hostUserinfo",
        "hostPath",
        "hostBackslash",
        "hostQuery",
        "hostHash",
        "hostSpace",
        "hostControl",
        "hostnameUserinfo",
        "hostnamePath",
        "hostnameQuery",
        "hostnameHash",
        "hostnameWhitespace",
        "hostnameColonPort",
        "portUserinfo",
        "portNonDigit",
        "portTooLargeString",
        "portTooLargeNumber",
        "portNegativeString",
    ] {
        assert_eq!(errors[key], "Error", "case {key}: {}", errors[key]);
    }
    runtime.shutdown();
}
