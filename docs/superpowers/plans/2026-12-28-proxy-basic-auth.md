# Proxy Basic Auth Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add optional multi-user HTTP Basic Auth to `app.proxy` routes, enforcing auth before forwarding/upgrade and stripping proxy credentials before upstream requests.

**Architecture:** `tessera-proxy` config compiles `basicAuth` into a validated `BasicAuthConfig`; a small auth module verifies Authorization headers in constant time; `ProxyRoute::handle` returns a 401 challenge before normal forwarding or Upgrade handling; request header construction removes `Authorization` when auth is enabled before applying header rules.

**Tech Stack:** Rust 2024, Axum/Hyper, `base64` workspace crate, existing tracing/tests.

**Spec:** `docs/superpowers/specs/2026-12-28-proxy-basic-auth-design.md`

## Global Constraints

- Pure Rust; no new heavy crypto/password-hash dependency; no environment-variable credentials.
- Never log `Authorization`, usernames/passwords, or auth failure reasons; config errors must not echo passwords.
- Auth check runs before body checks/size limits/reading, WebSocket/Upgrade detection, upstream selection, and upstream connections.
- Credentials can come from `site.toml` settings via the existing frozen JS pure-config path; invalid config fails load/reload while preserving old runtime.
- Auth success strips the incoming `Authorization` header by default before applying `headers.request` rules; routes without `basicAuth` keep existing passthrough behavior.
- Health checks are internal and unaffected by client Basic Auth.
- Existing proxy behavior and full workspace tests must remain green.

## Review Focus

- Request with both missing/wrong Basic Auth and an oversized `Content-Length`: must return 401 (not 413) and never touch upstream or read/consume the body.
- Upgrade request with `websocket: false` and no valid auth: must return 401, not 426; authenticated request returns 426.
- Valid auth forwarded upstream: client `Authorization` must not leak to upstream by default; explicit `headers.request.set/add` must still override for backend auth.
- Malformed Basic Auth variants (missing/non-Basic scheme, invalid Base64, non-UTF-8, missing colon, empty user/password, unknown user, password containing `:`) all behave safely: 401 except valid colon-password success.
- Hot reload credential changes and `app.settings` credentials: new requests use new credentials, old credentials stop working, failed reload preserves old auth, and passwords never appear in logs/.

---

### Task 1: Basic Auth Config Compilation, Parser, and 401 Helper

**Files:**
- Create: `crates/tessera-proxy/src/auth.rs`
- Modify: `crates/tessera-proxy/src/config.rs`
- Modify: `crates/tessera-proxy/src/error.rs`
- Modify: `crates/tessera-proxy/src/lib.rs`
- Modify: `crates/tessera-proxy/Cargo.toml` (add `base64.workspace = true`)

**Interfaces:**
- Produces `pub(crate) struct BasicAuthConfig { pub(crate) realm: String, pub(crate) users: Vec<(String, String)> }` with `verify(&self, username: &str, password: &str) -> bool` and `challenge_header(&self) -> http::HeaderValue`.
- Produces `pub(crate) fn is_authorized(config: &BasicAuthConfig, headers: &HeaderMap) -> bool` in `auth.rs`.
- `ProxyConfig` gains `pub(crate) basic_auth: Option<BasicAuthConfig>`; `ProxyConfig::parse` accepts optional key `"basicAuth"` (strict validation per spec §2.1).
- `error::unauthorized(header: &HeaderValue) -> Response` constructs 401 `Unauthorized` with `WWW-Authenticate`, `Cache-Control: no-store`, and text Content-Type.

- [ ] **Step 1: Write failing config/auth unit tests**

In `src/config.rs` `#[cfg(test)]`:
- `basic_auth_defaults_and_custom_realm`: minimal proxy config with `basicAuth: {"users":{"alice":"secret","bob":"pa:ss"}}` => Some, realm `"Restricted"`, two users; custom `realm` preserved; `verify` true for exact user/pass (including colon in password), false for wrong password, wrong case username, unknown user, empty.
- `basic_auth_validation_errors`: table of invalid configs asserting error substrings `basicAuth`/`realm`/`users`: null/non-object basicAuth, unknown field, missing/empty users, non-string user/password, empty username/password, username containing `:`/CR/LF/NUL/control, password containing CR/LF/NUL, realm empty/`"`/`\`/CRLF/non-ASCII. Include a password fixture `"SECRET_BASIC_PW"` in invalid cases and assert error text never contains it.
- Existing minimal defaults test asserts `cfg.basic_auth.is_none()`.

In `src/auth.rs` unit tests:
- `parses_valid_basic_authorizations`: construct `BasicAuthConfig`; check valid `Basic base64("alice:secret")`, case-insensitive scheme `bAsIc`, surrounding spaces; false for missing header, `Bearer x`, invalid base64, base64 of invalid UTF-8, base64 of `"nocolon"`, `":secret"`, `"alice:"`.
- `challenge_header_uses_realm`: `BasicAuthConfig { realm: "Admin Area" }..challenge_header().to_str() == "Basic realm=\"Admin Area\""`.
- Use local test helper base64 encoder via `base64::engine::general_purpose::STANDARD`.

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy --lib basic_auth`
Expected: compile failure/missing `BasicAuthConfig`, `basic_auth` field and auth functions.

- [ ] **Step 3: Implement config parser, auth helpers, and 401 response**

- Add `base64.workspace = true` to `crates/tessera-proxy/Cargo.toml`.
- In `config.rs`: add `"basicAuth"` to allowed top-level keys; parse optional field via `parse_basic_auth(value)`. Validate per spec §2.1 without echoing values: object keys only `realm`/`users`; default realm `"Restricted"`; realm non-empty printable ASCII 0x20..=0x7E excluding `"` and `\`; users object non-empty; username/password non-empty strings; username no `:` and no ASCII control (`c.is_control()` or NUL); password no CR/LF/NUL; collect users preserving deterministic order (`BTreeMap`/Vec). Implement `verify` comparing username+password with max-length constant-time XOR loop (use `std::hint::black_box` to resist optimization) over all configured users without early exit.
- Implement `challenge_header` using `HeaderValue::from_str("Basic realm=\"...\"")` with safe fallback.
- In `auth.rs`: read single Authorization header value (if multiple, use first or reject; choose reject unless exactly one? Keep simple: `get` first; tests single), trim, split_once ASCII whitespace; scheme `eq_ignore_ascii_case("basic")`; decode `STANDARD` base64 strictly; `std::str::from_utf8`; split_once(':'); require non-empty username & password; call `config.verify`. Return false on any failure.
- In `error.rs`: `unauthorized(header: &HeaderValue)` sets 401, `WWW-Authenticate`, `Cache-Control: no-store`, `Content-Type: text/plain; charset=utf-8`, body `"Unauthorized"`.
- Register `mod auth;` in `lib.rs`.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy --lib basic_auth`
Expected: all new config/auth unit tests pass; existing lib tests pass (`cargo test -p tessera-proxy --lib`).

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy
git commit -m "feat(proxy): parse basic auth config and verify credentials"
```

---

### Task 2: Route Enforcement, Header Stripping, and Proxy Integration Tests

**Files:**
- Modify: `crates/tessera-proxy/src/route.rs`
- Modify: `crates/tessera-proxy/src/headers.rs`
- Create: `crates/tessera-proxy/tests/basic_auth.rs`
- Modify: `crates/tessera-proxy/src/forward.rs`/`upgrade.rs` only if needed for ordering

**Interfaces:**
- `ProxyRoute::handle`: if `config.basic_auth` is `Some(auth)`, first check `auth::is_authorized(auth, req.headers())`; on false return `error::unauthorized(&auth.challenge_header())` before Upgrade detection/calls.
- `headers::build_request_headers`: when `cfg.basic_auth.is_some()`, remove `header::AUTHORIZATION` after hop-by-hop stripping and before `apply_header_rules`, so explicit request header rules can re-add it.

- [ ] **Step 1: Write failing integration tests**

Create `tests/basic_auth.rs` using existing `tests/support` helpers plus raw TCP helper for Upgrade:
- `accepts_each_configured_user_and_strips_authorization`: upstream echo captures headers; route `/admin` with users `alice:secret`, `bob:pa:ss`, `preserveHost` default; custom `realm: "Admin Area"`. Request with valid alice and valid bob => 200 upstream, upstream sees no `authorization`; custom header rule route `/backend-auth` with `headers.request.set.Authorization = "Bearer upstream"` still forwards that value.
- `rejects_missing_malformed_and_wrong_credentials`: table of missing header, wrong password, unknown user, `Bearer token`, invalid base64 `"Basic !!!"`, invalid UTF-8 base64, `"Basic base64(nocolon)"`, empty username, empty password -> 401, body `Unauthorized`, content-type text/plain, `Cache-Control: no-store`, `WWW-Authenticate: Basic realm="Admin Area"`; upstream hit counter remains 0.
- `auth_precedes_body_limit_and_upgrade_checks`: route `/api` with basicAuth and maxBodyBytes 10; unauthenticated POST with `Content-Length: 100` and non-empty body => 401 (not 413) and upstream hits 0; authenticated same request over limit => 413; route `/ws` with basicAuth + `websocket: false`: missing auth => 401, valid auth => 426; default no-auth route with Authorization still forwards header.
- `authenticated_upgrade_tunnels_and_unauth_upgrade_is_401`: live proxy server with raw TCP upstream that records requests and supports 101 echo; unauthenticated upgrade request gets 401 and upstream not contacted; authenticated upgrade request gets 101, echoes ping, and upstream handshake does not receive `authorization` header.
- `auth_failure_logs_do_not_leak_credentials`: capture tracing logs while making 401 request with valid-form wrong password and another upstream failure after valid auth; assert no password/Authorization/base64 value appears. Optionally validate successful auth + closed upstream 502 log still contains path but no credentials.
- Use `tests/support` helpers (`build_table`, `call_proxy`, `spawn_http_upstream`, `echo_upstream`, `spawn_proxy_server`, `headers`) and `base64` test encoding helper; add any needed dev-dependency if missing (base64 is normal dep of crate, accessible in integration tests).

- [ ] **Step 2: Run tests to confirm failure**

Run: `cargo test -p tessera-proxy --test basic_auth`
Expected: tests fail because routes currently ignore basicAuth and upstream receives Authorization / returns 200.

- [ ] **Step 3: Implement enforcement and header cleanup**

- In `route.rs` at the very start of `ProxyRoute::handle`:
  ```rust
  if let Some(auth) = &self.config.basic_auth
      && !crate::auth::is_authorized(auth, req.headers())
  {
      return error::unauthorized(&auth.challenge_header());
  }
  ```
  before `headers::is_upgrade_request`.
- In `headers.rs` `build_request_headers`: after `strip_hop_by_hop` (and before forwarded/rules):
  ```rust
  if cfg.basic_auth.is_some() {
      headers.remove(header::AUTHORIZATION);
  }
  ```
- Confirm 401 does not read body/upstream and normal non-auth routes unaffected.

- [ ] **Step 4: Run tests and verify pass**

Run: `cargo test -p tessera-proxy --test basic_auth`
Expected: all new integration tests pass; then `cargo test -p tessera-proxy` full crate green.

- [ ] **Step 5: Commit**

```bash
git add crates/tessera-proxy
git commit -m "feat(proxy): enforce basic auth and strip credentials upstream"
```

---

### Task 3: JS Settings/Hot Reload Coverage, README, and Full Verification

**Files:**
- Modify: `crates/tessera-js/tests/proxy.rs`
- Modify: `crates/tessera-host/tests/host_proxy.rs` (or create focused test there)
- Modify: `README.md`

**Interfaces:**
- No new production API; verifies existing JS config flow and host reload behavior for `basicAuth`.

- [ ] **Step 1: Add JS settings and hot reload tests**

- In `crates/tessera-js/tests/proxy.rs`: add test `accepts_basic_auth_from_frozen_settings`: settings object contains `proxy` with `upstreams` and `basicAuth.users`; index.js registers `app.proxy("/admin", app.settings.proxy)`; spawn OK and table matches route (credentials accepted by JS config validation through `app.settings`).
- In `crates/tessera-host/tests/host_proxy.rs`: add test `proxy_basic_auth_reload_changes_credentials_and_keeps_old_on_failure`:
  - site with proxy upstream and `basicAuth.users` alice/old; host router; basic header helper; alice/old => 200 upstream; wrong => 401.
  - rewrite index.js with alice/new (or bob/new); wait new auth succeeds and old fails 401; invalid basicAuth config reload (`users: { "bad:name": "x" }`) after debounce keeps current new credentials working and old fails. Clean `host.shutdown()`.
  - Use existing host_proxy helpers (`write_site`, `host_config`, `get_text`/custom request with headers, upstream spawn).

- [ ] **Step 2: Run new tests to confirm failure/verify behavior**

Run: `cargo test -p tessera-js --test proxy accepts_basic_auth_from_frozen_settings`
Run: `cargo test -p tessera-host --test host_proxy proxy_basic_auth_reload_changes_credentials_and_keeps_old_on_failure`
Expected: tests should pass after Tasks 1-2; if reload/settings reveal issues, fix in config/JS/host and re-run (document any ruling).

- [ ] **Step 3: Update README**

- Add `basicAuth` to the `app.proxy` example or a compact sample and bullet under `### 反向代理 app.proxy`: config shape `{ realm?, users: {...} }`, default realm `Restricted`, validation constraints, 401 response/challenge, auth timing before body/Upgrade/upstream, default Authorization strip + `headers.request` override, supports `app.settings`, hot reload and no-credential logging, note production HTTPS/ALB requirement.
- Remove no existing docs; keep unrelated docs untouched.

- [ ] **Step 4: Full verification and commit**

Run:
```bash
cargo test --workspace
cargo check --workspace --all-targets
```
Expected: all tests pass and check clean.

```bash
git add crates/tessera-js/tests/proxy.rs crates/tessera-host/tests/host_proxy.rs README.md
git commit -m "docs: document proxy basic auth and verify reload"
```
