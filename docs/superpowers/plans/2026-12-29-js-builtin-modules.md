# JS Built-in Modules Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add `http`, `hash`, `crypto`, `jwt`, and `url` built-ins to the JS site runtime, with a true multi-operation site event loop and cancellable async HTTP.

**Architecture:** Sync built-ins live in `crates/tessera-js/src/builtins/` and are returned by a native builtin loader cached/frozen in the JS prelude. The per-site worker becomes a single-threaded event loop over operation ids, timers, deadlines, and worker events; outbound HTTP runs on a shared Tokio runtime and resolves JS promises via worker events.

**Tech Stack:** Rust edition 2024, Boa 0.22, Tokio, hyper + hyper-rustls + rustls, RustCrypto (md-5/sha1/sha2/hmac/aes/aes-gcm/cbc/rsa/p256/p384/p521), base64/hex, url/form_urlencoded, flate2, x509-parser.

**Spec:** `docs/superpowers/specs/2026-12-29-js-builtin-modules-design.md`

## Global Constraints

- Branch `js-builtin-modules`; do not commit untracked `sites/inkos/`.
- Pure Rust, no environment-variable config, no `unsafe`, no Node/store access except declared imports.
- No logs/errors may contain keys, PEM, JWT tokens, request/response bodies, query strings, Authorization/Cookie, or headers.
- Sync tool input and output ≤ 16 MiB; HTTP bodies default 4 MiB, hard cap 16 MiB; `randomBytes` ≤ 1 MiB; 64 in-flight HTTP requests per site; `runtime_timeout` bounds every operation.
- `require` remains load-stage only; relative module semantics unchanged; builtin module objects are cached per runtime and deeply frozen.
- `app.db` remains synchronous/unchanged; no full database work in this plan.
- Use local loopback test servers only; run `cargo test` and `cargo check --workspace --all-targets` before claiming completion.

## Review Focus

1. A pending Promise from one request/timer must not block other requests/timers, and operation outcomes must not overwrite each other.
2. Operation timeout while an HTTP request is in flight must return 504/log timer timeout, cancel the outbound task, and ignore any late completion.
3. Redirects must preserve 307/308 method+body, rewrite 301/302/303 to GET, strip Authorization/Cookie across origins, and enforce gzip/limit/busy/timeout error codes.
4. Error and log paths must never leak secrets from malformed crypto/JWT/URL/HTTP input or TLS config.
5. `http` called at load stage must throw; sync modules must work at load stage; reload/shutdown lifecycle must match host semantics and never let old callbacks affect new requests.

---

### Task 1: Builtin Loader, Encoding Core, and `hash`

**Files:**
- Create: `crates/tessera-js/src/builtins/mod.rs`
- Create: `crates/tessera-js/src/builtins/encoding.rs`
- Create: `crates/tessera-js/src/builtins/hash.rs`
- Create: `crates/tessera-js/tests/builtins_hash.rs`
- Modify: `crates/tessera-js/Cargo.toml`, `crates/tessera-js/src/lib.rs`, `crates/tessera-js/src/module.rs`, `crates/tessera-js/src/context.rs`

**Interfaces:**
- Consumes: existing `require`/prelude/`install_natives` flow.
- Produces:
  - `builtins::load(name: &str, context: &mut Context) -> JsResult<JsValue>` (unknown name returns a safe `Error`).
  - `builtins::type_error(message: &str) -> JsError` and `builtins::error(message: &str) -> JsError`.
  - `encoding::{Encoding, MAX_SYNC_BYTES, check_sync_size}`; `Encoding::{parse(&str, &str) -> JsResult<Self>, decode(self, &str, &str) -> JsResult<Vec<u8>>, encode(self, &[u8], &str) -> JsResult<String>}`.
  - `hash::{digest_bytes(algorithm: &str, data: &[u8]) -> Result<Vec<u8>, String>, hmac_bytes(algorithm: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String>}` (used later by JWT).
  - Native global `__tessera_load_builtin(name)`; JS `makeRequire` uses it for non-relative names, caches in `builtinCache`, and applies existing `deepFreeze`.

- [ ] **Step 1: Write the failing tests** in `crates/tessera-js/tests/builtins_hash.rs` (using `mod common; use common::*;`):
  - `builtin_hash_loads_caches_freezes_and_matches_vectors`: site calls `var h = require("hash")`; route returns `same: h === require("hash")`, `frozen: Object.isFrozen(h)`, `atLoad: h.digest("sha256","abc")`, digests for `"abc"`:
    - md5 `900150983cd24fb0d6963f7d28e17f72`
    - sha1 `a9993e364706816aba3e25717850c26c9cd0d89d`
    - sha256 `ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad`
    - sha384 `cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7`
    - sha512 `ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f`
    - `hmac("sha256","key","The quick brown fox jumps over the lazy dog")` = `f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8`
    - base64/base64url outputs equal Rust `base64` encodings of the known sha256 bytes.
  - `hash_rejects_bad_arguments_and_unknown_builtins`: invalid algorithm/data/options throw `TypeError`, invalid hex returns `Error`, `require("fs")` fails site load, and existing relative `require` still loads.
- [ ] **Step 2: Run failing test**

Run: `cargo test -p tessera-js --test builtins_hash`
Expected: FAIL (unknown module / missing test target).

- [ ] **Step 3: Implement**
  - Add direct deps in `tessera-js/Cargo.toml`: `base64.workspace = true`, `hmac.workspace = true`, `sha1.workspace = true`, `sha2 = "0.10"`, `hex = "0.4"`, `md-5 = "0.10"`.
  - Implement strict encoding conversion per spec §2.2, size/UTF-8 validation, and shared error helpers.
  - Implement `hash.digest` / `hash.hmac` native functions using Boa objects/functions; option resolution ignores `undefined`/`null`, rejects unknown fields.
  - Register `__tessera_load_builtin` in `install_natives`; pass it into the prelude closure, cache loaded objects, `deepFreeze` before caching, and delete the native global after boot.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test builtins_hash && cargo test -p tessera-js --test js_core`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/lib.rs crates/tessera-js/src/module.rs crates/tessera-js/src/context.rs crates/tessera-js/src/builtins crates/tessera-js/tests/builtins_hash.rs
git commit -m "feat(js): add builtin loader and hash module"
```

---

### Task 2: `crypto` Core, Encoding, Random, and AES

**Files:**
- Create: `crates/tessera-js/src/builtins/crypto/mod.rs`
- Create: `crates/tessera-js/src/builtins/crypto/aes.rs`
- Create: `crates/tessera-js/tests/builtins_crypto.rs`
- Modify: `crates/tessera-js/src/builtins/mod.rs`, `crates/tessera-js/Cargo.toml`

**Interfaces:**
- Consumes: `builtins::{type_error, error}`, `encoding::Encoding`, `encoding::MAX_SYNC_BYTES`.
- Produces: `crypto::build(context: &mut Context) -> JsResult<JsValue>` exposing `encode`, `decode`, `randomBytes`, `randomUUID`, `timingSafeEqual`, and `aes.{cbc,gcm}.{encrypt,decrypt}`; `aes::build(context) -> JsResult<JsValue>`.

- [ ] **Step 1: Write the failing tests** in `builtins_crypto.rs`:
  - `crypto_encoding_random_and_timing_safe_equal`: `encode("hi",{outputEncoding:"base64"})==="aGk="`, base64url `"aGk"`, hex `"6869"`, roundtrip decode, invalid encodings/unknown fields throw; hex `"ff"` decoded to utf8 throws; `randomBytes(8)` hex length 16, base64 decode length 8, utf8 option rejected, `length` bounds; UUID matches v4 regex; `timingSafeEqual` equal/different/length-mismatch cases.
  - `crypto_aes_cbc_and_gcm_roundtrip_and_errors`: NIST AES-128-CBC no-padding vector key `2b7e151628aed2a6abf7158809cf4f3c`, iv `000102030405060708090a0b0c0d0e0f`, data `6bc1bee22e409f96e93d7e117393172a` -> `7649abac8119b246cee98e9b12e9197d`; padding roundtrip key `secret-key-16byt`, iv `0123456789abcdef`, data `hello`; bad key/iv/padding/size throw; GCM encrypt/decrypt with AAD roundtrip, decoded nonce length 12/tag 16, wrong AAD/tag/key/nonce length throw generic errors; errors must not contain key/data/AAD.
- [ ] **Step 2: Run failing test**

Run: `cargo test -p tessera-js --test builtins_crypto`
Expected: FAIL (unknown builtin).

- [ ] **Step 3: Implement**
  - Add direct deps: `aes = "0.8"`, `aes-gcm = "0.10"`, `cbc = "0.2"`, `rand.workspace = true`.
  - Implement options/object loading with defaults exactly as spec §4.1/§4.2; reject unknown fields and non-plain objects; random source from `rand::rngs::OsRng`.
  - AES-CBC with PKCS#7 validation; AES-GCM fixed 12-byte nonce and 16-byte tag; map all decrypt/auth failures to generic safe messages.
  - Wire `"crypto"` in `builtins::load`.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test builtins_crypto`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/builtins/mod.rs crates/tessera-js/src/builtins/crypto crates/tessera-js/tests/builtins_crypto.rs
git commit -m "feat(js): add crypto encoding and AES builtins"
```

---

### Task 3: `url` Module

**Files:**
- Create: `crates/tessera-js/src/builtins/url.rs`
- Create: `crates/tessera-js/tests/builtins_url.rs`
- Modify: `crates/tessera-js/src/builtins/mod.rs`, `crates/tessera-js/Cargo.toml`

**Interfaces:**
- Consumes: `builtins::{type_error, error}`.
- Produces: `url::build(context: &mut Context) -> JsResult<JsValue>` with `parse`, `format`, `encodeQuery`, `decodeQuery`, `percentEncode`.

- [ ] **Step 1: Write failing tests** in `builtins_url.rs`:
  - `url_parse_format_and_ipv6_roundtrip`: parse `https://API.Example.com:8443/a%20b?x=1&x=2&y=a+b%20c#frag%20x` -> `protocol:"https:"`, `hostname:"api.example.com"`, `port:"8443"`, `host:"api.example.com:8443"`, `pathname:"/a%20b"`, `search:"?x=1&x=2&y=a+b%20c"`, `query:{x:["1","2"],y:"a b c"}`, `hash:"#frag%20x"`; parse IPv6 `http://[::1]:8080/` -> hostname `::1`, host `[::1]:8080`; `format(parse(...))` roundtrip; `format` with host/hostname/port/query/search/hash works; invalid URL/parts throw.
  - `url_query_and_percent_encode`: `encodeQuery({b:"x y", a:["1","2"], n:3, skip:null}) === "a=1&a=2&b=x+y&n=3"`; `decodeQuery("?a=1&a=2&b=x+y%20z")`; invalid `%ZZ` throws; nested value/function throws; `percentEncode("a b*c~!") === "a%20b%2Ac~%21"`; `encodeQuery` output decodes back.
- [ ] **Step 2: Run failing test**

Run: `cargo test -p tessera-js --test builtins_url`
Expected: FAIL.

- [ ] **Step 3: Implement**
  - Add `percent-encoding.workspace = true`; use `url::Url`/`url::form_urlencoded` plus a strict percent decoder for `decodeQuery`.
  - Build fields exactly per spec §6; sort `encodeQuery` keys; normalize `format` prefixes and validate final URL.
  - Wire `"url"` in `builtins::load`.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test builtins_url`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/builtins/mod.rs crates/tessera-js/src/builtins/url.rs crates/tessera-js/tests/builtins_url.rs
git commit -m "feat(js): add url builtin module"
```

---

### Task 4: `crypto` RSA and ECDSA

**Files:**
- Create: `crates/tessera-js/src/builtins/crypto/rsa.rs`
- Create: `crates/tessera-js/src/builtins/crypto/ecdsa.rs`
- Modify: `crates/tessera-js/src/builtins/crypto/mod.rs`, `crates/tessera-js/Cargo.toml`
- Create: `crates/tessera-js/tests/builtins_crypto_asym.rs`
- Modify: `crates/tessera-js/tests/common/mod.rs`

**Interfaces:**
- Consumes: crypto PEM/key rules, `builtins::{type_error, error}`.
- Produces:
  - `crypto.rsa::{RsaHash, sign, verify}` with `RsaHash::{Sha256, Sha384, Sha512}`, `sign(RsaHash, &str, &[u8]) -> Result<Vec<u8>, String>`, `verify(RsaHash, &str, &[u8], &[u8]) -> Result<bool, String>`.
  - `crypto.ecdsa::{EcAlgorithm, EcSignatureFormat, sign, verify}` with `EcAlgorithm::{Es256, Es384, Es512}`, `EcSignatureFormat::{Ieee, Der}`, `sign(EcAlgorithm, &str, &[u8], EcSignatureFormat) -> Result<Vec<u8>, String>`, `verify(EcAlgorithm, &str, &[u8], &[u8], EcSignatureFormat) -> Result<bool, String>`.
  - Test helpers in `tests/common/mod.rs`: `TestKeyPair { private_pem, public_pem }`, `rsa_keypair()`, `ec_keypair("ES256"|"ES384"|"ES512")` (cached/static is fine).

- [ ] **Step 1: Write failing tests** in `builtins_crypto_asym.rs`:
  - `crypto_rsa_sign_verify_algorithms_and_key_formats`: for RSA-SHA256/384/512 sign `data` and verify with public key; tampered data/signature returns false; PKCS#1 and PKCS#8 private keys, PKCS#1/PKIX/certificate public keys work; wrong algorithm/id or malformed PEM throws without PEM content; RSA-SHA1 unsupported.
  - `crypto_ecdsa_sign_verify_formats_and_curve_errors`: ES256/384/512 IEEE signatures verify (length 64/96/132 bytes); DER roundtrip; tampered signature/truncated DER returns false; wrong curve/key pair throws; config errors throw; error messages do not contain PEM/key material.
- [ ] **Step 2: Run failing test**

Run: `cargo test -p tessera-js --test builtins_crypto_asym`
Expected: FAIL.

- [ ] **Step 3: Implement**
  - Add deps: `rsa = "0.9"`, `p256 = "0.14"`, `p384 = "0.14"`, `p521 = "0.14"`, `x509-parser.workspace = true`; add compatible rand_core adapters as required by these crates; add dev-dep `rcgen.workspace = true` if generating certificate fixtures.
  - Parse PEM blocks by label; support private PKCS#1/PKCS#8 or SEC1/PKCS#8, public PKCS#1/PKIX/certificate; enforce curve match; signing/verification per spec §4.3/§4.4; errors as safe `String` mapping to JS `Error`.
  - Build `rsa` and `ecdsa` subnamespaces in `crypto::build`; options validation per spec.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test builtins_crypto_asym && cargo test -p tessera-js --test builtins_crypto`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/builtins/crypto crates/tessera-js/tests/common/mod.rs crates/tessera-js/tests/builtins_crypto_asym.rs
git commit -m "feat(js): add RSA and ECDSA crypto builtins"
```

---

### Task 5: `jwt` Module

**Files:**
- Create: `crates/tessera-js/src/builtins/jwt.rs`
- Create: `crates/tessera-js/tests/builtins_jwt.rs`
- Modify: `crates/tessera-js/src/builtins/mod.rs`

**Interfaces:**
- Consumes: `hash::hmac_bytes`; `crypto::rsa::{RsaHash, sign, verify}`; `crypto::ecdsa::{EcAlgorithm, EcSignatureFormat, sign, verify}`.
- Produces: `jwt::build(context: &mut Context) -> JsResult<JsValue>` with `sign`, `verify`, `decode`.

- [ ] **Step 1: Write failing tests** in `builtins_jwt.rs`:
  - `jwt_hs_sign_verify_decode_and_claims`: HS256 sign with payload `{sub:"u1",role:"admin"}` and options `{expiresIn:"1h", notBefore:0, issuer:"iss", audience:["app"], subject:"u1", header:{kid:"k1"}}`; verify with `{algorithms:["HS256"],issuer:"iss",audience:"app"}` returns claims; header has `alg:"HS256",typ:"JWT",kid:"k1"`; `decode` default returns payload and `{complete:true}` returns header/payload/signature; default verify allows HS256; `algorithms:["HS512"]` rejects; unknown option/algorithm throws.
  - `jwt_rs_es_algorithms_and_time_validation`: RS256/384/512 and ES256/384/512 sign/verify with test keypairs; expired `exp` rejects and `clockToleranceSeconds` allows within tolerance; future `nbf` rejects/allows with tolerance; issuer/audience mismatch and non-numeric `exp` reject; ES token verify rejects wrong curve; all errors safe (no token/key contents).
  - `jwt_rejects_algorithm_confusion_none_and_malformed`: verify `none` header or unsupported alg; HS token with PEM public key rejected; 2-part/4-part/bad base64/non-object header/payload rejected; decode still parses an unknown-alg token but rejects malformed signature/JSON; top-level array payload sign throws `TypeError`; `keyEncoding` with RS throws.
- [ ] **Step 2: Run failing test**

Run: `cargo test -p tessera-js --test builtins_jwt`
Expected: FAIL.

- [ ] **Step 3: Implement**
  - Build header/payload JSON with `serde_json`; base64url no padding; strict token parsing; canonical uppercase `alg`; default verify `algorithms=["HS256"]`; constant-time HMAC; claim checks per spec §5; duration parser for integer seconds or `<n><s|m|h|d>` sequences.
  - Convert JS payload/options via strict Boa value checks; return JS objects; safe error strings only; reject PEM-looking/empty HS keys; RS/ES use `keyEncoding` rejection.
  - Wire `"jwt"` in `builtins::load`.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test builtins_jwt`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src/builtins/mod.rs crates/tessera-js/src/builtins/jwt.rs crates/tessera-js/tests/builtins_jwt.rs
git commit -m "feat(js): add jwt builtin module"
```

---

### Task 6: Multi-Operation Site Event Loop

**Files:**
- Modify: `crates/tessera-js/src/worker.rs`, `crates/tessera-js/src/context.rs`, `crates/tessera-js/src/module.rs`
- Create: `crates/tessera-js/tests/event_loop.rs`

**Interfaces:**
- Consumes: existing prelude `dispatch`/`dispatchNotFound`/`runTimer`/outcome/DeadlineGuard/static fallback/timer collection.
- Produces:
  - `worker::WorkerEvent` (`Request { req, reply }`, `Shutdown`) and `mpsc::Sender<WorkerEvent>` stored in `HostState` for later HTTP completion events.
  - `HostState.current_op: Cell<Option<u64>>` set to the active operation id while executing its JS callback/continuation.
  - Prelude functions `__tessera_dispatch(opId, method, path, ctxJson)`, `__tessera_dispatch_not_found(opId, ctxJson)`, `__tessera_run_timer(opId, timerIndex)`, and `__tessera_take_outcome(opId)` with per-operation outcome storage.
  - `JsEngine::run(self, rx: mpsc::Receiver<WorkerEvent>)` owning the site event loop; `worker::spawn` loads engine, sends init result, then runs loop. `JsHandle::handle` awaits its oneshot; `JsHandle::shutdown` posts `Shutdown`.

- [ ] **Step 1: Write failing tests** in `event_loop.rs`:
  - `pending_requests_and_timers_interleave_without_outcome_clobber`: site with `slots=[]`, `app.every(10, () => { var fn=slots.shift(); if (fn) fn(); })`, `/slow` returns `new Promise(r => slots.push(() => r({slow: ctx.query.id})))`, `/fast` returns `{fast:true}`, `/pending` returns `{n:slots.length}`. Spawn two `/slow?id=a`/`id=b` requests, poll `/pending` until n==2 (fails/times out under old serial worker), call `/fast` and assert fast completes quickly, then both slow requests resolve OK with distinct ids.
  - `async_not_found_static_fallback_and_errors`: static file serves; `app.notFound(async function(ctx){ await Promise.resolve(); return ctx.text(404,"nf:"+ctx.path); })` returns 404; existing throwing route still 500; pending request timeout `runtime_timeout=50ms` yields `RuntimeError::Timeout` and worker recovers.
  - `timers_are_serial_and_timeout_continues_scheduling`: timer callback marks active/overlap and first invocation returns pending promise; while pending, `/state` shows `started==1, overlaps==0`; `/release` resolves it; later state shows `started>=2, finished>=1, overlaps==0`. Separate runtime with timeout 40ms where first timer run returns never-resolving promise and later runs succeed: after 150ms `/state` shows run count ≥1 (later scheduling continues).
  - `shutdown_cancels_pending_operations`: pending Promise request future returns `Err(RuntimeError::Unavailable(_))` quickly after `runtime.shutdown()`.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --test event_loop`
Expected: FAIL on concurrency tests (old worker blocks in `handle`).

- [ ] **Step 3: Implement**
  - Refactor prelude outcome storage to keyed operation ids; pass op id through dispatch/notFound/timer; remove single `generation`/global outcome reliance while preserving response conversion and error semantics.
  - Add operation state machine in `context.rs`: Request (initial dispatch, static fallback, notFound, pending/outcome), Timer (serial start, pending/outcome, next due after completion), deadlines, reply senders, cancellation of ops on shutdown. Use event channel + `recv_timeout(next wake)`; drain promise jobs under `DeadlineGuard` after each JS invocation; clear `HostState.current_op` between events and set before callbacks/continuations.
  - Keep timer `next_due` calculation after callback completion; enforce single active timer callback per site; process static serving before dropping request data; on channel disconnect with no active ops exit worker; on `Shutdown` cancel ops/drop replies/exit.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test event_loop && cargo test -p tessera-js`
Expected: PASS (all existing JS tests too).

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/src/worker.rs crates/tessera-js/src/context.rs crates/tessera-js/src/module.rs crates/tessera-js/tests/event_loop.rs
git commit -m "refactor(js): run site operations on async event loop"
```

---

### Task 7: HTTP Client Engine

**Files:**
- Create: `crates/tessera-js/src/builtins/http_client.rs`
- Modify: `crates/tessera-js/src/builtins/mod.rs`, `crates/tessera-js/Cargo.toml`

**Interfaces:**
- Consumes: nothing from JS; pure async primitives.
- Produces:
  - `TlsSettings { insecure_skip_verify, server_name, ca_pem, client_cert_pem, client_key_pem }` with `compile(&self) -> Result<CompiledTls, String>`; `CompiledTls` is a cloneable internal struct holding the compiled rustls `ClientConfig` and optional fixed `ServerName`, with redacted `Debug`.
  - `ResponseType::{Text, Base64}`; `HttpRequestSpec { url, method, headers, body, timeout, follow_redirects, max_redirects, max_response_bytes, decompress, response_type, tls: Option<CompiledTls> }`; `HttpResponseData { status, ok, url, headers: Vec<(String,String)>, body, bytes }`.
  - `HttpErrorCode::{Timeout, Cancelled, Network, Tls, Redirect, TooLarge, Protocol, Busy}` with `as_str() -> &'static str`; `HttpTaskError { code, message: &'static str }`.
  - `async fn execute(spec: HttpRequestSpec, cancel: tokio_util::sync::CancellationToken) -> Result<HttpResponseData, HttpTaskError>`.
- [ ] **Step 1: Write failing unit tests** in `http_client.rs` `#[cfg(test)] mod tests` (local axum/TLS servers):
  - `methods_headers_body_and_non_2xx`: GET/POST/PUT/HEAD/OPTIONS, body bytes, repeated response headers joined with `, `, 404 resolves with `ok=false`, base64 response/`bytes` count.
  - `redirects_preserve_or_rewrite_and_strip_sensitive_headers`: 302 POST->GET clears body/Content-Type/Length; 307 preserves method+body; relative Location; cross-origin strips `authorization`/`cookie`/`proxy-authorization` while same-origin keeps; `follow_redirects=false` returns 3xx; limit exceeded -> `HttpErrorCode::Redirect`.
  - `gzip_empty_gzip_limits_and_decompress_false`: gzip body decodes; empty gzip body is empty; decompressed > max -> `TooLarge`; decompress=false leaves raw bytes; protocol errors map `Protocol`.
  - `timeout_cancel_and_error_codes`: delayed response with timeout -> `Timeout`; canceled token -> `Cancelled`; closed port -> `Network`; self-signed TLS -> `Tls`; custom CA + serverName success; mTLS success/missing client cert failure; invalid PEM compile error does not contain PEM.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --lib http_client`
Expected: FAIL (module missing).

- [ ] **Step 3: Implement**
  - Add deps: `futures-util`, `http-body-util`, `hyper`, `hyper-rustls`, `hyper-util`, `rustls`, `rustls-pemfile`, `rustls-pki-types`, `webpki-roots`, `flate2`, `tokio-util`, `percent-encoding` (workspace deps as applicable); dev-deps `axum`, `rcgen`, `tokio-rustls`.
  - Implement TLS compile adapted from `tessera-proxy/src/tls.rs` (TLS 1.2+, custom roots appended to webpki roots, insecure verifier, client auth, serverName); build hyper client per request with `FixedServerNameResolver` when set.
  - Implement manual redirect loop, header filtering/stripping, 301/302/303 rewrite, 307/308 body replay, streaming response read with limit and gzip decompression limit, timeout/select on cancel token, safe error mapping.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --lib http_client`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/builtins/mod.rs crates/tessera-js/src/builtins/http_client.rs
git commit -m "feat(js): add async HTTP client primitive"
```

---

### Task 8: `http` JS Module and Event Loop Bridge

**Files:**
- Create: `crates/tessera-js/src/builtins/http.rs`
- Create: `crates/tessera-js/tests/builtins_http.rs`
- Create: `crates/tessera-js/tests/builtins_redaction.rs`
- Modify: `crates/tessera-js/src/builtins/mod.rs`, `crates/tessera-js/src/context.rs`, `crates/tessera-js/src/module.rs`, `crates/tessera-js/src/worker.rs`, `crates/tessera-js/Cargo.toml`
- Modify: `crates/tessera-js/tests/common/mod.rs` (if shared HTTP/TLS server helpers needed)

**Interfaces:**
- Consumes: `WorkerEvent`, `HostState.current_op`, event loop operations, `http_client::{execute, HttpRequestSpec, HttpResponseData, HttpTaskError, TlsSettings, ResponseType}`, `url` query helpers.
- Produces:
  - `http::build(context: &mut Context) -> JsResult<JsValue>` with `request/get/head/post/put/patch/delete`.
  - `WorkerEvent::HttpComplete(HttpCompletion)` where `HttpCompletion { op_id: u64, request_id: u64, result: Result<HttpResponseData, HttpTaskError> }` (or equivalent safe serializable struct).
  - HostState fields for current operation cancel token and in-flight count; per-op `CancellationToken`; shared lazy Tokio runtime; prelude pending resolver registry + completion function.

- [ ] **Step 1: Write failing tests**:
  - In `builtins_http.rs`:
    - `http_request_options_response_and_load_stage`: sync validation (bad URL/userinfo/unknown option/forbidden headers/CRLF/body over maxRequestBytes/shorthand with method) throws; `http` load-stage call fails site load while all 5 builtins are cached/frozen (`require(x) === require(x)`, `Object.isFrozen`); GET/POST JSON auto Content-Type, query override, multi headers, response fields, base64/bytes, non-2xx resolve.
    - `http_redirects_gzip_limits_and_timeouts`: 302/307 behavior through JS, cross-origin header stripping, follow false, max redirects code `HTTP_REDIRECT`, gzip + empty gzip + decompressed limit `HTTP_TOO_LARGE`, `timeoutMs` catchable `HTTP_TIMEOUT`, operation timeout gives 504 and late completion does not run JS (`after` counter stays 0).
    - `http_tls_options_and_busy_limit`: self-signed -> `HTTP_TLS`; custom CA + serverName succeeds; mTLS; invalid PEM throws without PEM content; 65 concurrent slow requests yield exactly one `HTTP_BUSY` and later requests succeed after slots release.
  - In `event_loop.rs` add `http_requests_pending_allow_timers_and_other_requests`: slow upstream request pending; timer triggers and `/fast` completes while slow still pending; slow then completes.
  - In `builtins_redaction.rs` (single test with global tracing subscriber writer): uncaught HTTP failure with URL query token, Authorization header, body secret, plus uncaught JWT/crypto errors with secret key/token; logs contain safe error summary but none of the secret markers.
- [ ] **Step 2: Run failing tests**

Run: `cargo test -p tessera-js --test builtins_http --test builtins_redaction --test event_loop`
Expected: FAIL.

- [ ] **Step 3: Implement**
  - Native `http` methods: check active current op, synchronously parse/validate URL/options/headers/query/body/shorthand, compile TLS, enforce sizes/bounds, create pending JS Promise with resolvers registered in JS-side registry keyed request id, increment in-flight count; spawn task on shared runtime with op cancel token and timeout, send `HttpComplete` to event channel.
  - Worker loop handles `HttpComplete`: ignore inactive op; set current op/cancel, invoke JS completion resolver with safe result/error payload, drain jobs under deadline guard, advance/or complete op, clear current op; decrement in-flight count on completion/cancel; cancel op token on op finish/timeout/shutdown and drop dangling requests.
  - Build query override/encoding and body JSON serialization per spec §7.2/§7.4; ensure `http` errors carry `.code`; map sync errors to TypeError/Error; ensure event loop shutdown cancels tokens and exits promptly; keep old-runtime drain behavior for host reload (no forced cancellation on lease replacement).
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-js --test builtins_http --test builtins_redaction --test event_loop && cargo test -p tessera-js`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-js/Cargo.toml Cargo.lock crates/tessera-js/src/builtins crates/tessera-js/src/context.rs crates/tessera-js/src/module.rs crates/tessera-js/src/worker.rs crates/tessera-js/tests/common crates/tessera-js/tests/builtins_http.rs crates/tessera-js/tests/builtins_redaction.rs crates/tessera-js/tests/event_loop.rs
git commit -m "feat(js): expose async http builtin and event bridge"
```

---

### Task 9: Host Reload and Shutdown Integration

**Files:**
- Create: `crates/tessera-host/tests/host_js_builtins.rs`
- Modify: `crates/tessera-host/Cargo.toml` only if local server test deps are missing (use existing workspace deps).

**Interfaces:**
- Consumes: `tessera_host::build_host`, existing host test helpers pattern (`write_site`, `host_config`, `send`), JS `http` builtin.

- [ ] **Step 1: Write failing test** in `host_js_builtins.rs`:
  - `js_http_reload_switches_new_requests_and_drains_inflight`: local axum upstream `/slow` sleeps 150ms returns `slow`, `/fast` returns `fast`; site.toml sets `[settings] upstream = "<upstream-url>"`; `index.js` uses `var http=require("http"); app.get("/api/up", async function(ctx){ var r=await http.get(app.settings.upstream+ctx.query.p); return ctx.text(r.status, "v1:"+r.body); });`. Assert `/api/up?p=/fast` -> `v1:fast`; start slow in-flight request; rewrite `index.js` with `v2:` prefix and `wait_for_body` `/api/up?p=/fast` -> `v2:fast`; old in-flight finishes `v1:slow` on old runtime; rewrite invalid JS and verify old runtime keeps serving `v2:fast`; start another slow request and call `host.shutdown()`, assert it finishes quickly with 503 (not waiting full upstream delay).
- [ ] **Step 2: Run failing test**

Run: `cargo test -p tessera-host --test host_js_builtins`
Expected: FAIL or timeout before implementation (old host test with builtin absent).

- [ ] **Step 3: Implement**
  - No production changes expected if Tasks 6–8 match interfaces; adjust only test helpers needed (site.toml setting, local upstream). If host lifecycle exposes an issue, fix it in `tessera-js`/`tessera-host` without changing replacement drain semantics.
- [ ] **Step 4: Verify**

Run: `cargo test -p tessera-host --test host_js_builtins`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-host/tests/host_js_builtins.rs crates/tessera-host/Cargo.toml Cargo.lock
git commit -m "test(host): verify JS builtin reload and shutdown lifecycle"
```

---

### Task 10: README Documentation and Full Verification

**Files:**
- Modify: `README.md`

**Interfaces:**
- Consumes: final APIs/semantics from Tasks 1–9.
- Produces: documented module APIs/examples/limits/errors and updated limitations.

- [ ] **Step 1: Update README**
  - In JS modules/limits section add `### JS 内置模块` documenting `require("http"|"hash"|"crypto"|"jwt"|"url")` with concise examples for each module, encoding rules, error behavior (`http` `.code` list), size/timeout/concurrency limits, TLS/redirect/redaction rules, load-stage restrictions, and builtin caching/freeze.
  - Update the “尚未提供内置模块” line to remove builtin modules while retaining complete `app.db`/MySQL/PostgreSQL limitation; update security limitations to state builtins exist and full DB remains follow-up.
- [ ] **Step 2: Verify docs match tests/spec**

Run: `rg -n "尚未提供内置模块|app\.db|内置模块|HTTP_BUSY|MAX_SYNC" README.md docs/superpowers/specs/2026-12-29-js-builtin-modules-design.md`
Expected: no stale claim that built-in modules are missing; all documented names/limits match spec.

- [ ] **Step 3: Run full verification**

Run: `cargo test --workspace`
Expected: all tests PASS, no warnings that fail CI conventions.

Run: `cargo check --workspace --all-targets`
Expected: PASS with no errors.

Run: `git status --short --branch`
Expected: only README.md modified before commit; `sites/inkos/` remains untracked and untouched.

- [ ] **Step 4: Commit**

```bash
git add README.md
git commit -m "docs: document JS builtin modules"
```

---

## Plan Self-Review Notes

- Spec coverage: module loading/caching/freeze (Task 1), hash (1), crypto encodings/random/AES/asym (2/4), url (3), jwt (5), event loop/timers/deadlines (6), HTTP client primitives/TLS/redirect/gzip/limits (7), HTTP JS module/bridge/cancellation/redaction (8), host reload/shutdown (9), README/verification (10).
- Deliberate correction from spec review: host reload replacement drains old in-flight request on the old runtime; shutdown cancels immediately (updated spec commit `62c613c` and Task 9).
- All later task interfaces depend only on names defined in earlier Interfaces blocks; `hash`/`rsa`/`ecdsa` internal helpers are introduced before JWT uses them.
