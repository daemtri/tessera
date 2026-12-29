mod common;

use common::*;
use tessera_js::spawn_js_runtime;

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap()
}

#[tokio::test]
async fn crypto_rsa_sign_verify_algorithms_and_key_formats() {
    let dir = tempfile::tempdir().unwrap();
    let rsa = rsa_keypair();
    let rsa_pkcs1_priv = rsa_pkcs1_private_pem();
    let rsa_pkcs1_pub = rsa_pkcs1_public_pem();
    let rsa_cert = rsa_cert_pem();
    let ec = ec_keypair("ES256");

    let source = r#"
      var c = require("crypto");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      function errMessage(fn) {
        try { fn(); return ""; }
        catch (e) { return String(e && e.message ? e.message : e); }
      }
      function flipLastByte(b64) {
        var hexText = c.decode(b64, { inputEncoding: "base64", outputEncoding: "hex" });
        var pos = hexText.length - 2;
        var last = hexText.slice(pos);
        var replacement = last === "00" ? "01" : "00";
        return c.encode(hexText.slice(0, pos) + replacement, { inputEncoding: "hex", outputEncoding: "base64" });
      }
      var rsaPriv = __RSA_PRIV__;
      var rsaPrivPkcs1 = __RSA_PRIV_PKCS1__;
      var rsaPub = __RSA_PUB_PKIX__;
      var rsaPubPkcs1 = __RSA_PUB_PKCS1__;
      var rsaCert = __RSA_CERT__;
      var ecPriv = __EC_PRIV__;
      var ecPub = __EC_PUB__;
      var malformedKey = "-----BEGIN PRIVATE KEY-----\nU0VDUkVUX01BUktFUg==\n-----END PRIVATE KEY-----\n";
      var malformedPub = "-----BEGIN PUBLIC KEY-----\nU0VDUkVUX01BUktFUg==\n-----END PUBLIC KEY-----\n";
      var truncatedPem = "-----BEGIN PRIVATE KEY-----\nU0VDUkVUX01BUktFUg==";
      var encryptedKey = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nU0VDUkVUX01BUktFUg==\n-----END ENCRYPTED PRIVATE KEY-----\n";
      var data = "payload-for-rsa";
      var defaultSig = c.rsa.sign({ privateKeyPem: rsaPriv, data: data });
      var defaultOk = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: defaultSig });
      var sig256 = c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: "RSA-SHA256" });
      var sig384 = c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: "RSA-SHA384" });
      var sig512 = c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: "RSA-SHA512" });
      var sig384Norm = c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: "  rsa-sha384 " });
      var ok256 = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig256, algorithm: "RSA-SHA256" });
      var ok384 = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig384, algorithm: "RSA-SHA384" });
      var ok512 = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig512, algorithm: "RSA-SHA512" });
      var ok384Norm = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig384Norm, algorithm: "rsa-sha384" });
      var tamperedData256 = c.rsa.verify({ publicKeyPem: rsaPub, data: data + "!", signature: sig256 });
      var tamperedData384 = c.rsa.verify({ publicKeyPem: rsaPub, data: data + "!", signature: sig384, algorithm: "RSA-SHA384" });
      var tamperedSig512 = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: flipLastByte(sig512), algorithm: "RSA-SHA512" });
      var tamperedSig256 = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: flipLastByte(sig256) });
      var shortSig = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: c.encode("00", { inputEncoding: "hex", outputEncoding: "base64" }) });
      var crossAlg = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig256, algorithm: "RSA-SHA384" });
      var sigPkcs1Priv = c.rsa.sign({ privateKeyPem: rsaPrivPkcs1, data: data, algorithm: "RSA-SHA384" });
      var okPkcs1Priv = c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sigPkcs1Priv, algorithm: "RSA-SHA384" });
      var okPkcs1Pub = c.rsa.verify({ publicKeyPem: rsaPubPkcs1, data: data, signature: sig384, algorithm: "RSA-SHA384" });
      var okCertPub = c.rsa.verify({ publicKeyPem: rsaCert, data: data, signature: sig384, algorithm: "RSA-SHA384" });
      var hexSig = c.rsa.sign({ privateKeyPem: rsaPriv, data: "616263", dataEncoding: "hex", outputEncoding: "hex", algorithm: "RSA-SHA512" });
      var hexOk = c.rsa.verify({ publicKeyPem: rsaPub, data: "616263", dataEncoding: "hex", signature: hexSig, signatureEncoding: "hex", algorithm: "RSA-SHA512" });
      var b64urlSig = c.rsa.sign({ privateKeyPem: rsaPriv, data: "abc", outputEncoding: "base64url" });
      var b64urlOk = c.rsa.verify({ publicKeyPem: rsaPub, data: "abc", signature: b64urlSig, signatureEncoding: "base64url" });

      var errors = {};
      errors.missingKey = errName(function () { c.rsa.sign({ data: data }); });
      errors.missingData = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv }); });
      errors.keyType = errName(function () { c.rsa.sign({ privateKeyPem: 1, data: data }); });
      errors.dataType = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: 1 }); });
      errors.unknownOption = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: data, bogus: 1 }); });
      errors.badEncoding = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: data, outputEncoding: "rot13" }); });
      errors.algType = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: 1 }); });
      errors.rsaSha1 = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: "RSA-SHA1" }); });
      errors.rsaSha1Msg = errMessage(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: data, algorithm: "RSA-SHA1" }); });
      errors.algUnknown = errName(function () { c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig256, algorithm: "RS256" }); });
      errors.verifyMissingPub = errName(function () { c.rsa.verify({ data: data, signature: sig256 }); });
      errors.verifyMissingSig = errName(function () { c.rsa.verify({ publicKeyPem: rsaPub, data: data }); });
      errors.verifyPubType = errName(function () { c.rsa.verify({ publicKeyPem: 1, data: data, signature: sig256 }); });
      errors.verifySigType = errName(function () { c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: 1 }); });
      errors.verifyAlgType = errName(function () { c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig256, algorithm: 1 }); });
      errors.verifyUnknown = errName(function () { c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: sig256, extra: 1 }); });
      errors.malformedPem = errName(function () { c.rsa.sign({ privateKeyPem: malformedKey, data: data }); });
      errors.malformedPemMsg = errMessage(function () { c.rsa.sign({ privateKeyPem: malformedKey, data: data }); });
      errors.malformedPub = errName(function () { c.rsa.verify({ publicKeyPem: malformedPub, data: data, signature: sig256 }); });
      errors.malformedPubMsg = errMessage(function () { c.rsa.verify({ publicKeyPem: malformedPub, data: data, signature: sig256 }); });
      errors.truncatedPem = errName(function () { c.rsa.sign({ privateKeyPem: truncatedPem, data: data }); });
      errors.truncatedPemMsg = errMessage(function () { c.rsa.sign({ privateKeyPem: truncatedPem, data: data }); });
      errors.wrongKeyTypeSign = errName(function () { c.rsa.sign({ privateKeyPem: ecPriv, data: data }); });
      errors.wrongKeyTypeVerify = errName(function () { c.rsa.verify({ publicKeyPem: ecPub, data: data, signature: sig256 }); });
      errors.wrongKeyTypeMsg = errMessage(function () { c.rsa.verify({ publicKeyPem: ecPub, data: data, signature: sig256 }); });
      errors.encryptedKey = errName(function () { c.rsa.sign({ privateKeyPem: encryptedKey, data: data }); });
      errors.encryptedKeyMsg = errMessage(function () { c.rsa.sign({ privateKeyPem: encryptedKey, data: data }); });
      errors.badSignatureBase64 = errName(function () { c.rsa.verify({ publicKeyPem: rsaPub, data: data, signature: "!!!" }); });
      errors.badDataEncoding = errName(function () { c.rsa.sign({ privateKeyPem: rsaPriv, data: "zz", dataEncoding: "hex" }); });

      var result = {};
      result.api = typeof c.rsa.sign === "function" && typeof c.rsa.verify === "function";
      result.frozen = Object.isFrozen(c.rsa);
      result.defaultOk = defaultOk;
      result.defaultMatches256 = defaultSig === sig256;
      result.ok256 = ok256;
      result.ok384 = ok384;
      result.ok512 = ok512;
      result.ok384Norm = ok384Norm;
      result.sig384NormMatches = sig384Norm === sig384;
      result.sigsDiffer = sig256 !== sig384 && sig384 !== sig512 && sig256 !== sig512;
      result.tamperedData256 = tamperedData256;
      result.tamperedData384 = tamperedData384;
      result.tamperedSig256 = tamperedSig256;
      result.tamperedSig512 = tamperedSig512;
      result.shortSig = shortSig;
      result.crossAlg = crossAlg;
      result.okPkcs1Priv = okPkcs1Priv;
      result.pkcs1MatchesPkcs8 = sigPkcs1Priv === sig384;
      result.okPkcs1Pub = okPkcs1Pub;
      result.okCertPub = okCertPub;
      result.hexOk = hexOk;
      result.b64urlOk = b64urlOk;
      result.errors = errors;
      app.get("/api/rsa", function () { return result; });
    "#
    .replace("__RSA_PRIV__", &js_string(&rsa.private_pem))
    .replace("__RSA_PRIV_PKCS1__", &js_string(&rsa_pkcs1_priv))
    .replace("__RSA_PUB_PKIX__", &js_string(&rsa.public_pem))
    .replace("__RSA_PUB_PKCS1__", &js_string(&rsa_pkcs1_pub))
    .replace("__RSA_CERT__", &js_string(&rsa_cert))
    .replace("__EC_PRIV__", &js_string(&ec.private_pem))
    .replace("__EC_PUB__", &js_string(&ec.public_pem));
    std::fs::write(dir.path().join("index.js"), source).unwrap();

    let runtime = spawn_js_runtime(cfg(dir.path(), 30_000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/rsa"))
        .await
        .unwrap();
    assert_eq!(
        resp.status,
        http::StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&resp.body)
    );
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(body["api"], true);
    assert_eq!(body["frozen"], true);
    assert_eq!(body["defaultOk"], true);
    assert_eq!(body["defaultMatches256"], true);
    for key in [
        "ok256",
        "ok384",
        "ok512",
        "ok384Norm",
        "sig384NormMatches",
        "sigsDiffer",
        "okPkcs1Priv",
        "pkcs1MatchesPkcs8",
        "okPkcs1Pub",
        "okCertPub",
        "hexOk",
        "b64urlOk",
    ] {
        assert_eq!(body[key], true, "case {key}: {}", body[key]);
    }
    for key in [
        "tamperedData256",
        "tamperedData384",
        "tamperedSig256",
        "tamperedSig512",
        "shortSig",
        "crossAlg",
    ] {
        assert_eq!(body[key], false, "case {key}: {}", body[key]);
    }

    let errors = &body["errors"];
    for key in [
        "missingKey",
        "missingData",
        "keyType",
        "dataType",
        "unknownOption",
        "badEncoding",
        "algType",
        "rsaSha1",
        "algUnknown",
        "verifyMissingPub",
        "verifyMissingSig",
        "verifyPubType",
        "verifySigType",
        "verifyAlgType",
        "verifyUnknown",
    ] {
        assert_eq!(errors[key], "TypeError", "case {key}: {}", errors[key]);
    }
    for key in [
        "malformedPem",
        "malformedPub",
        "truncatedPem",
        "wrongKeyTypeSign",
        "wrongKeyTypeVerify",
        "encryptedKey",
        "badSignatureBase64",
        "badDataEncoding",
    ] {
        assert_eq!(errors[key], "Error", "case {key}: {}", errors[key]);
    }
    for key in [
        "rsaSha1Msg",
        "malformedPemMsg",
        "malformedPubMsg",
        "truncatedPemMsg",
        "wrongKeyTypeMsg",
        "encryptedKeyMsg",
    ] {
        let message = errors[key].as_str().unwrap_or("");
        assert!(
            !message.contains("-----BEGIN")
                && !message.contains("PRIVATE KEY")
                && !message.contains("PUBLIC KEY")
                && !message.contains("SECRET_MARKER")
                && !message.contains("MIIE"),
            "leaked material in {key}: {message}"
        );
    }

    runtime.shutdown();
}

#[tokio::test]
async fn crypto_ecdsa_sign_verify_formats_and_curve_errors() {
    let dir = tempfile::tempdir().unwrap();
    let es256 = ec_keypair("ES256");
    let es384 = ec_keypair("ES384");
    let es512 = ec_keypair("ES512");
    let es256_sec1 = ec_sec1_private_pem("ES256");
    let es384_sec1 = ec_sec1_private_pem("ES384");
    let es512_sec1 = ec_sec1_private_pem("ES512");
    let es256_cert = ec_cert_pem("ES256");
    let es384_cert = ec_cert_pem("ES384");
    let es512_cert = ec_cert_pem("ES512");
    let alt = ec_alt_p256_keypair();
    let rsa = rsa_keypair();
    let rsa_pkcs1_priv = rsa_pkcs1_private_pem();
    let rsa_pkcs1_pub = rsa_pkcs1_public_pem();

    let source = r#"
      var c = require("crypto");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      function errMessage(fn) {
        try { fn(); return ""; }
        catch (e) { return String(e && e.message ? e.message : e); }
      }
      function flipLastByte(b64) {
        var hexText = c.decode(b64, { inputEncoding: "base64", outputEncoding: "hex" });
        var pos = hexText.length - 2;
        var last = hexText.slice(pos);
        var replacement = last === "00" ? "01" : "00";
        return c.encode(hexText.slice(0, pos) + replacement, { inputEncoding: "hex", outputEncoding: "base64" });
      }
      function truncateB64(b64, count) {
        var hexText = c.decode(b64, { inputEncoding: "base64", outputEncoding: "hex" });
        return c.encode(hexText.slice(0, hexText.length - count * 2), { inputEncoding: "hex", outputEncoding: "base64" });
      }
      function byteLength(b64) {
        return c.decode(b64, { inputEncoding: "base64", outputEncoding: "hex" }).length / 2;
      }
      function padByte(b64) {
        var hexText = c.decode(b64, { inputEncoding: "base64", outputEncoding: "hex" });
        return c.encode(hexText + "00", { inputEncoding: "hex", outputEncoding: "base64" });
      }
      function runAlg(alg, priv, sec1, pub, cert) {
        var data = "payload-for-ecdsa";
        var sig = c.ecdsa.sign({ privateKeyPem: priv, data: data, algorithm: alg });
        var sigIeee = c.ecdsa.sign({ privateKeyPem: priv, data: data, algorithm: alg, format: "ieee" });
        var sigNorm = c.ecdsa.sign({ privateKeyPem: priv, data: data, algorithm: "  " + alg.toLowerCase() + "  ", format: " IEEE " });
        var sigDer = c.ecdsa.sign({ privateKeyPem: priv, data: data, algorithm: alg, format: "der" });
        var sigDerNorm = c.ecdsa.sign({ privateKeyPem: priv, data: data, algorithm: alg, format: "  DeR " });
        var sigSec1 = c.ecdsa.sign({ privateKeyPem: sec1, data: data, algorithm: alg });
        var ok = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: sig });
        var okDer = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: sigDer, format: "der" });
        var okCert = c.ecdsa.verify({ publicKeyPem: cert, data: data, algorithm: alg, signature: sig });
        var tamperedData = c.ecdsa.verify({ publicKeyPem: pub, data: data + "x", algorithm: alg, signature: sig });
        var tamperedSig = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: flipLastByte(sig) });
        var truncatedIeee = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: truncateB64(sig, 1) });
        var paddedIeee = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: padByte(sig) });
        var truncatedDer = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: truncateB64(sigDer, 4), format: "der" });
        var trailingDer = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: padByte(sigDer), format: "der" });
        var tamperedDer = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: flipLastByte(sigDer), format: "der" });
        var derAsIeee = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: sigDer, format: "ieee" });
        var ieeeAsDer = c.ecdsa.verify({ publicKeyPem: pub, data: data, algorithm: alg, signature: sig, format: "der" });
        var out = {};
        out.ieee = sig;
        out.der = sigDer;
        out.len = byteLength(sig);
        out.derLen = byteLength(sigDer);
        out.defaultMatchesIeee = sig === sigIeee;
        out.normMatches = sigNorm === sigIeee;
        out.derNormMatches = sigDer === sigDerNorm;
        out.sec1Matches = sigSec1 === sigIeee;
        out.derStarts30 = c.decode(sigDer, { inputEncoding: "base64", outputEncoding: "hex" }).slice(0, 2) === "30";
        out.derDiffers = sigDer !== sigIeee;
        out.ok = ok;
        out.okDer = okDer;
        out.okCert = okCert;
        out.tamperedData = tamperedData;
        out.tamperedSig = tamperedSig;
        out.truncatedIeee = truncatedIeee;
        out.paddedIeee = paddedIeee;
        out.truncatedDer = truncatedDer;
        out.trailingDer = trailingDer;
        out.tamperedDer = tamperedDer;
        out.derAsIeee = derAsIeee;
        out.ieeeAsDer = ieeeAsDer;
        return out;
      }

      var es256Priv = __ES256_PRIV__;
      var es384Priv = __ES384_PRIV__;
      var es512Priv = __ES512_PRIV__;
      var es256Pub = __ES256_PUB__;
      var es384Pub = __ES384_PUB__;
      var es512Pub = __ES512_PUB__;
      var altPriv = __ALT_P256_PRIV__;
      var altPub = __ALT_P256_PUB__;
      var rsaPriv = __RSA_PRIV__;
      var rsaPub = __RSA_PUB__;
      var rsaPrivPkcs1 = __RSA_PRIV_PKCS1__;
      var rsaPubPkcs1 = __RSA_PUB_PKCS1__;
      var malformedPriv = "-----BEGIN EC PRIVATE KEY-----\nU0VDUkVUX01BUktFUg==\n-----END EC PRIVATE KEY-----\n";
      var malformedPub = "-----BEGIN PUBLIC KEY-----\nU0VDUkVUX01BUktFUg==\n-----END PUBLIC KEY-----\n";
      var truncatedPriv = "-----BEGIN PRIVATE KEY-----\nU0VDUkVUX01BUktFUg==";
      var encryptedPriv = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nU0VDUkVUX01BUktFUg==\n-----END ENCRYPTED PRIVATE KEY-----\n";

      var es256 = runAlg("ES256", es256Priv, __ES256_SEC1__, es256Pub, __ES256_CERT__);
      var es384 = runAlg("ES384", es384Priv, __ES384_SEC1__, es384Pub, __ES384_CERT__);
      var es512 = runAlg("ES512", es512Priv, __ES512_SEC1__, es512Pub, __ES512_CERT__);

      var defaultSig = c.ecdsa.sign({ privateKeyPem: es256Priv, data: "payload-for-ecdsa" });
      var defaultOk = c.ecdsa.verify({ publicKeyPem: es256Pub, data: "payload-for-ecdsa", signature: defaultSig });
      var defaultMatches = defaultSig === es256.ieee;

      var hexSig = c.ecdsa.sign({ privateKeyPem: es256Priv, data: "616263", dataEncoding: "hex", outputEncoding: "hex" });
      var hexOk = c.ecdsa.verify({ publicKeyPem: es256Pub, data: "616263", dataEncoding: "hex", signature: hexSig, signatureEncoding: "hex" });
      var derUrlSig = c.ecdsa.sign({ privateKeyPem: es256Priv, data: "abc", format: "der", outputEncoding: "base64url" });
      var derUrlOk = c.ecdsa.verify({ publicKeyPem: es256Pub, data: "abc", format: "der", signature: derUrlSig, signatureEncoding: "base64url" });

      var altSig = c.ecdsa.sign({ privateKeyPem: altPriv, data: "same" });
      var crossKey = c.ecdsa.verify({ publicKeyPem: es256Pub, data: "same", signature: altSig });
      var es256Sig = c.ecdsa.sign({ privateKeyPem: es256Priv, data: "same" });
      var crossKeyAlt = c.ecdsa.verify({ publicKeyPem: altPub, data: "same", signature: es256Sig });

      var errors = {};
      errors.wrongCurveSign = errName(function () { c.ecdsa.sign({ privateKeyPem: es384Priv, data: "x", algorithm: "ES256" }); });
      errors.wrongCurveSignMsg = errMessage(function () { c.ecdsa.sign({ privateKeyPem: es384Priv, data: "x", algorithm: "ES256" }); });
      errors.wrongCurveVerify = errName(function () { c.ecdsa.verify({ publicKeyPem: es384Pub, data: "x", algorithm: "ES256", signature: es256.ieee }); });
      errors.wrongCurveVerifyMsg = errMessage(function () { c.ecdsa.verify({ publicKeyPem: es384Pub, data: "x", algorithm: "ES256", signature: es256.ieee }); });
      errors.wrongCurveCert = errName(function () { c.ecdsa.verify({ publicKeyPem: __ES256_CERT__, data: "x", algorithm: "ES384", signature: es384.ieee }); });
      errors.p256WithEs512 = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", algorithm: "ES512" }); });
      errors.p384WithEs512Verify = errName(function () { c.ecdsa.verify({ publicKeyPem: es384Pub, data: "x", algorithm: "ES512", signature: es512.ieee }); });

      errors.missingKey = errName(function () { c.ecdsa.sign({ data: "x" }); });
      errors.missingData = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv }); });
      errors.keyType = errName(function () { c.ecdsa.sign({ privateKeyPem: 1, data: "x" }); });
      errors.dataType = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: 1 }); });
      errors.algType = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", algorithm: 1 }); });
      errors.badAlgorithm = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", algorithm: "ES256K" }); });
      errors.formatType = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", format: 1 }); });
      errors.badFormat = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", format: "raw" }); });
      errors.badEncoding = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", outputEncoding: "rot13" }); });
      errors.unknownOption = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "x", extra: true }); });
      errors.verifyMissingPub = errName(function () { c.ecdsa.verify({ data: "x", signature: es256.ieee }); });
      errors.verifyMissingData = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, signature: es256.ieee }); });
      errors.verifyMissingSig = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x" }); });
      errors.verifyPubType = errName(function () { c.ecdsa.verify({ publicKeyPem: 1, data: "x", signature: es256.ieee }); });
      errors.verifySigType = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: 1 }); });
      errors.verifyAlgType = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: es256.ieee, algorithm: 1 }); });
      errors.verifyBadAlg = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: es256.ieee, algorithm: "ES999" }); });
      errors.verifyBadFormat = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: es256.ieee, format: "raw" }); });
      errors.verifyBadEncoding = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: es256.ieee, signatureEncoding: "rot13" }); });
      errors.verifyUnknown = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: es256.ieee, extra: 1 }); });

      errors.malformedPriv = errName(function () { c.ecdsa.sign({ privateKeyPem: malformedPriv, data: "x" }); });
      errors.malformedPrivMsg = errMessage(function () { c.ecdsa.sign({ privateKeyPem: malformedPriv, data: "x" }); });
      errors.malformedPub = errName(function () { c.ecdsa.verify({ publicKeyPem: malformedPub, data: "x", signature: es256.ieee }); });
      errors.malformedPubMsg = errMessage(function () { c.ecdsa.verify({ publicKeyPem: malformedPub, data: "x", signature: es256.ieee }); });
      errors.truncatedPriv = errName(function () { c.ecdsa.sign({ privateKeyPem: truncatedPriv, data: "x" }); });
      errors.truncatedPrivMsg = errMessage(function () { c.ecdsa.sign({ privateKeyPem: truncatedPriv, data: "x" }); });
      errors.rsaPrivAsEc = errName(function () { c.ecdsa.sign({ privateKeyPem: rsaPriv, data: "x" }); });
      errors.rsaPrivAsEcMsg = errMessage(function () { c.ecdsa.sign({ privateKeyPem: rsaPriv, data: "x" }); });
      errors.rsaPubAsEc = errName(function () { c.ecdsa.verify({ publicKeyPem: rsaPub, data: "x", signature: es256.ieee }); });
      errors.rsaPubAsEcMsg = errMessage(function () { c.ecdsa.verify({ publicKeyPem: rsaPub, data: "x", signature: es256.ieee }); });
      errors.rsaPrivPkcs1AsEc = errName(function () { c.ecdsa.sign({ privateKeyPem: rsaPrivPkcs1, data: "x" }); });
      errors.rsaPubPkcs1AsEc = errName(function () { c.ecdsa.verify({ publicKeyPem: rsaPubPkcs1, data: "x", signature: es256.ieee }); });
      errors.encryptedPriv = errName(function () { c.ecdsa.sign({ privateKeyPem: encryptedPriv, data: "x" }); });
      errors.encryptedPrivMsg = errMessage(function () { c.ecdsa.sign({ privateKeyPem: encryptedPriv, data: "x" }); });
      errors.badSignatureB64 = errName(function () { c.ecdsa.verify({ publicKeyPem: es256Pub, data: "x", signature: "!!!" }); });
      errors.badDataHex = errName(function () { c.ecdsa.sign({ privateKeyPem: es256Priv, data: "zz", dataEncoding: "hex" }); });

      var result = {};
      result.api = typeof c.ecdsa.sign === "function" && typeof c.ecdsa.verify === "function";
      result.frozen = Object.isFrozen(c.ecdsa);
      result.es256 = es256;
      result.es384 = es384;
      result.es512 = es512;
      result.defaultOk = defaultOk;
      result.defaultMatches = defaultMatches;
      result.hexOk = hexOk;
      result.derUrlOk = derUrlOk;
      result.crossKey = crossKey;
      result.crossKeyAlt = crossKeyAlt;
      result.errors = errors;
      app.get("/api/ecdsa", function () { return result; });
    "#
    .replace("__ES256_PRIV__", &js_string(&es256.private_pem))
    .replace("__ES384_PRIV__", &js_string(&es384.private_pem))
    .replace("__ES512_PRIV__", &js_string(&es512.private_pem))
    .replace("__ES256_PUB__", &js_string(&es256.public_pem))
    .replace("__ES384_PUB__", &js_string(&es384.public_pem))
    .replace("__ES512_PUB__", &js_string(&es512.public_pem))
    .replace("__ES256_SEC1__", &js_string(&es256_sec1))
    .replace("__ES384_SEC1__", &js_string(&es384_sec1))
    .replace("__ES512_SEC1__", &js_string(&es512_sec1))
    .replace("__ES256_CERT__", &js_string(&es256_cert))
    .replace("__ES384_CERT__", &js_string(&es384_cert))
    .replace("__ES512_CERT__", &js_string(&es512_cert))
    .replace("__ALT_P256_PRIV__", &js_string(&alt.private_pem))
    .replace("__ALT_P256_PUB__", &js_string(&alt.public_pem))
    .replace("__RSA_PRIV__", &js_string(&rsa.private_pem))
    .replace("__RSA_PUB__", &js_string(&rsa.public_pem))
    .replace("__RSA_PRIV_PKCS1__", &js_string(&rsa_pkcs1_priv))
    .replace("__RSA_PUB_PKCS1__", &js_string(&rsa_pkcs1_pub));
    std::fs::write(dir.path().join("index.js"), source).unwrap();

    let runtime = spawn_js_runtime(cfg(dir.path(), 30_000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/ecdsa"))
        .await
        .unwrap();
    assert_eq!(
        resp.status,
        http::StatusCode::OK,
        "body: {}",
        String::from_utf8_lossy(&resp.body)
    );
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(body["api"], true);
    assert_eq!(body["frozen"], true);
    assert_eq!(body["defaultOk"], true);
    assert_eq!(body["defaultMatches"], true);
    assert_eq!(body["hexOk"], true);
    assert_eq!(body["derUrlOk"], true);
    assert_eq!(body["crossKey"], false);
    assert_eq!(body["crossKeyAlt"], false);

    for (name, expected_len) in [("es256", 64), ("es384", 96), ("es512", 132)] {
        let alg = &body[name];
        assert_eq!(alg["len"], expected_len, "{name} IEEE length");
        assert!(
            alg["derLen"].as_u64().unwrap() > 0,
            "{name} DER length: {}",
            alg["derLen"]
        );
        for key in [
            "defaultMatchesIeee",
            "normMatches",
            "derNormMatches",
            "sec1Matches",
            "derStarts30",
            "derDiffers",
            "ok",
            "okDer",
            "okCert",
        ] {
            assert_eq!(alg[key], true, "{name}.{key}: {}", alg[key]);
        }
        for key in [
            "tamperedData",
            "tamperedSig",
            "truncatedIeee",
            "paddedIeee",
            "truncatedDer",
            "trailingDer",
            "tamperedDer",
            "derAsIeee",
            "ieeeAsDer",
        ] {
            assert_eq!(alg[key], false, "{name}.{key}: {}", alg[key]);
        }
    }

    let errors = &body["errors"];
    for key in [
        "missingKey",
        "missingData",
        "keyType",
        "dataType",
        "algType",
        "badAlgorithm",
        "formatType",
        "badFormat",
        "badEncoding",
        "unknownOption",
        "verifyMissingPub",
        "verifyMissingData",
        "verifyMissingSig",
        "verifyPubType",
        "verifySigType",
        "verifyAlgType",
        "verifyBadAlg",
        "verifyBadFormat",
        "verifyBadEncoding",
        "verifyUnknown",
    ] {
        assert_eq!(errors[key], "TypeError", "case {key}: {}", errors[key]);
    }
    for key in [
        "wrongCurveSign",
        "wrongCurveVerify",
        "wrongCurveCert",
        "p256WithEs512",
        "p384WithEs512Verify",
        "malformedPriv",
        "malformedPub",
        "truncatedPriv",
        "rsaPrivAsEc",
        "rsaPubAsEc",
        "rsaPrivPkcs1AsEc",
        "rsaPubPkcs1AsEc",
        "encryptedPriv",
        "badSignatureB64",
        "badDataHex",
    ] {
        assert_eq!(errors[key], "Error", "case {key}: {}", errors[key]);
    }
    for key in [
        "wrongCurveSignMsg",
        "wrongCurveVerifyMsg",
        "malformedPrivMsg",
        "malformedPubMsg",
        "truncatedPrivMsg",
        "rsaPrivAsEcMsg",
        "rsaPubAsEcMsg",
        "encryptedPrivMsg",
    ] {
        let message = errors[key].as_str().unwrap_or("");
        assert!(
            !message.contains("-----BEGIN")
                && !message.contains("PRIVATE KEY")
                && !message.contains("PUBLIC KEY")
                && !message.contains("SECRET_MARKER")
                && !message.contains("MIIE"),
            "leaked material in {key}: {message}"
        );
    }

    runtime.shutdown();
}
