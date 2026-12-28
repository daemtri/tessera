# JS-Registered Go Reverse Proxy Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox syntax.

**Goal:** Add `app.proxy(pattern, config)` static load-stage registration; matching requests are forwarded directly by Go (no goja) with production proxy features.

**Architecture:** New `proxy.go` config parser/validator + route matcher + compiled `proxyRoute`/`proxyUpstreamPool` using `net/http/httputil.ReverseProxy` and custom transports. `runtimeInstance` holds `[]*proxyRoute`; `ServeHTTP` checks proxy table before JS routes/static/notFound; runtime stop/reload stops health check goroutines. Config values may come from JS objects built from `app.settings`.

**Spec:** `docs/superpowers/specs/2026-12-28-js-reverse-proxy-design.md`

## Tasks

### Task 1: Registration, config validation, matching
Files: new `proxy_config.go`, `proxy_test.go`, modify `runtime.go`, `runtime_test.go`.
- `app.proxy(pattern, config)` only loading phase; parse JS object recursively to plain Go values, reject functions/unknown fields/invalid values; compile exact/prefix/regex patterns + methods; duplicate pattern error; expose compiled routes on runtimeInstance.
- Matcher: method filter, exact > longest prefix > regex order; path boundary; `/api/healthz` stays server; proxy checked before JS routes/static/notFound.
- Tests: valid/invalid config, runtime call rejection, matching priority/method, proxy precedence, reload failure keeps old proxy; commit.

### Task 2: Forwarding core (rewrite/headers/errors/TLS)
Files: new `proxy.go`, `proxy_test.go`.
- Build `proxyRoute` handlers using `httputil.ReverseProxy` with custom Rewrite: path strip/regex/add + upstream base path, query remove/set/add, request/response headers set/add/remove, Host/preserveHost, X-Forwarded-*, hop-by-hop removal; errorResponse; logs safe; TLS options CA/SNI/insecure/mTLS; streaming flush; compression gzip config (coordinate outer gzip handler); body limit 413; WebSocket upgrade toggle.
- Tests with httptest upstreams: all rewrite/header/query behaviors, status/body, error response, TLS self-signed/custom CA/mTLS/invalid PEM, WebSocket echo/upgrade, SSE flush, max body, gzip no double compression; commit.

### Task 3: Load balancing, health checks, retries, timeouts, reload
Files: `proxy.go`, `proxy_health.go`, tests.
- Upstream pool: roundRobin/weightedRoundRobin/leastConn/random, backup, active health checks (start initial probe, background ticker, thresholds, expectedStatus, cancel on stop/reload), failover; retries attempts/methods/statuses/backoff with buffered body bounded; connect/response/idle timeouts; request cancellation on client disconnect.
- Tests: algorithms deterministic/statistical where needed, health fail/restore/backup, retry other upstream/backoff/body, non-idempotent default no retry, timeouts, reload stops old health goroutine, direct-Go proof (JS handler counter 0 and blocking JS doesn't affect proxy); full suite; commit.

## Verification
Full tests/vet/build; docs/deploy combined v1.10.0.
