# Reverse Proxy (`app.proxy`) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add full-featured `app.proxy(pattern, config)` reverse proxy support to the Rust Tessera host, bypassing JS execution and matching old Go behavior.

**Architecture:** A new `tessera-proxy` crate parses/compiles proxy configs, matches routes, balances/health-checks upstreams, and forwards HTTP/Upgrade traffic using Hyper 1 + rustls. `tessera-js` registers compiled tables during load; `tessera-host` intercepts matched requests before reading the JS body or invoking the runtime.

**Tech Stack:** Rust 2024, Tokio, Axum 0.8, Hyper 1, hyper-util, hyper-rustls, rustls (ring), rustc-hash-free std collections, regex, url, rand, Boa 0.22.

**Spec:** `docs/superpowers/specs/2026-12-28-rust-rewrite-phase3-reverse-proxy-design.md`

## Global Constraints

- Single pure-Rust binary; no Go/CGO; no reqwest in `tessera-proxy`.
- Do not read configuration/credentials from environment variables; no changes to `config.toml` or `site.toml` formats.
- Never log request/response bodies, query strings, Authorization/Cookie headers, TLS private keys, or PEM material; redact sensitive config in `Debug`/error messages.
- Proxy exists only on JS sites; Wasm `SiteRuntime` default behavior must remain unchanged.
- Preserve existing `/api/healthz`, HTTPS redirect, static file, JS runtime, and phase 4 SSL behavior.
- Rustls uses the `ring` provider and webpki roots; no default aws-lc feature pull-in.
- All millisecond values validated before conversion to `Duration`; overflow or invalid values fail config compilation.
- Existing tests must keep passing; run `cargo test --workspace` before final delivery.
- Work on `main`; do not deploy to production in this phase.

## Review Focus

- Chunked/streaming request bodies exceeding `maxBodyBytes` without `Content-Length`: upstream must never receive more than the limit; client must receive `413` JSON and the request must finish without hanging.
- Client disconnect while waiting for upstream headers/body or during Upgrade: upstream request/body/tunnel must be canceled and inflight/guard resources released promptly.
- Hot reload with an in-flight SSE/WebSocket/slow proxy request: old health checks stop, new requests use the new table, old in-flight request finishes with old rules, and failed reload preserves the old proxy.
- TLS edge cases: invalid or mismatched PEM, custom CA with wrong `serverName`, mTLS missing client cert, self-signed rejection, and `insecureSkipVerify`; errors/logs must not leak key/PEM text.
- Path/header smuggling: decoded `..`, `%2e%2e`, `%5c`, invalid percent encoding, `Connection`-listed hop headers, Host override/preserveHost, and SSE/gzip no-double-compression behavior.

---

### Task 1: Workspace Setup, Proxy Config Parser, and TLS Compilation

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/tessera-proxy/Cargo.toml`
- Create: `crates/tessera-proxy/src/lib.rs`
- Create: `crates/tessera-proxy/src/config.rs`
- Create: `crates/tessera-proxy/src/tls.rs`
- Create: `crates/tessera-proxy/src/table.rs`
- Create: `crates/tessera-proxy/src/route.rs`
- Modify: `Cargo.lock`

**Interfaces:**
- Produces: `ProxyError`, `ProxyTableBuilder::{new, register, finish}`, minimal `ProxyTable`, `ProxyRoute::{new, pattern, handle}`.
- Produces internal config types used by later tasks: `ProxyConfig`, `UpstreamConfig { url: Url, base_path: String, weight: u32, backup: bool }`, `HealthCheckConfig`, `RewriteConfig`, `QueryRules`, `HeaderRules`, `TimeoutConfig`, `RetryConfig`, `TlsRuntime`, `StreamingConfig`, `ErrorResponseConfig`.
- `TlsRuntime` produces `client_config: Arc<rustls::ClientConfig>` (empty ALPN) and `h1_config(&self) -> Arc<ClientConfig>` (ALPN `http/1.1`), and stores `server_name: Option<ServerName<'static>>`.

- [ ] **Step 1: Add workspace dependencies and crate manifest**

Add to root `[workspace.dependencies]`: `http-body = "1"`, `hyper = { version = "1", features = ["client", "http1", "http2", "server"] }`, `hyper-rustls = { version = "0.27", default-features = false, features = ["http1", "http2", "ring", "tls12", "webpki-tokio"] }`, `hyper-util = { version = "0.1", features = ["client-legacy", "http1", "http2", "server-auto", "service", "tokio"] }`, `regex = "1"`, `rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }`, `rustls-pemfile = "2"`, `tokio-rustls = { version = "0.26", default-features = false, features = ["tls12"] }`, `webpki-roots = "1"`, `flate2 = "1"`.

Create `crates/tessera-proxy/Cargo.toml` with workspace deps from the spec (including normal dependency `tower` for the connect-timeout `Service<Uri>` wrapper), plus dev-deps `rcgen`, `tempfile`, `tracing-subscriber`. Initially `lib.rs` declares `mod config; mod route; mod table; mod tls;` and re-exports `ProxyError`, `ProxyTable`, `ProxyTableBuilder`, `ProxyRoute`.

- [ ] **Step 2: Write failing config/TLS unit tests**

In `src/config.rs` `#[cfg(test)] mod tests`, write tests:
- `minimal_config_uses_documented_defaults`: parse `{"upstreams":["http://127.0.0.1:9001"]}` as pattern `/api`, assert match prefix, methods None, LB weightedRoundRobin, timeouts 5000/30000/60000ms, retry attempts 1 + GET/HEAD/OPTIONS + 502/503/504, websocket true, flush -1, gzip false, maxBodyBytes 10 MiB, errorResponse 502/"Bad Gateway", health disabled unless object provided.
- `health_check_object_enables_with_defaults`: `{"upstreams":["http://127.0.0.1:9001"],"healthCheck":{}}` => enabled true, path `/`, 5000/2000, 3/2, expectedStatus None; explicit `enabled:false` disables.
- `rejects_invalid_configs_with_field_errors`: table-driven cases asserting error substrings from old validation tests: bad pattern, unknown top/nested field (`未知字段`), missing/empty upstreams (`upstreams`), ftp/userinfo/query/fragment URL, weight 0, bad match, invalid regex (`regex`), empty/invalid/duplicate methods (`methods`/`方法`/`重复`), bad loadBalancer, bad health fields (`expectedStatus`, `intervalMs`, `过大`), bad rewrite (`stripPrefix`, `同时配置`, query empty key/CRLF), bad header name/value/hop-by-hop (`头名`, `换行`, `hop-by-hop`), bad timeouts/retry (`responseMs`, `attempts`, `状态码`, `过大`), TLS pair/bad CA (`成对`, `caPem`, `客户端证书`), bad streaming/errorResponse (`flushIntervalMs`, `status`, hop header), maxBodyBytes 0, null field types.
- `tls_errors_do_not_echo_pem_secrets`: parse config with `caPem: "SECRET_CA_PEM"` and with paired invalid client cert/key containing `"SECRET_CERT"/"SECRET_KEY"`; error strings must not contain those secrets.
- `tls_debug_is_redacted`: parsed config `format!("{:?}", cfg.tls)` contains `<redacted>` and no fixture secret.

In `src/tls.rs` tests: `server_name_accepts_dns_and_ip_and_rejects_invalid`, `h1_config_sets_http11_alpn_only` (base `client_config.alpn_protocols` empty; h1 config equals `[b"http/1.1"]`).

- [ ] **Step 3: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy`
Expected: compile failure/`ProxyConfig::parse` not defined.

- [ ] **Step 4: Implement `ProxyError`, config parser, and TLS compilation**

`ProxyError` is a public cloneable error with a message (`fn new(message: impl Into<String>)`, `Display`, `Error`). Implement `ProxyConfig::parse(pattern: &str, value: serde_json::Value) -> Result<Self, ProxyError>` using strict `Value` object helpers, rejecting unknown keys, null-wrong-type, truncating/overflowing durations and invalid header/query names exactly as spec §4.2. Store `UpstreamConfig.base_path` as percent-decoded UTF-8 path (reject invalid UTF-8). Compile regexes (`regex::Regex`) and validate `Method`/`StatusCode` values.

Implement `TlsRuntime::compile(insecure_skip_verify, server_name, ca_pem, client_cert_pem, client_key_pem) -> Result<Self, ProxyError>`:
- Use `rustls::crypto::ring::default_provider()` explicitly with `ClientConfig::builder_with_provider(...).with_safe_default_protocol_versions()`.
- Roots: if `ca_pem` non-empty, parse `rustls_pemfile::certs` into `RootCertStore`; require >=1 cert and parse errors fail with generic `tls.caPem ...`; otherwise extend `webpki_roots::TLS_SERVER_ROOTS`.
- Client auth: parse cert chain + `rustls_pemfile::private_key` only when both present; pair mismatch error `tls.clientCertPem 与 tls.clientKeyPem 必须成对提供`; parse failure generic `tls 客户端证书或私钥无效` without echoing input.
- Insecure: implement a `ServerCertVerifier` whose `verify_server_cert` returns ok, and use rustls crypto helpers for TLS1.2/1.3 signature verification with provider algorithms.
- `server_name` empty => `None`; non-empty parse `ServerName::try_from(...)` with generic error.
- `h1_config()` clones base config and sets ALPN `http/1.1`; base config keeps empty ALPN so `hyper_rustls::HttpsConnectorBuilder::with_tls_config` accepts it.
- Implement custom `Debug` for `TlsRuntime` printing `server_name` and `<redacted>`; avoid storing raw PEM strings after compile.

Implement minimal `table.rs`/`route.rs`: builder checks duplicate `pattern`, stores `Arc<ProxyRoute>`; `ProxyTable` stores `site_id`/routes; `match_request` returns `None` placeholder; `start_health`/`stop_health` no-op placeholders; `ProxyRoute::handle` returns a temporary 502 `Bad Gateway` response.

- [ ] **Step 5: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: all config/TLS tests pass; `cargo check --workspace` succeeds.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock crates/tessera-proxy
git commit -m "feat(proxy): add proxy config parser and TLS compilation"
```

---

### Task 2: Path Utilities, Query Rules, and Route Matching

**Files:**
- Create: `crates/tessera-proxy/src/path.rs`
- Modify: `crates/tessera-proxy/src/lib.rs`
- Modify: `crates/tessera-proxy/src/table.rs`
- Modify: `crates/tessera-proxy/src/config.rs` (if compiled helper storage needs adjustment)

**Interfaces:**
- Produces `pub(crate) fn decode_and_validate_path(raw_path: &str) -> Option<String>`.
- Produces `pub(crate) fn rewrite_path(path: &str, rewrite: &RewriteConfig, upstream_base_path: &str) -> String`.
- Produces `pub(crate) fn rewrite_query(raw_query: Option<&str>, rules: &QueryRules) -> String`.
- `ProxyTable::match_request(&self, method: &Method, raw_path: &str) -> Option<Arc<ProxyRoute>>` implemented.

- [ ] **Step 1: Write failing path/matching tests**

In `src/path.rs` tests:
- `decode_rejects_unsafe_and_invalid_paths`: `"/api/%2e%2e/admin"`, `"/api/..%5cadmin"`, `"/api/%2e%2e%2fadmin"`, `"/api/%00"`, `"/api/%ZZ"`, `"/api/%FF"` return None; `/api/hello%20world` => `/api/hello world`; empty => `/`.
- `rewrite_path_order_and_prefix_boundaries`: strip `/api` from `/api/v1/items` -> `/v1/items`; `/api` -> `/`; `/api2` unchanged; regex `^/v1/(.*)$` replacement `/$1`; addPrefix `/pre`; upstream base `/base` => `/base/pre/items`; trailing slash strip behavior matches spec.
- `rewrite_query_remove_set_add_and_keep_untouched`: input `debug=1&keep=old&multi=a&other=z` with remove debug, set keep=new, add multi=b, extra=e => sorted encoded params `extra=e&keep=new&multi=a&multi=b&other=z`.

In `src/table.rs` tests:
- `matches_methods_priority_and_regex_order`: register `/api` prefix, `/api/exact` exact, `/api/deep` prefix, `/m` GET-only, `/m/exact` POST-only, `/re/[0-9]+$` regex, `/re/` regex; assert cases from spec §5.2 including `/api2` no match, `/api/exact/more` -> `/api`, `/re/abc` -> `/re/`.
- `duplicate_pattern_rejected`: registering `/api` twice errors.
- `unsafe_path_never_matches`: `..`, `%2e%2e`, `%5c` paths return None even with prefix `/`.
- `default_methods_are_standard_only`: TRACE/CONNECT do not match when `methods` omitted; explicit `methods` matches only listed.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy path table`
Expected: compile failure/functions not implemented or match returns None.

- [ ] **Step 3: Implement path decode/rewrite/query and matching**

- `decode_and_validate_path`: strict `percent_decode_str(...).decode_utf8().ok()`, default empty to `/`, reject `\`, NUL, and any segment equal `..`.
- `rewrite_path`: port exact old `stripProxyPathPrefix` / regex replace / `joinProxyPath` semantics from spec §5.3; ensure leading `/`.
- `rewrite_query`: parse into `BTreeMap<String, Vec<String>>` using `url::form_urlencoded::parse`, apply remove/set/add, serialize sorted keys with `url::form_urlencoded::Serializer`.
- `ProxyTable::match_request`: decode/validate path, method filter, exact/prefix-longest/regex-first-registration priority; clone `Arc<ProxyRoute>`.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: all path/table tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy/src/path.rs crates/tessera-proxy/src/lib.rs crates/tessera-proxy/src/table.rs crates/tessera-proxy/src/config.rs
git commit -m "feat(proxy): add path utilities and proxy route matching"
```

---

### Task 3: Upstream State and Load Balancer

**Files:**
- Create: `crates/tessera-proxy/src/balance.rs`
- Modify: `crates/tessera-proxy/src/lib.rs`
- Modify: `crates/tessera-proxy/src/route.rs`

**Interfaces:**
- Produces `pub(crate) struct Upstream { cfg: UpstreamConfig, index: usize, healthy: AtomicBool, failures: AtomicU32, successes: AtomicU32, inflight: AtomicUsize }` with `new`, `is_healthy`, `inflight`, `record_probe_success(&HealthCheckConfig) -> bool` (returns transition to healthy), `record_probe_failure(&HealthCheckConfig) -> bool` (returns transition to unhealthy).
- Produces `RouteBalancer::{new(Vec<UpstreamConfig>, LoadBalancerKind), upstreams() -> &[Arc<Upstream>], pick(&HashSet<usize>) -> Option<UpstreamGuard>}`.
- `UpstreamGuard` derefs to `Upstream` and decrements inflight on `Drop`.
- `ProxyRoute` owns `balancer: RouteBalancer`; `#[cfg(test)] fn new_with_seed(...)` or equivalent seedable constructor for random tests.

- [ ] **Step 1: Write failing balance tests**

In `src/balance.rs` tests:
- `round_robin_cycles_healthy_primaries`: 3 upstreams, picks indices 0,1,2,0,1,2.
- `weighted_round_robin_is_smooth`: weights 2:1 picks 0,1,0,0,1,0; weight counts over 6 picks 2/4.
- `least_conn_picks_lowest_inflight_and_ties_round_robin`: hold first guard on index 0 => next pick index 1; after both held => index 2 (with 3 upstreams) or wrap expected.
- `random_respects_weights_deterministically_with_seed`: seeded 1:3 over 4000 picks, index1 count strictly > index0 and within 2600..3400.
- `backup_used_only_when_primary_unhealthy_and_exclusion_fallback`: unhealthy primary => backup; all unhealthy => None; exclude only primary => backup; exclude all returns None (caller clears exclude).
- `guard_drop_decrements_inflight_once`.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy balance`
Expected: compile failure.

- [ ] **Step 3: Implement Upstream and RouteBalancer**

Implement `Upstream` state with atomics and probe counter transitions per spec §7.3. Implement candidate filtering (not excluded, healthy), primary-vs-backup partition, and the four algorithms from spec §7.2 (smooth weighted round robin updates only candidate current weights and subtracts candidate total; random weights with `rand::Rng::random_range`; leastConn tie order starts from round-robin counter). Increment inflight after selection and return RAII guard. Add `balancer: RouteBalancer` to `ProxyRoute::new`; keep health counters ready for Task 8.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: balance and prior tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy/src/balance.rs crates/tessera-proxy/src/lib.rs crates/tessera-proxy/src/route.rs
git commit -m "feat(proxy): add upstream load balancing and state tracking"
```

---

### Task 4: HTTP Client, Header Rewriting, Body Limits, and Core Forwarding

**Files:**
- Create: `crates/tessera-proxy/src/client.rs`
- Create: `crates/tessera-proxy/src/headers.rs`
- Create: `crates/tessera-proxy/src/body.rs`
- Create: `crates/tessera-proxy/src/error.rs`
- Create: `crates/tessera-proxy/src/forward.rs`
- Modify: `crates/tessera-proxy/src/lib.rs`
- Modify: `crates/tessera-proxy/src/route.rs`
- Create: `crates/tessera-proxy/tests/support/mod.rs`
- Create: `crates/tessera-proxy/tests/forward.rs`

**Interfaces:**
- `ProxyClient::new(&ProxyConfig) -> Self`; `ProxyClient::send(&self, Request<Body>) -> Result<Response<Incoming>, hyper_util::client::legacy::Error>` (or equivalent concrete error). `ProxyRoute` gains `client: ProxyClient` alongside `balancer: RouteBalancer`.
- `headers::{is_upgrade_request, build_request_headers, build_response_headers, apply_header_rules}`.
- `body::{limit_body, stream_response}`: `limit_body(Body, u64) -> (Body, LimitState)`; `stream_response(Incoming, Duration, i64, UpstreamGuard, Arc<ProxyRoute>) -> Body`.
- `error::{error_response, payload_too_large, bad_request_body, upgrade_required, log_proxy_failure}`.
- `forward::handle_normal(route: Arc<ProxyRoute>, req: Request, peer_ip: Option<IpAddr>) -> Response`.
- `ProxyRoute::handle` dispatches: Upgrade request with `websocket=false` => 426, otherwise temporary `error_response` for allowed upgrade until Task 7; normal => `handle_normal`.

- [ ] **Step 1: Add public integration test support**

Create `tests/support/mod.rs` with:
- `build_table(site_id, &[(&str, Value)]) -> Arc<ProxyTable>` using `ProxyTableBuilder`.
- `call_proxy(table, method, uri, headers, body, peer_ip) -> Response` that matches/decodes and invokes `route.handle`.
- `spawn_http_upstream(Router) -> (Url, JoinHandle)` binding `127.0.0.1:0` and `axum::serve`.
- `spawn_proxy_server(Arc<ProxyTable>) -> (Url, JoinHandle)` running an Axum fallback that matches/invokes `route.handle` over real TCP (used by streaming/disconnect/upgrade tests).
- `echo_upstream() -> Router` returning JSON with method, decoded path, raw query, host, selected headers, body string.
- `wait_until(Duration, impl FnMut() -> bool)` async helper.

- [ ] **Step 2: Write failing forward tests**

In `tests/forward.rs`:
- `forwards_rewrite_query_headers_and_forwarded`: configure rewrite strip `/api`, regex `^/v1/(.*)$` -> `/$1`, addPrefix `/pre`, upstream `/base`, query rules remove debug/set keep/add multi+extra, request headers remove Authorization/Cookie + set X-Custom two values + add X-Added, response headers remove/set/add, `host: "backend.internal"`, peer IP `192.0.2.1`, incoming Host `Test.Example.com:8080`, XFF `203.0.113.9`, Connection: X-Hop + X-Hop + Proxy-Custom. Assert upstream method/path `/base/pre/items`, query map `{keep:[new],multi:[a,b],extra:[e],other:[z]}`, Host `backend.internal`, body forwarded, Authorization/Cookie/X-Hop/Connection/Proxy-Custom absent, X-Custom `[set1,set2]`, X-Added `[base,yes]`, XFF `"203.0.113.9, 192.0.2.1"`, X-Forwarded-Proto `http`, X-Forwarded-Host `Test.Example.com:8080`; upstream response status 201/body/headers with X-Multi preserved, X-Remove-Me absent, X-Set-Me new, X-Add-Me two values. Add an assertion that incoming `X-Forwarded-Proto: https, http` forwards first token `https`.
- `host_modes_and_upstream_base_path`: default Host equals upstream host:port, preserveHost equals client Host, named host equals configured host; base path applied.
- `compression_gzip_controls_accept_encoding`: upstream echoes `Accept-Encoding`; false strips client gzip, true forwards `gzip`; no extra auto header when client sends none.
- `body_limit_known_exact_and_chunked`: maxBodyBytes 10; Content-Length 11 -> 413 JSON `{"ok":false,"error":"请求内容过大"}` and upstream hits 0; exact 10 -> 200 `len=10`; chunked Body stream of 11 bytes (no Content-Length) -> 413, upstream received <11 bytes.
- `error_response_default_custom_and_log_safety`: closed upstream -> 502 `Bad Gateway`, `text/plain; charset=utf-8`; custom 503/body/headers; capture tracing logs for POST `/def/secret?token=querysecret` with Authorization/Cookie/body secrets; assert path `/def/secret` present and all secrets (`topsecret`, `querysecret`, `bodysecret`, `secretcookie`) absent.
- `response_header_timeout_returns_error_response`: upstream delays 400ms, responseMs 60, expect 502 in <300ms; custom error status/body used.
- `idle_timeout_terminates_stream_body`: upstream streams `first`, flushes, waits 400ms then `final`; idleMs 60; Response body read yields `first` then error/end within 300ms and no `final`.
- `streams_large_response_without_16mib_limit`: upstream returns 17 MiB body; proxy response body completes with full length (no JS 16 MiB limit); use moderately sized chunks to avoid huge test RAM.

- [ ] **Step 3: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy --test forward`
Expected: compile failure/handle stub returns 502.

- [ ] **Step 4: Implement headers, body, error, client, and forwarder**

- `client.rs`: build `HttpConnector` with `enforce_http(false)` + `set_connect_timeout(connect)`; wrap with `HttpsConnectorBuilder::with_tls_config((*tls.client_config).clone()).https_or_http().enable_http1().enable_http2()`, applying `FixedServerNameResolver::new(name)` when `server_name` Some; wrap the resulting connector in a `TimeoutConnector<C>` (`tower::Service<Uri>`, `Clone`, boxed future) that wraps `call(dst)` in `tokio::time::timeout(connect, ...)` so `connectMs` covers TCP + TLS handshake; build legacy `Client<_, Body>` with `TokioExecutor`, `TokioTimer`, `pool_idle_timeout(idle)`.
- `headers.rs`: implement hop-by-hop removal static set + `Connection` token parsing + `Proxy-*` removal; upgrade path preserves only `Connection`/`Upgrade`; forwarded headers and Host/accept-encoding logic per spec §6; HeaderMap multi-values; rules apply in remove/set/add order (case-insensitive via HeaderName).
- `body.rs`: `LimitedBody` wraps `axum::body::Body`, counts data frames, sets `Arc<AtomicBool>` flag and returns a custom error once limit exceeded; `stream_response` wraps `Incoming` via `BodyStream`, applies per-frame `idle` timeout, yields data frames into `Body::from_stream`, holds `UpstreamGuard` and `Arc<ProxyRoute>` until stream end/drop; for Task 4 treat `flush_interval_ms <= 0` as immediate frame pass-through and positive interval as immediate pass-through placeholder (Task 5 adds coalescing).
- `error.rs`: build response with configured status/headers, default content-type if none configured; 413/400 JSON bodies exactly as spec; 426 text response; helper `log_proxy_failure` with fixed fields and generic error summary categories (`timeout`, `connect/transport`, `no upstream`, `body too large`) never printing raw header/body/query.
- `forward.rs`: `handle_normal`:
  1. decode path, extract client Host raw (Host header or URI authority), check content-length limit, upgrade disabled check handled in route.
  2. For non-retry Task 4 path: stream request through `limit_body`; pick upstream with `balancer.pick(&HashSet::new())` (No upstream -> error response); build URI from upstream scheme/authority + `rewrite_path(...upstream.base_path)` + `?` + `rewrite_query(...)`; build headers; build `Request<Body>`; `timeout(response_timeout, client.send(req))`; map timeout/error to error response (check body-too-large flag first => 413); on response apply `build_response_headers`, stream body via `stream_response` and return; response status/body passthrough.
  3. Temporarily use one attempt only; Task 5 adds retry/backoff/buffering; keep code structured in an attempt loop/helper so Task 5 can extend.

- [ ] **Step 5: Run tests and verify pass**

Run: `cargo test -p tessera-proxy --test forward`
Expected: all forward tests pass; `cargo test -p tessera-proxy` all pass.

- [ ] **Step 6: Commit**

```bash
git add crates/tessera-proxy
git commit -m "feat(proxy): forward HTTP requests with rewrite, limits, and timeouts"
```

---

### Task 5: Retry, Request Replay, Streaming Flush, and Cancellation

**Files:**
- Modify: `crates/tessera-proxy/src/forward.rs`
- Modify: `crates/tessera-proxy/src/body.rs`
- Create: `crates/tessera-proxy/tests/retry_stream.rs`
- Modify: `crates/tessera-proxy/Cargo.toml` (add dev-deps if needed)

**Interfaces:**
- Extends `forward::handle_normal` retry loop per spec §8.2.
- Extends `body::stream_response` positive `flush_interval_ms` coalescing; `<=0` remains immediate per-frame pass-through.

- [ ] **Step 1: Write failing retry/stream tests**

In `tests/retry_stream.rs`:
- `status_failover_and_exhausted_last_response`: A 503, B 200 "b", roundRobin, attempts 2, GET statuses [503] => 200 "b", hits A=1/B=1; both 502 bodies a/b with attempts 2 -> final 502 body "b", hits 1/1.
- `post_default_no_retry_and_configured_replay`: default POST to 503 A -> 503, hits A=1/B=0; configured `methods:["POST"]` retries and B receives full body payload both attempts (A and B captured "payload").
- `transport_error_retry_and_backoff`: closed first upstream + healthy B -> retried to B; backoffMs 80 with attempts 2 measurement >=70ms; total attempts capped.
- `retry_respects_client_cancellation`: with long backoff (2s), abort/drop the proxy request future after first attempt; ensure no second upstream hit within 200ms and inflight released. (Use tokio timeout or drop JoinHandle.)
- `sse_flushes_immediately_by_default`: wrap proxy in live axum server (support helper `spawn_proxy_server(table)`), upstream stream sends `data: one\n\n` then waits release; raw HTTP client reads first line within 1s; release -> completes.
- `positive_flush_interval_streams_without_full_buffering`: upstream sends `chunk-1`, flushes, waits release; config flushIntervalMs 20; client reads 6 bytes within 1s; release.
- `client_disconnect_cancels_upstream_request`: live proxy server; upstream handler creates a Drop-guard signal, awaits pending forever; client connects raw TCP, sends GET `/api/slow`, waits upstream started, then closes client socket; assert upstream future dropped (Drop signal) within 1s and no proxy task leak (guard via next request succeeds). If Hyper does not cancel on downstream EOF automatically, add an explicit client-disconnect cancellation bridge in `handle_normal`/response future (e.g., poll request body/connection or `CancellationToken` tied to response body) and re-test.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy --test retry_stream`
Expected: retry tests fail (single attempt), flush/idle/disconnect tests fail or incomplete.

- [ ] **Step 3: Implement retry, buffering, backoff, and flush coalescing**

- In `forward.rs`: compute effective attempts by method in `retry.methods`; if `attempts > 1` and method retryable, buffer body fully with `maxBodyBytes` limit before attempts (TooLarge -> 413, read error -> 400 JSON `"请求内容读取失败"`); use Bytes clone per attempt, otherwise stream limited body once. Loop attempts: pick upstream excluding tried; if none and attempt>0 clear exclude and repick; on transport/timeout error (not TooLarge, not canceled) or retryable status (not 101) and attempts remain: drop response body/guard, wait linear backoff `backoff * attempt` (attempts index starting 1), continue; final response returned even if retryable status; final error -> errorResponse with sanitized log. Ensure guard drops on all paths.
- In `body.rs`: for positive flush interval, implement a stream wrapper using `tokio::time::Sleep`/`interval` that buffers incoming data chunks in `BytesMut` and yields when interval elapsed or buffer threshold (e.g. 16 KiB) reached, never aggregating entire body; preserve idle timeout and guard/route lifetime. For `-1` and `0` yield each data frame immediately.
- Client disconnect: verify cancellation test; if needed ensure the handler/response future dropping propagates to upstream request/body; do not spawn detached tasks except Upgrade relay.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: all proxy tests including retry/stream/cancellation pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy
git commit -m "feat(proxy): add retries, body replay, flush interval, and cancellation"
```

---

### Task 6: TLS and Mutual TLS End-to-End Verification

**Files:**
- Modify: `crates/tessera-proxy/src/tls.rs` / `client.rs` (only fixes needed)
- Create: `crates/tessera-proxy/tests/tls.rs`
- Create/modify: `crates/tessera-proxy/tests/support/tls.rs` (test TLS upstream helper)

**Interfaces:**
- Uses `TlsRuntime::compile`, `ProxyClient` and `ProxyTableBuilder`; no new public API expected.
- Test helper: `spawn_tls_upstream(...) -> (Url, TlsTestFixtures)` using `rcgen` certs, `tokio_rustls::TlsAcceptor`, and Hyper http1 server; supports optional client-cert verification.

- [ ] **Step 1: Write failing TLS tests**

In `tests/tls.rs`:
- `self_signed_rejected_by_default`: HTTPS upstream with self-signed cert -> proxy returns 502 errorResponse.
- `insecure_skip_verify_allows_self_signed`: `tls.insecureSkipVerify=true` -> 200 `tls-ok`.
- `custom_ca_and_server_name_validation`: `caPem` fixture -> 200; add `serverName: "wrong.invalid"` -> 502.
- `mutual_tls_requires_valid_client_cert`: server requires client cert signed by test CA; proxy with `caPem`+`serverName:"localhost"`+client cert/key -> 200 `mtls-ok`; without client cert -> 502.
- `tls_server_name_overrides_upstream_hostname`: upstream URL host `127.0.0.1`, cert DNS `localhost`, `serverName:"localhost"`, `caPem` -> 200.
- `tls_invalid_config_fails_load_without_secret_in_error`: covered by unit tests in Task 1; add integration builder assertion that invalid `caPem`/pair returns `ProxyError` and error excludes PEM secret strings.

- [ ] **Step 2: Run tests to confirm failure/fixes**

Run: `cargo test -p tessera-proxy --test tls`
Expected: failures reveal connector/SNI/CA/verifier issues to fix.

- [ ] **Step 3: Fix TLS/client implementation until tests pass**

Ensure hyper-rustls connector gets base config with empty ALPN and `FixedServerNameResolver` for `serverName`; ensure custom root store replaces defaults when `caPem` set; ensure insecure verifier works for TLS1.2/1.3 signatures; ensure mTLS client cert/key loaded. Do not alter public API.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: all proxy tests including TLS pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy
git commit -m "test(proxy): verify TLS, custom CA, SNI, and mTLS forwarding"
```

---

### Task 7: WebSocket / HTTP Upgrade Forwarding

**Files:**
- Create: `crates/tessera-proxy/src/upgrade.rs`
- Modify: `crates/tessera-proxy/src/lib.rs`
- Modify: `crates/tessera-proxy/src/route.rs`
- Modify: `crates/tessera-proxy/src/headers.rs` (upgrade response preservation)
- Modify: `crates/tessera-proxy/src/error.rs` (if helper needed)
- Create: `crates/tessera-proxy/tests/upgrade.rs`

**Interfaces:**
- `upgrade::handle_upgrade(route: Arc<ProxyRoute>, req: Request, peer_ip: Option<IpAddr>) -> Response`.
- `ProxyRoute::handle`: if `is_upgrade_request(req.headers())`: disabled => `error::upgrade_required()`; enabled => `upgrade::handle_upgrade(...)`.
- `headers::build_upgrade_response_headers(incoming: &HeaderMap, rules: &HeaderRules) -> HeaderMap` preserves required `Connection: Upgrade` + `Upgrade` and removes other hop-by-hop/Proxy-*.
- Internal client connect helper using `TlsRuntime::h1_config()` and `tokio_rustls::TlsConnector`, or plain TCP for http, `hyper::client::conn::http1::Builder::new().handshake(TokioIo::new(stream))` + `.with_upgrades()`.

- [ ] **Step 1: Write failing upgrade tests**

In `tests/upgrade.rs`:
- `websocket_disabled_returns_426`: route with `websocket:false`; synthetic Request with `Upgrade: websocket`; `route.handle` returns 426 and body contains `Upgrade Not Supported`.
- `upgrade_tunnels_bytes_bidirectionally`: live proxy server (raw TCP client) -> raw TCP upstream accepts handshake, responds `HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n`, echoes next 4 bytes; client sends GET with upgrade headers, reads 101 headers, writes `ping`, reads echo `ping`.
- `upgrade_preserves_headers_and_forwards_host_rewrites`: upstream echoes received request path/Host/X-Forwarded-* in 101? Or captures request handshake and test assertions via channel; assert rewrite/headers/host applied on upgrade request.
- `mismatched_101_closes_upstream_and_releases_inflight`: unit test inside `upgrade.rs` (or integration with raw upstream) upstream returns 101 with `Upgrade: other` while client requests websocket; response is 502 errorResponse; upstream connection closes; route upstream inflight returns to 0 (use crate-internal unit test access).
- `upgrade_connect_failure_returns_error_response_and_releases_inflight`: closed port upstream; 502 and inflight 0.
- `upgrade_mtls_tunnel`: optional TLS upgrade upstream test (reuse TLS helper) verifies https `wss` path uses h1 config and client auth; if helper reused, assert echo works.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy --test upgrade`
Expected: allowed upgrade placeholder 502 / route not implemented.

- [ ] **Step 3: Implement Upgrade forwarding**

- Detect non-empty `Upgrade` header; if `websocket=false` return `426` text response (`Upgrade Not Supported`).
- In `handle_upgrade`: decode/rewrite path/query; build request headers with upgrade preservation; check Content-Length > max -> 413; pick upstream via `balancer.pick` (one attempt; on error log + errorResponse; release guard). Build origin-form URI (path+query) and HTTP/1.1 request body (limited if body present). Connect upstream with connect timeout (TCP + optional TLS using `h1_config` and SNI/serverName); perform hyper http1 handshake and spawn `.with_upgrades()` connection driver; send request with response timeout.
- On non-101 response: return normal response with response header rules and streaming body via `stream_response` (connection driver kept alive by body; guard moved).
- On 101: validate upstream `Upgrade` header token matches client's Upgrade token (case-insensitive, trimmed); on mismatch drop response/close upstream, log warn, return errorResponse, release guard. On match: take `hyper::upgrade::on(&mut req)` for downstream before consuming request, take upstream `hyper::upgrade::on(&mut resp)`; build 101 response with upgrade headers (apply response rules while preserving required connection/upgrade headers) and empty body; spawn tokio task awaiting both upgrades, wrapping in `hyper_util::rt::TokioIo`, `copy_bidirectional`, then close; move `UpstreamGuard` and `Arc<ProxyRoute>` into task so they release on task end/drop; if either upgrade fails, drop both and release guard.
- Ensure route normal response stream does not buffer 101; `error_response` supports 502 mismatch.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: all upgrade tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy
git commit -m "feat(proxy): forward websocket and HTTP upgrade tunnels"
```

---

### Task 8: Health Check Probe Loop and Lifecycle

**Files:**
- Create: `crates/tessera-proxy/src/health.rs`
- Modify: `crates/tessera-proxy/src/lib.rs`
- Modify: `crates/tessera-proxy/src/route.rs`
- Modify: `crates/tessera-proxy/src/table.rs`
- Create: `crates/tessera-proxy/tests/health.rs`

**Interfaces:**
- `Upstream::record_probe_success(&HealthCheckConfig) -> bool` and `record_probe_failure(&HealthCheckConfig) -> bool` (from Task 3) used by `health`.
- `health::probe_once(route: &ProxyRoute, upstream: &Arc<Upstream>) -> bool` performs probe and updates counters/healthy; returns whether probe succeeded.
- `ProxyRoute::start_health(self: &Arc<Self>, handle: &tokio::runtime::Handle)` and `ProxyRoute::stop_health(&self)`; `ProxyTable::{start_health, stop_health}` delegate to routes.
- Health tasks hold `Weak<ProxyRoute>` (or equivalent) to avoid reference cycle; `HealthManager` holds cancellation token + join handles and stops on Drop as well as explicit stop; start is idempotent.

- [ ] **Step 1: Write failing health tests**

Unit in `health.rs`:
- `health_thresholds_transition_after_configured_counts`: create route with healthCheck interval huge, timeout 500, unhealthyAfter 2, healthyAfter 2, expectedStatus [204] against an axum upstream returning mutable status; call `probe_once` twice with status 500 -> healthy false after second not first; switch 204 -> probe once still false, second -> true; assert probe path/method `/health:GET` (base path + health path, no query).
- `health_probe_uses_expected_status_default_2xx`: no expectedStatus accepts 204, rejects 302/500; explicit expectedStatus [204] rejects 200.

Integration `tests/health.rs`:
- `failover_to_backup_and_recover_primary`: primary+backup upstreams, health enabled interval 100ms timeout 300ms unhealthyAfter 1 healthyAfter 1 expectedStatus [200], roundRobin, errorResponse 503 `"no-upstream"`; wait both probed >0; request => `primary`; set primary status 500 and wait request => `backup`; set backup status 500 and wait 503 `no-upstream`; set primary 200 and wait request => `primary`.
- `start_is_idempotent_and_stop_halts_probes`: start health twice; wait probes >0; stop; record counters; sleep 250ms; counters unchanged; restarting works after stop.
- `health_disabled_or_absent_never_probes`: server receives only proxy requests, no `/health` hits within 250ms.
- `health_probe_failure_log_does_not_include_response_body`: optional log capture check (subscribe tracing); probe returns body secret but logs only site/pattern/upstream/error summary.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy health`
Expected: compile failure/start_health no-op.

- [ ] **Step 3: Implement health probing and lifecycle**

- `probe_once` builds GET URL from upstream scheme/authority + joined `base_path` and `health_check.path` (no query), sets Host, sends via route client with the probe timeout wrapping both headers and body drain; reads/discards up to 4 KiB, does not follow redirects; success = expected status match + no timeout/transport/body read error. Updates upstream counters/healthy via `record_probe_*` and logs transitions only (INFO restored / WARN unhealthy) with site/pattern/upstream URL/error summary; never response body/headers.
- `HealthManager` in `route.rs` or `health.rs` uses `tokio_util::sync::CancellationToken`; `start_health` creates token, spawns one task per upstream via `handle.spawn`; each task loops: upgrade Weak route, run `probe_once`, then select cancel vs sleep(interval); if Weak fails exit. `stop_health` cancels token and aborts/clears handles; `Drop` calls stop. Idempotent start/stop. `ProxyTable::start_health/stop_health` loops routes.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy`
Expected: all proxy tests pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy
git commit -m "feat(proxy): add upstream health checks and lifecycle"
```

---

### Task 9: JS `app.proxy` Registration and `SiteRuntime` Extension

**Files:**
- Modify: `crates/tessera-runtime/Cargo.toml`
- Modify: `crates/tessera-runtime/src/lib.rs`
- Modify: `crates/tessera-js/Cargo.toml`
- Modify: `crates/tessera-js/src/module.rs`
- Modify: `crates/tessera-js/src/context.rs`
- Modify: `crates/tessera-js/src/worker.rs`
- Create: `crates/tessera-js/tests/proxy.rs`

**Interfaces:**
- `SiteRuntime` gains default methods:
  ```rust
  fn proxy_table(&self) -> Option<Arc<tessera_proxy::ProxyTable>> { None }
  fn start_background(&self, _handle: &tokio::runtime::Handle) {}
  fn stop_background(&self) {}
  ```
- `HostState` gains `proxy_builder: Rc<RefCell<Option<ProxyTableBuilder>>>`; native `__tessera_native_proxy(pattern, rawJsonString)` calls `ProxyTableBuilder::register`.
- `JsHandle` holds `proxy_table: Arc<ProxyTable>`, overrides `proxy_table`, `start_background` (starts health via table), `stop_background` (stops health), and `shutdown` also stops health.
- JS prelude exposes `app.proxy(pattern, config)` with load-phase validation, pure-config recursive validation (reject undefined/function/symbol/bigint/non-finite numbers/cycles/depth>64/nodes>10000), JSON stringify, and native call.

- [ ] **Step 1: Write failing JS proxy tests**

In `crates/tessera-js/tests/proxy.rs` using `spawn_js_runtime` + temp site dirs:
- `registers_proxy_table_and_matches`: index.js `app.proxy("/api", {upstreams:["http://127.0.0.1:9"]});`; spawn; `runtime.proxy_table().unwrap().match_request(&Method::GET, "/api/x").unwrap().pattern() == "/api"`; `/api2` no match.
- `accepts_frozen_settings_proxy_config`: `JsConfig.settings` has `proxy` object; index.js `app.proxy("/api", app.settings.proxy);`; spawn Ok and matches.
- `rejects_invalid_proxy_registrations_at_load`: helper spawns with each script and asserts Err: bad pattern, unknown field, missing upstreams, function in upstreams (`(function(){})`), cyclic object `c.self=c` (error contains 循环/嵌套), duplicate pattern (`重复`), bigint/undefined/symbol values, invalid CA PEM secret not echoed.
- `runtime_registration_throws_load_phase_error`: app.get("/reg", ...) calls `app.proxy("/late", {...})` and returns `String(e)`; `runtime.handle(GET /reg)` body contains `加载阶段`.
- `js_handle_background_methods_are_safe_without_proxy`: route with no app.proxy returns table matching none and start/stop_background no panic.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-js --test proxy`
Expected: compile failure/trait methods absent, `app.proxy` undefined.

- [ ] **Step 3: Implement runtime trait extension and JS integration**

- Add `tessera-proxy` path dep to runtime/js crates; extend `SiteRuntime` trait. `tessera-runtime` re-export not necessary; type path `tessera_proxy::ProxyTable`.
- In `module.rs`: add `native_proxy`; register as `__tessera_native_proxy` in `install_natives` (inspect existing pattern); accept pattern/raw JSON strings, require `Phase::Loading`, parse JSON `Value`, borrow `HostState.proxy_builder` and call `register`, map `ProxyError` to Boa error with message; ensure no sensitive PEM echoed.
- In `context.rs`: thread `nativeProxy` into `PRELUDE_JS` IIFE and cleanup deletes; add JS `validateProxyConfigValue(value, path, depth, state)` and `app.proxy` per spec §4.1; `validateProxyConfigValue` must throw on unsupported types, non-finite numbers, cycles, >64 depth, >10000 nodes; `JSON.stringify` result string passed to native. Add `proxy_builder` Rc to `HostState` (and adjust `HostState::new` call sites) and `JsEngine` `proxy_builder` field; `JsEngine::take_proxy_table(&mut self) -> Arc<ProxyTable>` takes `ProxyTableBuilder` from RefCell<Option<...>> and calls finish after full load success (static mounts, timers, finish_load all succeeded).
- In `worker.rs`: change init channel payload to `Result<Arc<ProxyTable>, JsError>`; after `JsEngine::load` succeeds take proxy table, send to parent; `JsHandle` stores table and implements trait methods; shutdown/stop also stop health. If load fails, no table/health started.
- Ensure `cargo check -p tessera-js` etc compiles; existing tests unaffected.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-js`
Expected: all JS tests including existing pass.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-runtime crates/tessera-js
git commit -m "feat(js): register app.proxy configs and expose proxy tables"
```

---

### Task 10: Host Proxy Interception, Connect Info, Lifecycle, and End-to-End Tests

**Files:**
- Modify: `crates/tessera-host/Cargo.toml`
- Modify: `crates/tessera-host/src/router.rs`
- Modify: `crates/tessera-host/src/lib.rs`
- Modify: `crates/tessera-host/src/registry.rs`
- Create: `crates/tessera-host/tests/host_proxy.rs`

**Interfaces:**
- `RuntimeLease` adds `proxy_table`, `start_background`, `stop_background` delegation; replacement/removal paths call old runtime `stop_background()` immediately; shutdown delegates runtime shutdown (which stops proxy health).
- `SiteRegistry` stores `runtime_handle: Mutex<Option<tokio::runtime::Handle>>`; `attach_runtime_handle(&self, handle)` sets if absent and starts backgrounds for existing slots; spawn/reload/rescan pass stored handle to new runtimes after successful spawn; `Host::serve` calls `attach_runtime_handle(Handle::current())` before serving.
- Router `handle_request` extracts `Option<ConnectInfo<SocketAddr>>` (from `req.extensions()`) and passes `Option<IpAddr>` to `handle_inner`; `handle_inner` attempts proxy match after runtime availability/shutdown check and before content-length/body read; `Host::serve` uses `into_make_service_with_connect_info::<SocketAddr>()`.

- [ ] **Step 1: Write failing host end-to-end tests**

In `crates/tessera-host/tests/host_proxy.rs` with temp site dirs, upstream axum servers, host config helper:
- `proxy_precedes_js_static_not_found_and_host_healthz`: site `app.static("/", "public"); app.get("/api/x",...); app.notFound(...); app.proxy("/api",{upstreams:[up]});` plus `/counters` JS route returns counters; static `public/api/static.txt`; assert `/api/x`, `/api/static.txt`, `/api/missing` all return upstream (not JS/static/notFound); `/counters` shows JS hits/notFound 0; `/api/healthz` returns host JSON and upstream never receives `/api/healthz`.
- `proxy_bypasses_js_timeout_and_blocking`: site runtime_timeout `50ms` + upstream 120ms slow -> proxy returns 200 `slow-ok`; second case runtime_timeout `250ms` with `/block` handler infinite loop: spawn blocked request, sleep 30ms, proxy `/api/fast` succeeds within 100ms, blocked request returns 504.
- `proxy_bypasses_js_body_and_response_limits`: proxy config maxBodyBytes 2 MiB; POST 1.5 MiB body returns upstream length `1572864`; upstream 17 MiB response completes with full bytes through `Host::router()` (not 500/16 MiB limit).
- `proxy_reload_replaces_rules_stops_old_health_and_drains_stream`: site proxy A with healthCheck interval 100ms path `/health`; wait A probes >0; start streaming request to A `/api/stream` where A sends first chunk then waits release; read first chunk; rewrite index.js to proxy B with health; wait new `/api/x` returns B and B probes >0; assert A probe count stops increasing over 250ms; release A; old streaming response completes with second chunk (old request not canceled); separate failed reload case: rewrite index.js to invalid `upstreams:[function(){}]`, wait >watch debounce, assert `/api/x` still returns B.
- `proxy_site_removal_stops_health_checks`: site proxy with healthCheck interval 100ms; wait probes >0; delete `site.toml` (or site dir) and wait for host reload; suspend 250ms and assert probe count unchanged.
- `proxy_gzip_coordination_and_sse_flushing`: host router CompressionLayer; upstream checks Accept-Encoding and returns gzipped `hello-gz` when header contains gzip else plain `hello-plain`; request with `Accept-Encoding: gzip` to gz-off route -> upstream saw no AE, response `Content-Encoding: gzip`, decompress once with flate2 => `hello-plain`; gz-on route -> upstream saw `gzip`, response Content-Encoding gzip, decompress once => `hello-gz` (no double compression). SSE route default flush with upstream first event then release: read first event within 1s; gzip+flushInterval 20ms streaming first chunk arrives within 1s (decompress streaming or check compressed bytes first frame) per spec.
- `proxy_forwarded_for_uses_connect_info`: start real `Host::serve` on ephemeral localhost port with shutdown oneshot; upstream echoes XFF; connect raw TCP client with request `GET /api/x HTTP/1.1`, Host, `X-Forwarded-For: 203.0.113.9`, Connection: close; assert upstream received `203.0.113.9, 127.0.0.1`; also router oneshot without ConnectInfo preserves existing header unchanged.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-host --test host_proxy`
Expected: proxy not intercepted (JS handles), trait mismatch/compile failure.

- [ ] **Step 3: Implement host integration and lifecycle**

- `router.rs`: extract peer IP before moving request; insert proxy match after shutdown check, before `content_length` and body read; pass `req` to `route.handle(req, peer_ip)`; return `(response, site)`. Ensure response flows through compression/security middleware and healthz/redirect stay earlier. `Host::serve` connect-info service.
- `registry.rs`: `RuntimeLease` proxy/background delegation; `retire` calls stop_background; replacement branch in `apply_assignment` stops old background; `SiteRegistry` handle field + `attach_runtime_handle` starting existing runtimes; `spawn_slot_runtime` receives optional handle and calls `runtime.start_background(&handle)` after successful spawn; reload/rescan use registry handle. `Host::serve` attaches current runtime handle. Keep existing semantics for failed reload, removal, drain.
- `Host::router()` remains usable without ConnectInfo; tests relying on oneshot unaffected.
- Add `flate2` workspace/dev-dep to host tests if needed.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-host`
Expected: all host tests including new host_proxy pass.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml Cargo.lock crates/tessera-host
git commit -m "feat(host): intercept app.proxy requests before JS and manage lifecycle"
```

---

### Task 11: README Update and Full Workspace Verification

**Files:**
- Modify: `README.md`

**Interfaces:**
- Documentation only; no API changes.

- [ ] **Step 1: Update README**

- Add `app.proxy` to the `app` API list and a concise usage/config example with defaults and link to behavior (matching spec §4–§11).
- Document direct-forward semantics, route priority, load balancing/health check, rewrite/header/timeout/retry/TLS/WebSocket/SSE/gzip/body limit/error response, hot reload and graceful old-request behavior, logging/security guarantees.
- Remove all statements that `app.proxy` or reverse proxy is not implemented (“当前阶段尚未提供 app.proxy” / “反向代理（阶段 3）” in limitations); keep accuracy about phase 2 remaining `app.db` and built-in modules.
- Mention tests/behavior in existing sections where relevant; do not change unrelated docs.

- [ ] **Step 2: Run full verification**

Run:
```bash
cargo test --workspace
cargo check --workspace
```
Expected: all tests pass; no warnings/errors from touched crates. Optionally run `cargo clippy -p tessera-proxy -p tessera-js -p tessera-host --all-targets` and fix new warnings.

- [ ] **Step 3: Inspect diff and commit**

Review `git diff --stat` and `git status`; ensure no staging/temp files; commit README and any final fixes:
```bash
git add README.md
git commit -m "docs: document reverse proxy support"
```
