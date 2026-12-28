mod common;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use common::*;
use tessera_js::spawn_js_runtime;

fn is_lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_uuid_v4(value: &str) -> bool {
    if value.len() != 36 {
        return false;
    }
    for (index, ch) in value.chars().enumerate() {
        let valid = match index {
            8 | 13 | 18 | 23 => ch == '-',
            14 => ch == '4',
            19 => matches!(ch, '8' | '9' | 'a' | 'b'),
            _ => matches!(ch, '0'..='9' | 'a'..='f'),
        };
        if !valid {
            return false;
        }
    }
    true
}

#[tokio::test]
async fn crypto_encoding_random_and_timing_safe_equal() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var c = require("crypto");
      var same = c === require("crypto");
      var frozen = Object.isFrozen(c) && Object.isFrozen(c.aes) &&
        Object.isFrozen(c.aes.cbc) && Object.isFrozen(c.aes.gcm);
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      var r8 = c.randomBytes(8);
      var r8b64 = c.randomBytes(8, { encoding: "base64" });
      var r8url = c.randomBytes(8, { encoding: "base64url" });
      var r8null = c.randomBytes(8, null);
      var r1 = c.randomBytes(1);
      var bigLen = c.randomBytes(1048576, { encoding: "base64" }).length;
      var uuid1 = c.randomUUID();
      var uuid2 = c.randomUUID();
      app.get("/api/crypto", function () {
        return {
          same: same,
          frozen: frozen,
          loadOk: typeof c.encode === "function" && typeof c.decode === "function" &&
            typeof c.randomBytes === "function" && typeof c.randomUUID === "function" &&
            typeof c.timingSafeEqual === "function" &&
            typeof c.aes.cbc.encrypt === "function" && typeof c.aes.cbc.decrypt === "function" &&
            typeof c.aes.gcm.encrypt === "function" && typeof c.aes.gcm.decrypt === "function",
          b64: c.encode("hi", { outputEncoding: "base64" }),
          b64url: c.encode("hi", { outputEncoding: "base64url" }),
          hex: c.encode("hi", { outputEncoding: "hex" }),
          upper: c.encode("hi", { outputEncoding: " BASE64 " }),
          utf8Alias: c.encode("hi", { inputEncoding: " UTF-8 ", outputEncoding: "hex" }),
          fromBase64: c.encode("aGk=", { inputEncoding: "base64", outputEncoding: "hex" }),
          decodeB64: c.decode("aGk=", { inputEncoding: "base64" }),
          decodeB64url: c.decode("aGk", { inputEncoding: "base64url" }),
          decodeB64urlPadded: c.decode("aGk=", { inputEncoding: "base64url" }),
          decodeHex: c.decode("6869", { inputEncoding: "hex" }),
          unicodeRound: c.decode(c.encode("浣犲ソ", { outputEncoding: "base64" }), { inputEncoding: "base64" }),
          identity: c.decode(c.encode("hi", { outputEncoding: "base64url" }), { inputEncoding: "base64url" }),
          decodeHexUtf8: errName(function () { c.decode("ff", { inputEncoding: "hex" }); }),
          encodeBadOut: errName(function () { c.encode("hi", { outputEncoding: "rot13" }); }),
          encodeOutType: errName(function () { c.encode("hi", { outputEncoding: 1 }); }),
          encodeOutMissing: errName(function () { c.encode("hi", {}); }),
          encodeNullOptions: errName(function () { c.encode("hi", null); }),
          encodeData: errName(function () { c.encode(1, { outputEncoding: "hex" }); }),
          encodeInputBad: errName(function () { c.encode("zz", { inputEncoding: "hex", outputEncoding: "base64" }); }),
          encodeUnknown: errName(function () { c.encode("hi", { outputEncoding: "hex", bogus: 1 }); }),
          encodeUnknownUndef: errName(function () { c.encode("hi", { outputEncoding: "hex", bogus: undefined }); }),
          encodeArray: errName(function () { c.encode("hi", []); }),
          encodeFunction: errName(function () { c.encode("hi", function () {}); }),
          encodeBadInputEnc: errName(function () { c.encode("hi", { inputEncoding: "rot13", outputEncoding: "hex" }); }),
          decodeInMissing: errName(function () { c.decode("6869", {}); }),
          decodeData: errName(function () { c.decode(1, { inputEncoding: "hex" }); }),
          decodeBadOut: errName(function () { c.decode("6869", { inputEncoding: "hex", outputEncoding: "rot13" }); }),
          decodeBadHex: errName(function () { c.decode("zz", { inputEncoding: "hex" }); }),
          decodeOddHex: errName(function () { c.decode("abc", { inputEncoding: "hex" }); }),
          decodeBadB64: errName(function () { c.decode("YQ", { inputEncoding: "base64" }); }),
          decodeBadB64Space: errName(function () { c.decode("YW Jj", { inputEncoding: "base64" }); }),
          r8: r8,
          r8b64: r8b64,
          r8url: r8url,
          r8null: r8null,
          r1: r1,
          bigLen: bigLen,
          uuid1: uuid1,
          uuid2: uuid2,
          rbUtf8: errName(function () { c.randomBytes(8, { encoding: "utf8" }); }),
          rbZero: errName(function () { c.randomBytes(0); }),
          rbTooBig: errName(function () { c.randomBytes(1048577); }),
          rbFrac: errName(function () { c.randomBytes(1.5); }),
          rbString: errName(function () { c.randomBytes("8"); }),
          rbMissing: errName(function () { c.randomBytes(); }),
          rbNaN: errName(function () { c.randomBytes(NaN); }),
          rbUnknown: errName(function () { c.randomBytes(8, { bogus: 1 }); }),
          tseEqual: c.timingSafeEqual("abc", "abc"),
          tseDiff: c.timingSafeEqual("abc", "abd"),
          tseLen: c.timingSafeEqual("abc", "abcd"),
          tseEmpty: c.timingSafeEqual("", ""),
          tseUnicode: c.timingSafeEqual("茅", "茅"),
          tseHex: c.timingSafeEqual("616263", "616263", { encoding: "hex" }),
          tseB64: c.timingSafeEqual("YWJj", "YWJj", { encoding: "base64" }),
          tseNull: c.timingSafeEqual("abc", "abc", null),
          tseBadHex: errName(function () { c.timingSafeEqual("zz", "zz", { encoding: "hex" }); }),
          tseTypeA: errName(function () { c.timingSafeEqual(1, "a"); }),
          tseTypeB: errName(function () { c.timingSafeEqual("a", 1); }),
          tseBadEnc: errName(function () { c.timingSafeEqual("a", "a", { encoding: "rot13" }); }),
          tseUnknown: errName(function () { c.timingSafeEqual("a", "a", { bogus: 1 }); })
        };
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/crypto"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(body["same"], true);
    assert_eq!(body["frozen"], true);
    assert_eq!(body["loadOk"], true);
    assert_eq!(body["b64"], "aGk=");
    assert_eq!(body["b64url"], "aGk");
    assert_eq!(body["hex"], "6869");
    assert_eq!(body["upper"], "aGk=");
    assert_eq!(body["utf8Alias"], "6869");
    assert_eq!(body["fromBase64"], "6869");
    assert_eq!(body["decodeB64"], "hi");
    assert_eq!(body["decodeB64url"], "hi");
    assert_eq!(body["decodeB64urlPadded"], "hi");
    assert_eq!(body["decodeHex"], "hi");
    assert_eq!(body["unicodeRound"], "浣犲ソ");
    assert_eq!(body["identity"], "hi");

    for key in [
        "encodeBadOut",
        "encodeOutType",
        "encodeOutMissing",
        "encodeNullOptions",
        "encodeData",
        "encodeUnknown",
        "encodeUnknownUndef",
        "encodeArray",
        "encodeFunction",
        "encodeBadInputEnc",
        "decodeInMissing",
        "decodeData",
        "decodeBadOut",
        "rbUtf8",
        "rbZero",
        "rbTooBig",
        "rbFrac",
        "rbString",
        "rbMissing",
        "rbNaN",
        "rbUnknown",
        "tseTypeA",
        "tseTypeB",
        "tseBadEnc",
        "tseUnknown",
    ] {
        assert_eq!(body[key], "TypeError", "case {key}: {}", body[key]);
    }
    for key in [
        "decodeHexUtf8",
        "encodeInputBad",
        "decodeBadHex",
        "decodeOddHex",
        "decodeBadB64",
        "decodeBadB64Space",
        "tseBadHex",
    ] {
        assert_eq!(body[key], "Error", "case {key}: {}", body[key]);
    }

    let r8 = body["r8"].as_str().unwrap();
    assert!(is_lower_hex(r8, 16), "r8 = {r8}");
    assert!(is_lower_hex(body["r8null"].as_str().unwrap(), 16));
    assert!(is_lower_hex(body["r1"].as_str().unwrap(), 2));
    let r8b64 = STANDARD.decode(body["r8b64"].as_str().unwrap()).unwrap();
    assert_eq!(r8b64.len(), 8);
    let r8url = URL_SAFE_NO_PAD
        .decode(body["r8url"].as_str().unwrap())
        .unwrap();
    assert_eq!(r8url.len(), 8);
    assert_eq!(body["bigLen"], 1_398_104);

    let uuid1 = body["uuid1"].as_str().unwrap();
    let uuid2 = body["uuid2"].as_str().unwrap();
    assert!(is_uuid_v4(uuid1), "uuid1 = {uuid1}");
    assert!(is_uuid_v4(uuid2), "uuid2 = {uuid2}");
    assert_ne!(uuid1, uuid2);

    for key in [
        "tseEqual",
        "tseEmpty",
        "tseUnicode",
        "tseHex",
        "tseB64",
        "tseNull",
    ] {
        assert_eq!(body[key], true, "case {key}");
    }
    for key in ["tseDiff", "tseLen"] {
        assert_eq!(body[key], false, "case {key}");
    }
    runtime.shutdown();
}

#[tokio::test]
async fn crypto_aes_cbc_and_gcm_roundtrip_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("index.js"),
        r#"
      var c = require("crypto");
      function errName(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return e && e.name ? e.name : String(e); }
      }
      function errMessage(fn) {
        try { fn(); return "no-error"; }
        catch (e) { return String(e && e.message ? e.message : e); }
      }
      var cbcKey = "2b7e151628aed2a6abf7158809cf4f3c";
      var cbcIv = "000102030405060708090a0b0c0d0e0f";
      var cbcPlain = "6bc1bee22e409f96e93d7e117393172a";
      var cbcVector = c.aes.cbc.encrypt({
        key: cbcKey, keyEncoding: "hex",
        iv: cbcIv, ivEncoding: "hex",
        data: cbcPlain, dataEncoding: "hex",
        outputEncoding: "hex", padding: false
      });
      var cbcVectorDec = c.aes.cbc.decrypt({
        key: cbcKey, keyEncoding: "hex",
        iv: cbcIv, ivEncoding: "hex",
        data: cbcVector, dataEncoding: "hex",
        outputEncoding: "hex", padding: false
      });
      var padKey = "secret-key-16byt";
      var padIv = "0123456789abcdef";
      var padded = c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "hello" });
      var paddedPt = c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: padded });
      var rawBlock = "00112233445566778899aabbccddeeff";
      var unpadded = c.aes.cbc.encrypt({
        key: padKey, iv: padIv, data: rawBlock,
        dataEncoding: "hex", outputEncoding: "hex", padding: false
      });
      var unpaddedPt = c.aes.cbc.decrypt({
        key: padKey, iv: padIv, data: unpadded,
        dataEncoding: "hex", outputEncoding: "hex", padding: false
      });
      var key24 = "secret-key-24-bytes-abcd";
      var key32 = "secret-key-32-bytes-abcdefghijkl";
      var cbc24 = c.aes.cbc.decrypt({ key: key24, iv: padIv, data: c.aes.cbc.encrypt({ key: key24, iv: padIv, data: "hello-24" }) });
      var cbc32 = c.aes.cbc.decrypt({ key: key32, iv: padIv, data: c.aes.cbc.encrypt({ key: key32, iv: padIv, data: "hello-32" }) });
      var badPadCt = c.aes.cbc.encrypt({
        key: padKey, iv: padIv, data: "00000000000000000000000000000000",
        dataEncoding: "hex", padding: false, outputEncoding: "base64"
      });
      var cbcBadPaddingMsg = errMessage(function () {
        c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: badPadCt });
      });
      // last byte 0x01 is valid padding; the block should decrypt to 15 zero bytes
      var badPadBlock = c.aes.cbc.encrypt({
        key: padKey, iv: padIv, data: "000102030405060708090a0b0c0d0e01",
        dataEncoding: "hex", padding: false, outputEncoding: "base64"
      });
      var gcmEnc = c.aes.gcm.encrypt({ key: padKey, data: "hello gcm", aad: "header-data" });
      var gcmDec = c.aes.gcm.decrypt({
        key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext,
        tag: gcmEnc.tag, aad: "header-data"
      });
      var gcmEncHex = c.aes.gcm.encrypt({
        key: padKey, data: "hello hex", aad: "616164", aadEncoding: "hex",
        outputEncoding: "hex"
      });
      var gcmEncHex2 = c.aes.gcm.encrypt({
        key: padKey, data: "hello hex", aad: "616164", aadEncoding: "hex",
        outputEncoding: "hex"
      });
      var gcmDecHex = c.aes.gcm.decrypt({
        key: padKey, nonce: gcmEncHex.nonce, nonceEncoding: "hex",
        ciphertext: gcmEncHex.ciphertext, ciphertextEncoding: "hex",
        tag: gcmEncHex.tag, tagEncoding: "hex",
        aad: "616164", aadEncoding: "hex", outputEncoding: "utf8"
      });
      var gcmNoAad = c.aes.gcm.encrypt({ key: padKey, data: "no aad" });
      var gcmNoAadPt = c.aes.gcm.decrypt({
        key: padKey, nonce: gcmNoAad.nonce, ciphertext: gcmNoAad.ciphertext, tag: gcmNoAad.tag
      });
      var gcmNullAad = c.aes.gcm.encrypt({ key: padKey, data: "null aad", aad: null });
      var gcmNullAadPt = c.aes.gcm.decrypt({
        key: padKey, nonce: gcmNullAad.nonce, ciphertext: gcmNullAad.ciphertext, tag: gcmNullAad.tag
      });
      var gcm24 = c.aes.gcm.encrypt({ key: key24, data: "gcm-24" });
      var gcm24Pt = c.aes.gcm.decrypt({ key: key24, nonce: gcm24.nonce, ciphertext: gcm24.ciphertext, tag: gcm24.tag });
      var gcm32 = c.aes.gcm.encrypt({ key: key32, data: "gcm-32" });
      var gcm32Pt = c.aes.gcm.decrypt({ key: key32, nonce: gcm32.nonce, ciphertext: gcm32.ciphertext, tag: gcm32.tag });
      var nonceLen = c.decode(gcmEnc.nonce, { inputEncoding: "base64", outputEncoding: "hex" }).length / 2;
      var tagLen = c.decode(gcmEnc.tag, { inputEncoding: "base64", outputEncoding: "hex" }).length / 2;
      var hexNonceLen = gcmEncHex.nonce.length / 2;
      var hexTagLen = gcmEncHex.tag.length / 2;
      function b64Hex(hexText) {
        return c.encode(hexText, { inputEncoding: "hex", outputEncoding: "base64" });
      }
      var wrongKeyMsg = errMessage(function () {
        c.aes.gcm.decrypt({ key: "wrong-key-16byte", nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, aad: "header-data" });
      });
      var wrongAadMsg = errMessage(function () {
        c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, aad: "other-aad" });
      });
      var wrongTagMsg = errMessage(function () {
        c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmNoAad.tag, aad: "header-data" });
      });
      var wrongNonceMsg = errMessage(function () {
        c.aes.gcm.decrypt({ key: padKey, nonce: gcmEncHex.nonce, nonceEncoding: "hex", ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, aad: "header-data" });
      });
      var ct = gcmEnc.ciphertext;
      var tampered = (ct.charAt(0) === "A" ? "B" : "A") + ct.slice(1);
      var tamperedMsg = errMessage(function () {
        c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: tampered, tag: gcmEnc.tag, aad: "header-data" });
      });
      var badKeyLenCbcMsg = errMessage(function () {
        c.aes.cbc.encrypt({ key: "SECRET-CBC-KEY-XX", iv: padIv, data: "hello" });
      });
      var badKeyDecCbcMsg = errMessage(function () {
        c.aes.cbc.decrypt({ key: "SECRET-CBC-KEY-XX", iv: padIv, data: padded });
      });
      var badCtCbcMsg = errMessage(function () {
        c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: b64Hex("ffeeddccbbaa998877665544332211") });
      });
      var aesResult = {
          cbcVector: cbcVector,
          cbcVectorDec: cbcVectorDec,
          padded: padded,
          paddedPt: paddedPt,
          unpaddedPt: unpaddedPt,
          cbc24: cbc24,
          cbc32: cbc32,
          padOneHex: c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: badPadBlock, outputEncoding: "hex" }),
          gcmNonce: gcmEnc.nonce,
          gcmCiphertext: gcmEnc.ciphertext,
          gcmTag: gcmEnc.tag,
          gcmDec: gcmDec,
          gcmDecHex: gcmDecHex,
          gcmNoAadPt: gcmNoAadPt,
          gcmNullAadPt: gcmNullAadPt,
          gcm24Pt: gcm24Pt,
          gcm32Pt: gcm32Pt,
          nonceLen: nonceLen,
          tagLen: tagLen,
          hexNonceLen: hexNonceLen,
          hexTagLen: hexTagLen,
          encDiffers:
            gcmEnc.nonce !== gcmEncHex.nonce &&
            gcmEncHex.ciphertext !== gcmEncHex2.ciphertext &&
            gcmEncHex.tag !== gcmEncHex2.tag,
          errs: {
            cbcBadKey15: errName(function () { c.aes.cbc.encrypt({ key: "123456789012345", iv: padIv, data: "x" }); }),
            cbcBadKey17: errName(function () { c.aes.cbc.encrypt({ key: "12345678901234567", iv: padIv, data: "x" }); }),
            cbcBadKeyHexOdd: errName(function () { c.aes.cbc.encrypt({ key: "abc", keyEncoding: "hex", iv: padIv, data: "x" }); }),
            cbcBadIv15: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: "123456789012345", data: "x" }); }),
            cbcBadIv17: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: "12345678901234567", data: "x" }); }),
            cbcKeyType: errName(function () { c.aes.cbc.encrypt({ key: 1, iv: padIv, data: "x" }); }),
            cbcIvType: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: 1, data: "x" }); }),
            cbcDataType: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: 1 }); }),
            cbcMissingKey: errName(function () { c.aes.cbc.encrypt({ iv: padIv, data: "x" }); }),
            cbcMissingOptions: errName(function () { c.aes.cbc.encrypt(); }),
            cbcNullOptions: errName(function () { c.aes.cbc.encrypt(null); }),
            cbcUnknown: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "x", bogus: 1 }); }),
            cbcBadEncoding: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "x", outputEncoding: "rot13" }); }),
            cbcPadType: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "x", padding: "yes" }); }),
            cbcNoPadShort: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "hello", padding: false }); }),
            cbcNoPadEmpty: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "", padding: false }); }),
            cbcNoPadLong: errName(function () { c.aes.cbc.encrypt({ key: padKey, iv: padIv, data: "0123456789abcdefX", padding: false }); }),
            cbcDecEmpty: errName(function () { c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: "" }); }),
            cbcDecShort: errName(function () { c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: b64Hex("0011223344556677") }); }),
            cbcDecBadKey: errName(function () { c.aes.cbc.decrypt({ key: "123456789012345", iv: padIv, data: padded }); }),
            cbcDecBadIv: errName(function () { c.aes.cbc.decrypt({ key: padKey, iv: "123456789012345", data: padded }); }),
            cbcDecBadPadding: errName(function () { c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: badPadCt }); }),
            cbcDecBadBase64: errName(function () { c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: "!!!" }); }),
            cbcDecUnknown: errName(function () { c.aes.cbc.decrypt({ key: padKey, iv: padIv, data: padded, bogus: 1 }); }),
            gcmBadKey15: errName(function () { c.aes.gcm.encrypt({ key: "123456789012345", data: "x" }); }),
            gcmBadKey17: errName(function () { c.aes.gcm.encrypt({ key: "12345678901234567", data: "x" }); }),
            gcmBadKeyHexOdd: errName(function () { c.aes.gcm.encrypt({ key: "abc", keyEncoding: "hex", data: "x" }); }),
            gcmKeyType: errName(function () { c.aes.gcm.encrypt({ key: 1, data: "x" }); }),
            gcmDataType: errName(function () { c.aes.gcm.encrypt({ key: padKey, data: 1 }); }),
            gcmMissingKey: errName(function () { c.aes.gcm.encrypt({ data: "x" }); }),
            gcmMissingData: errName(function () { c.aes.gcm.encrypt({ key: padKey }); }),
            gcmMissingOptions: errName(function () { c.aes.gcm.encrypt(); }),
            gcmUnknown: errName(function () { c.aes.gcm.encrypt({ key: padKey, data: "x", nonce: "abc" }); }),
            gcmBadAadType: errName(function () { c.aes.gcm.encrypt({ key: padKey, data: "x", aad: 1 }); }),
            gcmBadEncoding: errName(function () { c.aes.gcm.encrypt({ key: padKey, data: "x", outputEncoding: "rot13" }); }),
            gcmDecMissingNonce: errName(function () { c.aes.gcm.decrypt({ key: padKey, ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag }); }),
            gcmDecMissingCt: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, tag: gcmEnc.tag }); }),
            gcmDecMissingTag: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext }); }),
            gcmDecUnknown: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, bogus: 1 }); }),
            gcmDecNonce11: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: b64Hex("000102030405060708090a"), ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag }); }),
            gcmDecNonce13: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: b64Hex("000102030405060708090a0b0c"), ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag }); }),
            gcmDecTag15: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: b64Hex("000102030405060708090a0b0c0d0e") }); }),
            gcmDecTag17: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: b64Hex("000102030405060708090a0b0c0d0e0f10") }); }),
            gcmDecBadTagBase64: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: "!!!" }); }),
            gcmDecBadNonceBase64: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: "!!!", ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag }); }),
            gcmWrongKey: errName(function () { c.aes.gcm.decrypt({ key: "wrong-key-16byte", nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, aad: "header-data" }); }),
            gcmWrongAad: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, aad: "other-aad" }); }),
            gcmWrongTag: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: gcmEnc.ciphertext, tag: gcmNoAad.tag, aad: "header-data" }); }),
            gcmWrongNonce: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEncHex.nonce, nonceEncoding: "hex", ciphertext: gcmEnc.ciphertext, tag: gcmEnc.tag, aad: "header-data" }); }),
            gcmTampered: errName(function () { c.aes.gcm.decrypt({ key: padKey, nonce: gcmEnc.nonce, ciphertext: tampered, tag: gcmEnc.tag, aad: "header-data" }); })
          },
          messages: {
            cbcBadPadding: cbcBadPaddingMsg,
            cbcBadKey: badKeyLenCbcMsg,
            cbcBadKeyDec: badKeyDecCbcMsg,
            cbcBadCt: badCtCbcMsg,
            gcmWrongKey: wrongKeyMsg,
            gcmWrongAad: wrongAadMsg,
            gcmWrongTag: wrongTagMsg,
            gcmWrongNonce: wrongNonceMsg,
            gcmTampered: tamperedMsg
          }
      };
      app.get("/api/aes", function () {
        return aesResult;
      });
    "#,
    )
    .unwrap();
    let runtime = spawn_js_runtime(cfg(dir.path(), 2000)).unwrap();
    let resp = runtime
        .handle(get(runtime.as_ref(), "/api/aes"))
        .await
        .unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();

    assert_eq!(
        body["cbcVector"],
        "7649abac8119b246cee98e9b12e9197d"
    );
    assert_eq!(
        body["cbcVectorDec"],
        "6bc1bee22e409f96e93d7e117393172a"
    );
    assert!(body["padded"].as_str().unwrap().len() >= 8);
    assert_eq!(body["paddedPt"], "hello");
    assert_eq!(body["unpaddedPt"], raw_block_hex());
    assert_eq!(body["cbc24"], "hello-24");
    assert_eq!(body["cbc32"], "hello-32");
    assert_eq!(body["padOneHex"], "000102030405060708090a0b0c0d0e");

    assert_eq!(body["gcmDec"], "hello gcm");
    assert_eq!(body["gcmDecHex"], "hello hex");
    assert_eq!(body["gcmNoAadPt"], "no aad");
    assert_eq!(body["gcmNullAadPt"], "null aad");
    assert_eq!(body["gcm24Pt"], "gcm-24");
    assert_eq!(body["gcm32Pt"], "gcm-32");
    assert_eq!(body["nonceLen"], 12);
    assert_eq!(body["tagLen"], 16);
    assert_eq!(body["hexNonceLen"], 12);
    assert_eq!(body["hexTagLen"], 16);
    assert_eq!(body["encDiffers"], true);
    let gcm_ct = body["gcmCiphertext"].as_str().unwrap();
    assert!(!gcm_ct.is_empty());

    for key in [
        "cbcBadKey15",
        "cbcBadKey17",
        "cbcBadKeyHexOdd",
        "cbcBadIv15",
        "cbcBadIv17",
        "cbcNoPadShort",
        "cbcNoPadEmpty",
        "cbcNoPadLong",
        "cbcDecEmpty",
        "cbcDecShort",
        "cbcDecBadKey",
        "cbcDecBadIv",
        "cbcDecBadPadding",
        "cbcDecBadBase64",
        "gcmBadKey15",
        "gcmBadKey17",
        "gcmBadKeyHexOdd",
        "gcmDecNonce11",
        "gcmDecNonce13",
        "gcmDecTag15",
        "gcmDecTag17",
        "gcmDecBadTagBase64",
        "gcmDecBadNonceBase64",
    ] {
        assert_eq!(body["errs"][key], "Error", "case {key}: {}", body["errs"][key]);
    }

    for key in [
        "cbcKeyType",
        "cbcIvType",
        "cbcDataType",
        "cbcMissingKey",
        "cbcMissingOptions",
        "cbcNullOptions",
        "cbcUnknown",
        "cbcBadEncoding",
        "cbcPadType",
        "cbcDecUnknown",
        "gcmKeyType",
        "gcmDataType",
        "gcmMissingKey",
        "gcmMissingData",
        "gcmMissingOptions",
        "gcmUnknown",
        "gcmBadAadType",
        "gcmBadEncoding",
        "gcmDecMissingNonce",
        "gcmDecMissingCt",
        "gcmDecMissingTag",
        "gcmDecUnknown",
    ] {
        assert_eq!(
            body["errs"][key], "TypeError",
            "case {key}: {}",
            body["errs"][key]
        );
    }

    for key in [
        "gcmWrongKey",
        "gcmWrongAad",
        "gcmWrongTag",
        "gcmWrongNonce",
        "gcmTampered",
    ] {
        assert_eq!(body["errs"][key], "Error", "case {key}: {}", body["errs"][key]);
    }

    let messages = &body["messages"];
    for key in [
        "gcmWrongKey",
        "gcmWrongAad",
        "gcmWrongTag",
        "gcmWrongNonce",
        "gcmTampered",
        "cbcBadPadding",
    ] {
        assert_eq!(
            messages[key], "decryption failed",
            "case {key}: {}",
            messages[key]
        );
    }
    assert_eq!(messages["cbcBadKey"], "invalid key length");
    assert_eq!(messages["cbcBadKeyDec"], "invalid key length");
    assert_eq!(messages["cbcBadCt"], "invalid ciphertext length");
    for secret in [
        "secret-key-16byt",
        "wrong-key-16byte",
        "SECRET-CBC-KEY-XX",
        "hello gcm",
        "header-data",
        "other-aad",
    ] {
        for (name, message) in messages.as_object().unwrap() {
            let text = message.as_str().unwrap();
            assert!(
                !text.contains(secret),
                "message {name} leaked secret {secret}: {text}"
            );
        }
    }
    runtime.shutdown();
}

fn raw_block_hex() -> &'static str {
    "00112233445566778899aabbccddeeff"
}
