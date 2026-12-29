mod common;

use common::*;
use tessera_js::spawn_js_runtime;

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

async fn run_source(source: String) -> serde_json::Value {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.js"), source).unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 30_000)).unwrap();
    let response = runtime
        .handle(get(runtime.as_ref(), "/api/jwt"))
        .await
        .unwrap();
    assert_eq!(
        response.status,
        http::StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&response.body)
    );
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    runtime.shutdown();
    body
}

#[tokio::test]
async fn jwt_hs_sign_verify_decode_and_claims() {
    let source = r#"
      var jwt = require("jwt");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      function errMessage(fn) {
        try { fn(); return ""; }
        catch (e) { return String(e && e.message ? e.message : e); }
      }
      var c = require("crypto");
      var secret = "jwt-hs-secret-marker";
      var loadToken = jwt.sign({ sub: "load" }, secret);
      var loadOk = jwt.verify(loadToken, secret).sub === "load";
      var token = jwt.sign(
        { sub: "u1", role: "admin" },
        secret,
        {
          expiresIn: "1h",
          notBefore: 0,
          issuer: "iss",
          audience: ["app"],
          subject: "u1",
          header: { kid: "k1" }
        }
      );
      var parts = token.split(".");
      var verified = jwt.verify(token, secret, { algorithms: ["HS256"], issuer: "iss", audience: "app" });
      var defaultVerified = jwt.verify(token, secret);
      var decoded = jwt.decode(token);
      var complete = jwt.decode(token, { complete: true });
      var forced = jwt.sign({ a: 1 }, secret, { header: { alg: "HS512", typ: "custom+jwt" } });
      var forcedComplete = jwt.decode(forced, { complete: true });
      var hs384Token = jwt.sign({ b: 2 }, secret, { algorithm: " hs384 " });
      var hs384Ok = jwt.verify(hs384Token, secret, { algorithms: "hs384" }).b === 2;
      var hs512Token = jwt.sign({ c: 3 }, secret, { algorithm: "HS512" });
      var hs512Ok = jwt.verify(hs512Token, secret, { algorithms: [" hs512 "] }).c === 3;
      var hexSecret = c.encode(secret, { inputEncoding: "utf8", outputEncoding: "hex" });
      var hexToken = jwt.sign({ h: 1 }, hexSecret, { keyEncoding: "hex" });
      var hexOk = jwt.verify(hexToken, hexSecret, { keyEncoding: "hex" }).h === 1;
      var wrongEncodingReject = errName(function () { jwt.verify(hexToken, hexSecret); });
      var multiToken = jwt.sign({ a: 1 }, secret, { expiresIn: "1h30m", notBefore: 60 });
      var multiClaims = jwt.verify(multiToken, secret, { clockToleranceSeconds: 120 });
      var numericToken = jwt.sign({ a: 1 }, secret, { expiresIn: 120 });
      var numericClaims = jwt.verify(numericToken, secret);
      var iatToken = jwt.sign({ iat: 123, exp: 9999999999 }, secret);
      var iatClaims = jwt.verify(iatToken, secret);
      var overrideToken = jwt.sign(
        { sub: "old", iss: "old-iss", aud: "old-aud", exp: 1, nbf: 1 },
        secret,
        {
          subject: "new-sub",
          issuer: "new-iss",
          audience: "new-aud",
          expiresIn: "1h",
          notBefore: 0
        }
      );
      var overrideClaims = jwt.verify(overrideToken, secret, { issuer: "new-iss", audience: "new-aud" });
      var errors = {};
      errors.expiresZero = errName(function () { jwt.sign({}, secret, { expiresIn: 0 }); });
      errors.expiresZeroString = errName(function () { jwt.sign({}, secret, { expiresIn: "0s" }); });
      errors.expiresNegative = errName(function () { jwt.sign({}, secret, { expiresIn: -5 }); });
      errors.expiresFraction = errName(function () { jwt.sign({}, secret, { expiresIn: 1.5 }); });
      errors.expiresBadSegment = errName(function () { jwt.sign({}, secret, { expiresIn: "1h30" }); });
      errors.expiresUpper = errName(function () { jwt.sign({}, secret, { expiresIn: "1H" }); });
      errors.expiresBadUnit = errName(function () { jwt.sign({}, secret, { expiresIn: "1x" }); });
      errors.notBeforeNegative = errName(function () { jwt.sign({}, secret, { notBefore: -1 }); });
      errors.expiresType = errName(function () { jwt.sign({}, secret, { expiresIn: true }); });
      errors.issuerType = errName(function () { jwt.sign({}, secret, { issuer: 1 }); });
      errors.audienceType = errName(function () { jwt.sign({}, secret, { audience: 1 }); });
      errors.audienceItemType = errName(function () { jwt.sign({}, secret, { audience: ["a", 1] }); });
      errors.headerType = errName(function () { jwt.sign({}, secret, { header: [] }); });
      errors.headerPrimitive = errName(function () { jwt.sign({}, secret, { header: "x" }); });
      errors.unknownOptionSign = errName(function () { jwt.sign({}, secret, { bogus: 1 }); });
      errors.unknownAlgorithmSign = errName(function () { jwt.sign({}, secret, { algorithm: "HS999" }); });
      errors.noneSign = errName(function () { jwt.sign({}, secret, { algorithm: "none" }); });
      errors.unknownOptionVerify = errName(function () { jwt.verify(token, secret, { bogus: 1 }); });
      errors.unknownOptionDecode = errName(function () { jwt.decode(token, { bogus: true }); });
      errors.badCompleteType = errName(function () { jwt.decode(token, { complete: "yes" }); });
      errors.algorithmListType = errName(function () { jwt.verify(token, secret, { algorithms: 1 }); });
      errors.algorithmListUnknown = errName(function () { jwt.verify(token, secret, { algorithms: ["none"] }); });
      errors.algorithmListItem = errName(function () { jwt.verify(token, secret, { algorithms: ["HS256", 1] }); });
      errors.keyTypeSign = errName(function () { jwt.sign({}, 1); });
      errors.keyTypeVerify = errName(function () { jwt.verify(token, 1); });
      errors.tokenTypeVerify = errName(function () { jwt.verify(1, secret); });
      errors.tokenTypeDecode = errName(function () { jwt.decode(1); });
      errors.algOptType = errName(function () { jwt.sign({}, secret, { algorithm: 1 }); });
      errors.keyEncodingType = errName(function () { jwt.sign({}, secret, { keyEncoding: 1 }); });
      errors.keyEncodingUnknown = errName(function () { jwt.sign({}, secret, { keyEncoding: "rot13" }); });
      var rejected512 = errName(function () { jwt.verify(token, secret, { algorithms: ["HS512"] }); });
      var rejected512Msg = errMessage(function () { jwt.verify(token, secret, { algorithms: ["HS512"] }); });
      var result = {};
      result.api = typeof jwt.sign === "function" && typeof jwt.verify === "function" && typeof jwt.decode === "function";
      result.frozen = Object.isFrozen(jwt);
      result.loadOk = loadOk;
      result.verifiedSub = verified.sub;
      result.verifiedRole = verified.role;
      result.verifiedIss = verified.iss;
      result.verifiedAudOk = Array.isArray(verified.aud) && verified.aud.length === 1 && verified.aud[0] === "app";
      result.iatIsNumber = typeof verified.iat === "number";
      result.expDelta = verified.exp - verified.iat;
      result.nbfEqualsIat = verified.nbf === verified.iat;
      result.defaultSub = defaultVerified.sub;
      result.decodedSub = decoded.sub;
      result.decodedRole = decoded.role;
      result.decodedExpMatches = decoded.exp === verified.exp;
      result.decodedNoHeader = decoded.header === undefined && decoded.signature === undefined;
      result.threeParts = parts.length === 3;
      result.noPadding = parts[0].indexOf("=") === -1 && parts[1].indexOf("=") === -1 && parts[2].indexOf("=") === -1;
      result.headerAlg = complete.header.alg;
      result.headerTyp = complete.header.typ;
      result.headerKid = complete.header.kid;
      result.completePayloadSub = complete.payload.sub;
      result.signatureMatches = complete.signature === parts[2];
      result.forcedAlg = forcedComplete.header.alg;
      result.forcedTyp = forcedComplete.header.typ;
      result.hs384Ok = hs384Ok;
      result.hs512Ok = hs512Ok;
      result.hexOk = hexOk;
      result.wrongEncodingReject = wrongEncodingReject;
      result.multiExpDelta = multiClaims.exp - multiClaims.iat;
      result.multiNbfDelta = multiClaims.nbf - multiClaims.iat;
      result.numericExpDelta = numericClaims.exp - numericClaims.iat;
      result.iatPreserved = iatClaims.iat === 123 && iatClaims.exp === 9999999999;
      result.overrideOk = overrideClaims.sub === "new-sub"
        && overrideClaims.iss === "new-iss"
        && overrideClaims.aud === "new-aud"
        && overrideClaims.exp - overrideClaims.iat === 3600
        && overrideClaims.nbf === overrideClaims.iat;
      result.rejected512 = rejected512;
      result.rejected512Safe = rejected512Msg.length > 0 && rejected512Msg.indexOf(token) === -1 && rejected512Msg.indexOf(secret) === -1;
      result.errors = errors;
      app.get("/api/jwt", function () { return result; });
    "#;
    let body = run_source(source.to_string()).await;

    assert_eq!(body["api"], true);
    assert_eq!(body["frozen"], true);
    assert_eq!(body["loadOk"], true);
    assert_eq!(body["verifiedSub"], "u1");
    assert_eq!(body["verifiedRole"], "admin");
    assert_eq!(body["verifiedIss"], "iss");
    assert_eq!(body["verifiedAudOk"], true);
    assert_eq!(body["iatIsNumber"], true);
    assert_eq!(body["expDelta"], 3600);
    assert_eq!(body["nbfEqualsIat"], true);
    assert_eq!(body["defaultSub"], "u1");
    assert_eq!(body["decodedSub"], "u1");
    assert_eq!(body["decodedRole"], "admin");
    assert_eq!(body["decodedExpMatches"], true);
    assert_eq!(body["decodedNoHeader"], true);
    assert_eq!(body["threeParts"], true);
    assert_eq!(body["noPadding"], true);
    assert_eq!(body["headerAlg"], "HS256");
    assert_eq!(body["headerTyp"], "JWT");
    assert_eq!(body["headerKid"], "k1");
    assert_eq!(body["completePayloadSub"], "u1");
    assert_eq!(body["signatureMatches"], true);
    assert_eq!(body["forcedAlg"], "HS256");
    assert_eq!(body["forcedTyp"], "custom+jwt");
    assert_eq!(body["hs384Ok"], true);
    assert_eq!(body["hs512Ok"], true);
    assert_eq!(body["hexOk"], true);
    assert_eq!(body["wrongEncodingReject"], "Error");
    assert_eq!(body["multiExpDelta"], 5400);
    assert_eq!(body["multiNbfDelta"], 60);
    assert_eq!(body["numericExpDelta"], 120);
    assert_eq!(body["iatPreserved"], true);
    assert_eq!(body["overrideOk"], true);
    assert_eq!(body["rejected512"], "Error");
    assert_eq!(body["rejected512Safe"], true);

    let errors = &body["errors"];
    for key in [
        "expiresZero",
        "expiresZeroString",
        "expiresNegative",
        "expiresFraction",
        "expiresBadSegment",
        "expiresUpper",
        "expiresBadUnit",
        "notBeforeNegative",
        "expiresType",
        "issuerType",
        "audienceType",
        "audienceItemType",
        "headerType",
        "headerPrimitive",
        "unknownOptionSign",
        "unknownAlgorithmSign",
        "noneSign",
        "unknownOptionVerify",
        "unknownOptionDecode",
        "badCompleteType",
        "algorithmListType",
        "algorithmListUnknown",
        "algorithmListItem",
        "keyTypeSign",
        "keyTypeVerify",
        "tokenTypeVerify",
        "tokenTypeDecode",
        "algOptType",
        "keyEncodingType",
        "keyEncodingUnknown",
    ] {
        assert_eq!(errors[key], "TypeError", "case {key}: {}", errors[key]);
    }
}

#[tokio::test]
async fn jwt_rs_es_algorithms_and_time_validation() {
    let rsa = rsa_keypair();
    let es256 = ec_keypair("ES256");
    let es384 = ec_keypair("ES384");
    let es512 = ec_keypair("ES512");
    let source = r#"
      var jwt = require("jwt");
      var c = require("crypto");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      function errMessage(fn) {
        try { fn(); return ""; }
        catch (e) { return String(e && e.message ? e.message : e); }
      }
      function flipLastSignatureByte(token) {
        var parts = token.split(".");
        var hexText = c.decode(parts[2], { inputEncoding: "base64url", outputEncoding: "hex" });
        var last = hexText.slice(hexText.length - 2);
        var replacement = last === "00" ? "01" : "00";
        var signature = c.encode(hexText.slice(0, hexText.length - 2) + replacement, { inputEncoding: "hex", outputEncoding: "base64url" });
        return parts[0] + "." + parts[1] + "." + signature;
      }
      var rsaPriv = __RSA_PRIV__;
      var rsaPub = __RSA_PUB__;
      var es256Priv = __ES256_PRIV__;
      var es256Pub = __ES256_PUB__;
      var es384Priv = __ES384_PRIV__;
      var es384Pub = __ES384_PUB__;
      var es512Priv = __ES512_PRIV__;
      var es512Pub = __ES512_PUB__;
      var timeSecret = "jwt-time-secret-marker";
      var ok = {};
      function roundtrip(alg, priv, pub) {
        var token = jwt.sign({ sub: "u1", role: alg }, priv, { algorithm: alg });
        var complete = jwt.decode(token, { complete: true });
        var claims = jwt.verify(token, pub, { algorithms: [alg] });
        ok[alg] = complete.header.alg === alg && claims.sub === "u1" && claims.role === alg;
        return token;
      }
      var rs256Token = roundtrip("RS256", rsaPriv, rsaPub);
      roundtrip("RS384", rsaPriv, rsaPub);
      roundtrip("RS512", rsaPriv, rsaPub);
      var es256Token = roundtrip("ES256", es256Priv, es256Pub);
      roundtrip("ES384", es384Priv, es384Pub);
      roundtrip("ES512", es512Priv, es512Pub);
      var esWrongCurveVerify = errName(function () { jwt.verify(es256Token, es384Pub, { algorithms: ["ES256"] }); });
      var esWrongCurveVerifyMsg = errMessage(function () { jwt.verify(es256Token, es384Pub, { algorithms: ["ES256"] }); });
      var esWrongCurveSign = errName(function () { jwt.sign({ sub: "u1" }, es384Priv, { algorithm: "ES256" }); });
      var rsaDefaultAlgReject = errName(function () { jwt.verify(rs256Token, rsaPub); });
      var tamperedRs = errName(function () { jwt.verify(flipLastSignatureByte(rs256Token), rsaPub, { algorithms: ["RS256"] }); });
      var tamperedRsMsg = errMessage(function () { jwt.verify(flipLastSignatureByte(rs256Token), rsaPub, { algorithms: ["RS256"] }); });
      var tamperedEs = errName(function () { jwt.verify(flipLastSignatureByte(es256Token), es256Pub, { algorithms: ["ES256"] }); });
      var tamperedEsMsg = errMessage(function () { jwt.verify(flipLastSignatureByte(es256Token), es256Pub, { algorithms: ["ES256"] }); });
      var now = Math.floor(Date.now() / 1000);
      var expiredToken = jwt.sign({ sub: "u2", iat: now, exp: now - 30 }, timeSecret);
      var expiredReject = errName(function () { jwt.verify(expiredToken, timeSecret); });
      var expiredMsg = errMessage(function () { jwt.verify(expiredToken, timeSecret); });
      var expiredToleranceOk = jwt.verify(expiredToken, timeSecret, { clockToleranceSeconds: 60 }).sub === "u2";
      var expiredToleranceSmall = errName(function () { jwt.verify(expiredToken, timeSecret, { clockToleranceSeconds: 10 }); });
      var futureToken = jwt.sign({ sub: "u3", iat: now, nbf: now + 60 }, timeSecret);
      var nbfReject = errName(function () { jwt.verify(futureToken, timeSecret); });
      var nbfMsg = errMessage(function () { jwt.verify(futureToken, timeSecret); });
      var nbfToleranceOk = jwt.verify(futureToken, timeSecret, { clockToleranceSeconds: 120 }).sub === "u3";
      var nbfToleranceSmall = errName(function () { jwt.verify(futureToken, timeSecret, { clockToleranceSeconds: 10 }); });
      var claimToken = jwt.sign({ sub: "u4" }, timeSecret, { issuer: "iss-a", audience: ["app", "web"] });
      var audStringOk = jwt.verify(claimToken, timeSecret, { issuer: "iss-a", audience: "web" }).sub === "u4";
      var audArrayOk = jwt.verify(claimToken, timeSecret, { issuer: "iss-a", audience: ["other", "app"] }).sub === "u4";
      var singleAudToken = jwt.sign({ sub: "u5" }, timeSecret, { audience: "app" });
      var singleAudOk = jwt.verify(singleAudToken, timeSecret, { audience: ["other", "app"] }).sub === "u5";
      var issuerMismatch = errName(function () { jwt.verify(claimToken, timeSecret, { issuer: "iss-b" }); });
      var issuerMsg = errMessage(function () { jwt.verify(claimToken, timeSecret, { issuer: "iss-b" }); });
      var audienceMismatch = errName(function () { jwt.verify(claimToken, timeSecret, { audience: "other" }); });
      var audienceMsg = errMessage(function () { jwt.verify(claimToken, timeSecret, { audience: "other" }); });
      var noAudToken = jwt.sign({ sub: "u6" }, timeSecret);
      var audienceMissing = errName(function () { jwt.verify(noAudToken, timeSecret, { audience: "app" }); });
      var stringExpToken = jwt.sign({ sub: "u7", exp: "123456" }, timeSecret);
      var nullExpToken = jwt.sign({ sub: "u7", exp: null }, timeSecret);
      var arrayExpToken = jwt.sign({ sub: "u7", exp: [1] }, timeSecret);
      var trueNbfToken = jwt.sign({ sub: "u7", nbf: true }, timeSecret);
      var stringExpReject = errName(function () { jwt.verify(stringExpToken, timeSecret); });
      var stringExpMsg = errMessage(function () { jwt.verify(stringExpToken, timeSecret); });
      var nullExpReject = errName(function () { jwt.verify(nullExpToken, timeSecret); });
      var arrayExpReject = errName(function () { jwt.verify(arrayExpToken, timeSecret); });
      var trueNbfReject = errName(function () { jwt.verify(trueNbfToken, timeSecret); });
      var malformedPub = "-----BEGIN PUBLIC KEY-----\nU0VDUkVUX01BUktFUg==\n-----END PUBLIC KEY-----\n";
      var malformedKeyReject = errName(function () { jwt.verify(rs256Token, malformedPub, { algorithms: ["RS256"] }); });
      var malformedKeyMsg = errMessage(function () { jwt.verify(rs256Token, malformedPub, { algorithms: ["RS256"] }); });
      var malformedEcReject = errName(function () { jwt.verify(es256Token, malformedPub, { algorithms: ["ES256"] }); });
      var malformedEcMsg = errMessage(function () { jwt.verify(es256Token, malformedPub, { algorithms: ["ES256"] }); });
      var clockToleranceType = errName(function () { jwt.verify(claimToken, timeSecret, { clockToleranceSeconds: "10" }); });
      var clockToleranceNegative = errName(function () { jwt.verify(claimToken, timeSecret, { clockToleranceSeconds: -1 }); });
      var clockToleranceFraction = errName(function () { jwt.verify(claimToken, timeSecret, { clockToleranceSeconds: 1.5 }); });
      var issuerOptType = errName(function () { jwt.verify(claimToken, timeSecret, { issuer: 1 }); });
      var audienceOptType = errName(function () { jwt.verify(claimToken, timeSecret, { audience: [1] }); });
      var safeMessages = [
        expiredMsg, nbfMsg, stringExpMsg, issuerMsg, audienceMsg,
        tamperedRsMsg, tamperedEsMsg, malformedKeyMsg, malformedEcMsg, esWrongCurveVerifyMsg
      ];
      var leaks = safeMessages.filter(function (message) {
        return message.indexOf(timeSecret) !== -1
          || message.indexOf(rsaPriv) !== -1
          || message.indexOf(rsaPub) !== -1
          || message.indexOf(es256Priv) !== -1
          || message.indexOf(es256Pub) !== -1
          || message.indexOf(rs256Token) !== -1
          || message.indexOf(es256Token) !== -1
          || message.indexOf("-----BEGIN") !== -1
          || message.indexOf("SECRET_MARKER") !== -1
          || message.indexOf("U0VDUkVU") !== -1;
      });
      var result = {};
      result.ok = ok;
      result.esWrongCurveVerify = esWrongCurveVerify;
      result.esWrongCurveSign = esWrongCurveSign;
      result.rsaDefaultAlgReject = rsaDefaultAlgReject;
      result.tamperedRs = tamperedRs;
      result.tamperedRsMsg = tamperedRsMsg;
      result.tamperedEs = tamperedEs;
      result.tamperedEsMsg = tamperedEsMsg;
      result.expiredReject = expiredReject;
      result.expiredToleranceOk = expiredToleranceOk;
      result.expiredToleranceSmall = expiredToleranceSmall;
      result.nbfReject = nbfReject;
      result.nbfToleranceOk = nbfToleranceOk;
      result.nbfToleranceSmall = nbfToleranceSmall;
      result.audStringOk = audStringOk;
      result.audArrayOk = audArrayOk;
      result.singleAudOk = singleAudOk;
      result.issuerMismatch = issuerMismatch;
      result.audienceMismatch = audienceMismatch;
      result.audienceMissing = audienceMissing;
      result.stringExpReject = stringExpReject;
      result.nullExpReject = nullExpReject;
      result.arrayExpReject = arrayExpReject;
      result.trueNbfReject = trueNbfReject;
      result.malformedKeyReject = malformedKeyReject;
      result.malformedEcReject = malformedEcReject;
      result.clockToleranceType = clockToleranceType;
      result.clockToleranceNegative = clockToleranceNegative;
      result.clockToleranceFraction = clockToleranceFraction;
      result.issuerOptType = issuerOptType;
      result.audienceOptType = audienceOptType;
      result.leaks = leaks;
      app.get("/api/jwt", function () { return result; });
    "#
    .replace("__RSA_PRIV__", &js_string(&rsa.private_pem))
    .replace("__RSA_PUB__", &js_string(&rsa.public_pem))
    .replace("__ES256_PRIV__", &js_string(&es256.private_pem))
    .replace("__ES256_PUB__", &js_string(&es256.public_pem))
    .replace("__ES384_PRIV__", &js_string(&es384.private_pem))
    .replace("__ES384_PUB__", &js_string(&es384.public_pem))
    .replace("__ES512_PRIV__", &js_string(&es512.private_pem))
    .replace("__ES512_PUB__", &js_string(&es512.public_pem));
    let body = run_source(source).await;

    for alg in ["RS256", "RS384", "RS512", "ES256", "ES384", "ES512"] {
        assert_eq!(
            body["ok"][alg], true,
            "roundtrip {alg}: {}",
            body["ok"][alg]
        );
    }
    for key in [
        "esWrongCurveVerify",
        "esWrongCurveSign",
        "rsaDefaultAlgReject",
        "tamperedRs",
        "tamperedEs",
        "expiredReject",
        "expiredToleranceSmall",
        "nbfReject",
        "nbfToleranceSmall",
        "issuerMismatch",
        "audienceMismatch",
        "audienceMissing",
        "stringExpReject",
        "nullExpReject",
        "arrayExpReject",
        "trueNbfReject",
        "malformedKeyReject",
        "malformedEcReject",
    ] {
        assert_eq!(body[key], "Error", "case {key}: {}", body[key]);
    }
    assert_eq!(body["tamperedRsMsg"], "JWT signature invalid");
    assert_eq!(body["tamperedEsMsg"], "JWT signature invalid");
    for key in [
        "expiredToleranceOk",
        "nbfToleranceOk",
        "audStringOk",
        "audArrayOk",
        "singleAudOk",
    ] {
        assert_eq!(body[key], true, "case {key}: {}", body[key]);
    }
    for key in [
        "clockToleranceType",
        "clockToleranceNegative",
        "clockToleranceFraction",
        "issuerOptType",
        "audienceOptType",
    ] {
        assert_eq!(body[key], "TypeError", "case {key}: {}", body[key]);
    }
    assert_eq!(
        body["leaks"].as_array().unwrap().len(),
        0,
        "leaks: {}",
        body["leaks"]
    );
}

#[tokio::test]
async fn jwt_rejects_algorithm_confusion_none_and_malformed() {
    let rsa = rsa_keypair();
    let es256 = ec_keypair("ES256");
    let source = r#"
      var jwt = require("jwt");
      var c = require("crypto");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      function errMessage(fn) {
        try { fn(); return ""; }
        catch (e) { return String(e && e.message ? e.message : e); }
      }
      function b64u(text) {
        return c.encode(text, { inputEncoding: "utf8", outputEncoding: "base64url" });
      }
      function makeToken(header, payload, signature) {
        var h = typeof header === "string" ? header : JSON.stringify(header);
        var p = typeof payload === "string" ? payload : JSON.stringify(payload);
        var sig = signature === undefined ? "AA" : signature;
        return b64u(h) + "." + b64u(p) + "." + sig;
      }
      var secret = "jwt-confusion-secret-marker";
      var rsaPriv = __RSA_PRIV__;
      var rsaPub = __RSA_PUB__;
      var es256Priv = __ES256_PRIV__;
      var es256Pub = __ES256_PUB__;
      var hsToken = jwt.sign({ sub: "u1" }, secret);
      var rsToken = jwt.sign({ sub: "u2" }, rsaPriv, { algorithm: "RS256" });
      var noneToken = makeToken({ alg: "none", typ: "JWT" }, { sub: "u3" }, "AA");
      var lowerAlgToken = makeToken({ alg: "hs256", typ: "JWT" }, { sub: "u4" }, "AA");
      var unsupportedAlgToken = makeToken({ alg: "HS1024", typ: "JWT" }, { sub: "u5" }, "AA");
      var missingAlgToken = makeToken({ typ: "JWT" }, { sub: "u6" }, "AA");
      var nonStringAlgToken = makeToken({ alg: 123 }, { sub: "u7" }, "AA");
      var noneReject = errName(function () { jwt.verify(noneToken, secret); });
      var noneMsg = errMessage(function () { jwt.verify(noneToken, secret); });
      var lowerAlgReject = errName(function () { jwt.verify(lowerAlgToken, secret); });
      var unsupportedAlgReject = errName(function () { jwt.verify(unsupportedAlgToken, secret); });
      var missingAlgReject = errName(function () { jwt.verify(missingAlgToken, secret); });
      var nonStringAlgReject = errName(function () { jwt.verify(nonStringAlgToken, secret); });
      var noneDecode = jwt.decode(noneToken);
      var unknownToken = makeToken({ alg: "XX999", typ: "JWT", kid: "k9" }, { sub: "u9" }, "AAAA");
      var unknownDecoded = jwt.decode(unknownToken);
      var unknownComplete = jwt.decode(unknownToken, { complete: true });
      var pemAsHsKey = errName(function () { jwt.verify(hsToken, rsaPub, { algorithms: ["HS256"] }); });
      var pemAsHsKeyMsg = errMessage(function () { jwt.verify(hsToken, rsaPub, { algorithms: ["HS256"] }); });
      var emptyKeySign = errName(function () { jwt.sign({ sub: "u1" }, ""); });
      var pemKeySign = errName(function () { jwt.sign({ sub: "u1" }, rsaPub); });
      var pemKeySignMsg = errMessage(function () { jwt.sign({ sub: "u1" }, rsaPub); });
      var hexPem = c.encode("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n", { inputEncoding: "utf8", outputEncoding: "hex" });
      var hexPemSign = errName(function () { jwt.sign({ sub: "u1" }, hexPem, { keyEncoding: "hex" }); });
      var rsDefaultAlgConfusion = errName(function () { jwt.verify(rsToken, rsaPub, { algorithms: ["HS256"] }); });
      var hsAsRsConfusion = errName(function () { jwt.verify(hsToken, rsaPub, { algorithms: ["RS256"] }); });
      var rsWithHsSecret = errName(function () { jwt.verify(rsToken, secret, { algorithms: ["RS256"] }); });
      var rsKeyEncSign = errName(function () { jwt.sign({ sub: "u2" }, rsaPriv, { algorithm: "RS256", keyEncoding: "utf8" }); });
      var rsKeyEncSignBase64 = errName(function () { jwt.sign({ sub: "u2" }, rsaPriv, { algorithm: "RS256", keyEncoding: "base64" }); });
      var rsKeyEncVerify = errName(function () { jwt.verify(rsToken, rsaPub, { algorithms: ["RS256"], keyEncoding: "utf8" }); });
      var esToken = jwt.sign({ sub: "u3" }, es256Priv, { algorithm: "ES256" });
      var esKeyEncSign = errName(function () { jwt.sign({ sub: "u3" }, es256Priv, { algorithm: "ES256", keyEncoding: "utf8" }); });
      var esKeyEncVerify = errName(function () { jwt.verify(esToken, es256Pub, { algorithms: ["ES256"], keyEncoding: "utf8" }); });
      var malformedTokens = [
        "abc",
        "aaaa.bbbb",
        "aaaa.bbbb.cccc.dddd",
        ".bbbb.cccc",
        "aaaa..cccc",
        "aaaa.bbbb.",
        "!!!.bbbb.cccc",
        b64u("{}") + "=.bbbb.cccc",
        " " + b64u("{}") + ".bbbb.cccc",
        b64u("{}") + " ." + b64u("{}") + ".AA",
        makeToken("[1,2]", { a: 1 }),
        makeToken({ alg: "HS256" }, [1, 2]),
        makeToken("not json", { a: 1 }),
        makeToken({ alg: "HS256" }, "not json"),
        makeToken({ alg: "HS256" }, { a: 1 }, "not-base64!"),
        makeToken({ alg: "HS256" }, { a: 1 }, "AA=="),
        makeToken("{", { a: 1 }),
        makeToken({ alg: "HS256" }, "{\"a\":1} trailing")
      ];
      var malformedVerify = malformedTokens.map(function (t) { return errName(function () { jwt.verify(t, secret); }); });
      var malformedDecode = malformedTokens.map(function (t) { return errName(function () { jwt.decode(t); }); });
      var malformedMessages = malformedTokens.map(function (t) { return errMessage(function () { jwt.decode(t); }); });
      var longTokenMarker = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1MSJ9.bad-token-marker";
      var malformedLeaks = malformedMessages.filter(function (message) {
        return message.indexOf(secret) !== -1
          || message.indexOf(rsaPub) !== -1
          || message.indexOf("-----BEGIN") !== -1
          || message.indexOf(longTokenMarker) !== -1;
      });
      var arrayPayload = errName(function () { jwt.sign([1, 2], secret); });
      var nullPayload = errName(function () { jwt.sign(null, secret); });
      var stringPayload = errName(function () { jwt.sign("text", secret); });
      var numberPayload = errName(function () { jwt.sign(42, secret); });
      var undefinedPayload = errName(function () { jwt.sign(undefined, secret); });
      var cyclic = {};
      cyclic.self = cyclic;
      var cyclicPayload = errName(function () { jwt.sign(cyclic, secret); });
      var bigintPayload = errName(function () { jwt.sign({ n: 1n }, secret); });
      var toJsonArrayPayload = errName(function () { jwt.sign({ toJSON: function () { return [1, 2]; } }, secret); });
      var toJsonToken = jwt.sign({ a: 1, toJSON: function () { return { b: 2 }; } }, secret);
      var toJsonClaims = jwt.verify(toJsonToken, secret);
      var undefinedFieldToken = jwt.sign({ a: 1, b: undefined, c: function () {} }, secret);
      var undefinedFieldClaims = jwt.verify(undefinedFieldToken, secret);
      var result = {};
      result.noneReject = noneReject;
      result.noneDecodeSub = noneDecode.sub;
      result.lowerAlgReject = lowerAlgReject;
      result.unsupportedAlgReject = unsupportedAlgReject;
      result.missingAlgReject = missingAlgReject;
      result.nonStringAlgReject = nonStringAlgReject;
      result.unknownDecodeSub = unknownDecoded.sub;
      result.unknownCompleteAlg = unknownComplete.header.alg;
      result.unknownCompleteKid = unknownComplete.header.kid;
      result.unknownCompleteSignature = unknownComplete.signature;
      result.pemAsHsKey = pemAsHsKey;
      result.emptyKeySign = emptyKeySign;
      result.pemKeySign = pemKeySign;
      result.hexPemSign = hexPemSign;
      result.rsDefaultAlgConfusion = rsDefaultAlgConfusion;
      result.hsAsRsConfusion = hsAsRsConfusion;
      result.rsWithHsSecret = rsWithHsSecret;
      result.rsKeyEncSign = rsKeyEncSign;
      result.rsKeyEncSignBase64 = rsKeyEncSignBase64;
      result.rsKeyEncVerify = rsKeyEncVerify;
      result.esKeyEncSign = esKeyEncSign;
      result.esKeyEncVerify = esKeyEncVerify;
      result.malformedVerify = malformedVerify;
      result.malformedDecode = malformedDecode;
      result.malformedLeaks = malformedLeaks;
      result.arrayPayload = arrayPayload;
      result.nullPayload = nullPayload;
      result.stringPayload = stringPayload;
      result.numberPayload = numberPayload;
      result.undefinedPayload = undefinedPayload;
      result.cyclicPayload = cyclicPayload;
      result.bigintPayload = bigintPayload;
      result.toJsonArrayPayload = toJsonArrayPayload;
      result.toJsonOk = toJsonClaims.b === 2 && toJsonClaims.a === undefined && typeof toJsonClaims.iat === "number";
      result.undefinedFieldOk = undefinedFieldClaims.a === 1 && undefinedFieldClaims.b === undefined && undefinedFieldClaims.c === undefined;
      result.safe = noneMsg.length > 0 && noneMsg.indexOf(noneToken) === -1
        && pemAsHsKeyMsg.indexOf(rsaPub) === -1 && pemAsHsKeyMsg.indexOf("-----BEGIN") === -1 && pemAsHsKeyMsg.indexOf("SECRET_MARKER") === -1 && pemAsHsKeyMsg.indexOf("U0VDUkVU") === -1
        && pemKeySignMsg.indexOf(rsaPub) === -1 && pemKeySignMsg.indexOf("-----BEGIN") === -1
        && malformedLeaks.length === 0;
      app.get("/api/jwt", function () { return result; });
    "#
    .replace("__RSA_PRIV__", &js_string(&rsa.private_pem))
    .replace("__RSA_PUB__", &js_string(&rsa.public_pem))
    .replace("__ES256_PRIV__", &js_string(&es256.private_pem))
    .replace("__ES256_PUB__", &js_string(&es256.public_pem));
    let body = run_source(source).await;

    for key in [
        "noneReject",
        "lowerAlgReject",
        "unsupportedAlgReject",
        "missingAlgReject",
        "nonStringAlgReject",
        "pemAsHsKey",
        "emptyKeySign",
        "pemKeySign",
        "hexPemSign",
        "rsDefaultAlgConfusion",
        "hsAsRsConfusion",
        "rsWithHsSecret",
    ] {
        assert_eq!(body[key], "Error", "case {key}: {}", body[key]);
    }
    for key in [
        "rsKeyEncSign",
        "rsKeyEncSignBase64",
        "rsKeyEncVerify",
        "esKeyEncSign",
        "esKeyEncVerify",
        "arrayPayload",
        "nullPayload",
        "stringPayload",
        "numberPayload",
        "undefinedPayload",
        "cyclicPayload",
        "bigintPayload",
        "toJsonArrayPayload",
    ] {
        assert_eq!(body[key], "TypeError", "case {key}: {}", body[key]);
    }
    assert_eq!(body["noneDecodeSub"], "u3");
    assert_eq!(body["unknownDecodeSub"], "u9");
    assert_eq!(body["unknownCompleteAlg"], "XX999");
    assert_eq!(body["unknownCompleteKid"], "k9");
    assert_eq!(body["unknownCompleteSignature"], "AAAA");
    for array_key in ["malformedVerify", "malformedDecode"] {
        let values = body[array_key].as_array().unwrap();
        assert_eq!(values.len(), 18, "malformed {array_key} count");
        for (index, value) in values.iter().enumerate() {
            assert_eq!(*value, "Error", "malformed {array_key}[{index}]: {value}");
        }
    }
    assert_eq!(body["malformedLeaks"].as_array().unwrap().len(), 0);
    assert_eq!(body["toJsonOk"], true);
    assert_eq!(body["undefinedFieldOk"], true);
    assert_eq!(body["safe"], true);
}
