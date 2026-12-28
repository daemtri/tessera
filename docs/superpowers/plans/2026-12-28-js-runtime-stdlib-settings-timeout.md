# JS Runtime Stdlib, Settings and Timeout Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox syntax.

**Goal:** Add `app.settings`, configurable site `runtime_timeout`, and built-in CommonJS modules `http`, `hash`, `crypto`, `jwt`, `url` with operation-context timeout/cancellation.

**Architecture:** `sitegen.go` parses `runtime_timeout`/`settings` into `site.json`; `SiteRuntimeMeta`/registry/runtime propagate timeout/settings and rebuild on changes. Builtins are synthetic CommonJS modules resolved by `moduleLoader` via a registry; `http` uses `runtimeOperation` context and async completion like DB; sync crypto/hash/jwt/url are pure Go helpers.

**Spec:** `docs/superpowers/specs/2026-12-28-js-runtime-stdlib-settings-timeout-design.md`

## Tasks

### Task 1: Settings and runtime_timeout plumbing
Files: `sitegen.go`, `sitegen_test.go`, `runtime.go`, `server.go`, `server_test.go`, `runtime_test.go`.
- `[site] runtime_timeout` optional duration `10ms..10m` default 2s -> `SiteRuntimeMeta.RuntimeTimeoutMs int64 json:"runtime_timeout_ms,omitempty"`; `[site.settings]` arbitrary TOML -> JSON-compatible `map[string]any` `SiteRuntimeMeta.Settings json:"settings,omitempty"`.
- `sitegen.go` validate/parse/serialize; `runtimeConfig` add `Settings map[string]any`, `Timeout` from meta; `siteRuntime.Load` read meta runtime_timeout_ms and settings; registry reuse comparison includes them; watcher reload reads new meta.
- `runtimeInstance` expose deep-frozen `app.settings` (JSON round-trip to goja values, recursive freeze; not writable; available load/handlers). Tests: parse invalid/valid, site.json output, runtime timeout applied (long async fails when 50ms configured), settings frozen/nested/hot reload.
- Commit.

### Task 2: Module loader builtins + http client
Files: `jsrequire.go`, `jsrequire_test.go`, new `js_http.go`, `js_http_test.go`, `async.go`/`runtime.go` integration, tests.
- Extend `moduleLoader` with builtin resolver map; bare names `http/hash/crypto/jwt/url` accepted/cached; unknown bare rejected; relative semantics unchanged; builtins usable load-stage `require`, `http` methods require active operation (throw if load/no op).
- Implement `http.request(url, options)` + get/head/post/put/patch/delete; Promise bridge via existing async operation registry (`newRuntimeOperation`-style task completion? For handlers, attach to current op; use operation context/cancel; inspect async.go runtimeOperation/start async db pattern). Support headers/query/body/JSON auto, timeoutMs capped, redirects (method rules, cross-origin strip auth/cookie, maxRedirects), gzip decompress, TLS options, max request/response bytes, responseEncoding, response object fields; errors safe; no body/header/secret logs.
- Tests: load-stage http rejection, GET/POST/JSON/headers/query, non-2xx resolve, redirects rules, size limits, per-call timeout shorter, site runtime_timeout cancellation, Stop/reload cancel, TLS custom CA/verify, logs redacted; `go test`, commit.

### Task 3: hash/crypto/jwt/url modules
Files: new `js_hash.go`, `js_crypto.go`, `js_jwt.go`, `js_url.go`, tests `js_stdlib_test.go` (or split).
- Implement APIs per spec: hash createHash/createHmac + convenience encodings; crypto random/encoding/timingSafeEqual/AES-CBC/GCM/RSA/ECDSA; jwt sign/verify/decode HS*/RS*/ES* with claims checks and alg none rejection; url parse/format/query/percentEncode.
- Register in builtin map; load-stage accessible; tests standard vectors, roundtrips/tamper, JWT expiry/iss/aud/alg confusion, url helpers; full suite + vet; commit.

## Verification
Full `go test ./... -count=1`, `go vet ./...`, `CGO_ENABLED=0 go build ./...`; docs/deploy combined final.
