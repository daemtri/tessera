# 短链 Wasm 站点（shortlink）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the standalone sibling project `D:\Workspace\novel\贵州馨抚\shortlink` as a Tessera Wasm site that fully implements the Go `short-openapi` shortlink features with SQLite persistence, tick-driven health checks, wildcard-subdomain redirects, and a redesigned dark "Obsidian Aurora" sidebar workspace UI.

**Architecture:** One Rust `wasm32-wasip2` component (`src/lib.rs` → `guest.rs` WIT exports) with pure, natively unit-tested modules (config/model/urlutil/auth/cache/health logic/pages) and wasm-only modules (`state`, `db`, `repository`, `service`, `web`, `health_runner`). Persistence uses `tessera:database@0.1.0` SQLite; health checks run from exported `tessera:scheduler/handler@0.1.0::tick(now_ms)` via `wasi:http/outgoing-handler`; pages/assets are embedded in the component. Integration tests load the built `sites/shortlink/index.wasm` through the sibling `../website/crates/tessera-wasm` runtime.

**Tech Stack:** Rust edition 2024, `wasm32-wasip2`, `wit-bindgen` 0.57.1, `url` 2, `serde`/`serde_json`, `sha2` 0.10, `hmac` 0.12, `base64` 0.22, `hex` 0.4; tests use `tessera-wasm`/`tessera-config`/`tessera-runtime`/`tessera-db` path dev-dependencies, Tokio, `tempfile`, and a local `std::net::TcpListener` HTTP test server.

**Spec:** `D:\Workspace\novel\贵州馨抚\website\docs\superpowers\specs\2026-12-29-shortlink-wasm-site-design.md` (sections 5–8)

**Prerequisite:** Plan `docs/superpowers/plans/2026-12-29-tessera-wildcard-hosts-and-wasm-scheduler.md` is complete in `../website` (wildcard hosts, `[wasm] schedule_interval`, scheduler WIT export).

## Global Constraints

- Project root is `D:\Workspace\novel\贵州馨抚\shortlink` (sibling of `website`); do not modify `../website/sites/inkos/`. Do not initialize/commit git inside `shortlink/` unless the user asks; commit steps below apply only if that directory is already a git repository.
- Component exports `wasi:http/incoming-handler@0.2.x` and `tessera:scheduler/handler@0.1.0`; imports `tessera:database/database@0.1.0` and WASI; build target is `wasm32-wasip2`; release artifact copied to `sites/shortlink/index.wasm`.
- Guest must keep compiling natively (`cargo test --lib`): all WIT bindings and wasm-only modules live behind `#[cfg(target_arch = "wasm32")]`; pure modules stay portable.
- Error/status copy is exact Chinese from the spec: `短链目标地址必须是 http 或 https URL`, `短链标识只能包含字母、数字、- 和 _，长度为 3-32`, `短链标识已存在`, `短码与已有短码仅大小写不同：已有 "<code>"`, `至少需要一条有效的目标链接`, `生成唯一短链标识失败，请稍后重试`, `短链不存在`, `短链暂无可用目标地址`, `账号或密码错误`, `短链已创建`, `短链已更新`, `短链已删除`.
- Data model timestamps are Unix milliseconds (`i64`); `shortlinks.code` is case-sensitive PK, `code_fold = lower(code)` is UNIQUE; targets are stored in `shortlink_targets(code, position, url, status, banned_at, last_checked_at, check_message)`.
- Security: never log/echo passwords, session secret, cookies, SQL text/params, or row contents; all HTML output escaped; targets only `http`/`https` with host; cookie `shortlink_admin` is `Path=/; HttpOnly; SameSite=Lax; Max-Age=43200` plus `Secure` when `base_url` is https or `X-Forwarded-Proto: https`.
- Health check: tick checks only recently visited due links (`hits > 0`, never checked or `last_accessed_at > last_health_check_at` and `now - last_health_check_at >= health_check_interval_seconds`), at most 4 links/tick, HEAD UA `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.0`, 3s connect/first-byte timeout, `503 + X-Wx-Punish: 1` bans and switches to the next non-banned target (continuing in the same tick), network errors never ban.
- UI: layout A (dark sidebar workspace) + style C "Obsidian Aurora" (`#0b1120` background, `#0f172a` sidebar, `#111a2e` cards, `#1e2b45` borders, `#8b5cf6 → #06b6d4` gradient, green `#34d399` / amber `#fbbf24` / red `#f87171`); no dead nav entries, no external CDN/fonts; responsive and keyboard accessible.
- Every task ends with passing unit tests and/or wasm integration tests after rebuilding `index.wasm` (`.\build.ps1` on Windows, `./build.sh` on Unix).

## Review Focus

1. **Case handling across path vs subdomain** — `/s/<code>` is case-sensitive, host `<label>.<subdomain_base>` is lowercased and must fold-match historical mixed-case codes; code creation/rename must reject case-only collisions (`code_fold` UNIQUE) while allowing self case-only rename.
2. **Health check chain and failure semantics** — `503 + X-Wx-Punish: 1` bans and walks forward through consecutive banned targets within one tick; 503 without the header and network errors stay active; unvisited links are never checked; all banned links return 503 on redirect.
3. **Form validation error preservation** — failing `POST /admin/links` must re-render HTTP 200 with the create/edit drawer open, submitted title/code/all URL rows/q/page preserved, and the exact Chinese error, without creating/updating a row.
4. **Cache consistency and instance rebuild** — create/edit/rename/delete/hit/health updates invalidate or refresh cached records; cache is cleared on instance rebuild and SQLite remains authoritative; redirect query merging preserves target-only params and fragment.
5. **Escaping and auth boundaries** — titles/URLs containing `<`, `>`, `&`, quotes must be escaped in HTML and `data-link` attributes; cookies with tampered/expired tokens, wrong password, or missing auth must be rejected; config/db errors never leak secrets.

---

### Task 1: Scaffold Project, WIT World, Build Scripts, Site Config and Stub Component

**Files:**
- Create: `Cargo.toml`, `src/lib.rs`, `src/assets.rs`, `src/guest.rs`
- Create: `wit/world.wit`, `wit/deps/...` (WASI 0.2.12 deps, `tessera-database/database.wit`, `tessera-scheduler/handler.wit`, `config/store.wit`)
- Create: `assets/site.css`, `assets/admin.js`, `assets/favicon.svg`
- Create: `sites/shortlink/site.toml`
- Create: `build.ps1`, `build.sh`, `.gitignore`

**Interfaces:**
- Consumes: canonical WIT files from `../website/crates/tessera-wasm/wit/` (database, scheduler), WASI deps from `%USERPROFILE%\.cargo\registry\src\*\wasip2-1.0.4+wasi-0.2.12\wit\deps\*.wit`, config store WIT from `../website/crates/tessera-wasm/tests/fixtures/guest/wit/deps/config/store.wit`.
- Produces:
  - `src/assets.rs`: `pub const SITE_CSS: &str`, `pub const ADMIN_JS: &str`, `pub const FAVICON_SVG: &str`; `pub fn lookup(path: &str) -> Option<(&'static str, &'static [u8])>` mapping `/assets/site.css` → `text/css; charset=utf-8`, `/assets/admin.js` → `application/javascript; charset=utf-8`, `/assets/favicon.svg` → `image/svg+xml`.
  - Stub component exporting HTTP handler (200 `text/plain` `shortlink`) and scheduler `tick` no-op.
  - `sites/shortlink/site.toml` with placeholder domain/credentials exactly as spec §5.1 (id `shortlink`, base_url `https://go.example.com`, domains `go.example.com` + `*.go.example.com`, `runtime_timeout = "20s"`, `[wasm] schedule_interval = "60s"`, `[settings.shortlink]` keys, `[databases.main]` SQLite WAL DSN with `_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(1)`).

- [ ] **Step 1: Create project files and WIT deps**

- `Cargo.toml`: package `shortlink`, version `0.1.0`, edition `2024`, `[lib] crate-type = ["cdylib", "rlib"]`, dependencies: `wit-bindgen = "0.57.1"`, `sha2 = "0.10"`, `hmac = "0.12"`, `base64 = "0.22"`, `hex = "0.4"`, `url = "2"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`. `[dev-dependencies]`: `tessera-wasm = { path = "../website/crates/tessera-wasm" }`, `tessera-config = { path = "../website/crates/tessera-config" }`, `tessera-runtime = { path = "../website/crates/tessera-runtime" }`, `tessera-db = { path = "../website/crates/tessera-db" }`, `tempfile = "3"`, `tokio = { version = "1", features = ["macros", "rt-multi-thread", "time", "net", "io-util", "sync"] }`, `http = "1"`, `bytes = "1"`.
- `wit/world.wit`:
  ```wit
  package shortlink:site;

  world shortlink {
    include wasi:http/proxy@0.2.12;
    import wasi:config/store@0.2.0-rc.1;
    import tessera:database/database@0.1.0;
    export tessera:scheduler/handler@0.1.0;
  }
  ```
  (If the resolver rejects `include`, expand to explicit imports/exports copied from `wasi:http/proxy`.)
- Copy WIT deps as described; copy `handler.wit`/`database.wit` from the canonical files.
- `src/lib.rs`:
  ```rust
  pub mod assets;
  #[cfg(target_arch = "wasm32")]
  pub mod bindings {
      wit_bindgen::generate!({ path: "wit", world: "shortlink", generate_all });
  }
  #[cfg(target_arch = "wasm32")]
  mod guest;
  ```
- `src/guest.rs`: implement `bindings::exports::wasi::http::incoming_handler::Guest` (build a 200 `text/plain` `OutgoingResponse` with body `shortlink`, `ResponseOutparam::set`) and `bindings::exports::tessera::scheduler::handler::Guest` (`fn tick(_now_ms: u64) {}`), then export with the generated `export!` macro using `with_types_in bindings` (adjust path per compiler).
- `src/assets.rs` with `include_str!("../assets/...")` and `lookup`.
- Placeholder `assets/site.css` starting with the spec tokens (`:root{--bg:#0b1120;--sidebar:#0f172a;--surface:#111a2e;--border:#1e2b45;--accent-gradient:linear-gradient(135deg,#8b5cf6,#06b6d4);}`), placeholder `assets/admin.js` (`/* admin interactions */`), simple gradient `assets/favicon.svg`.
- `build.ps1`:
  ```powershell
  $ErrorActionPreference = "Stop"
  Set-Location -LiteralPath $PSScriptRoot
  cargo build --target wasm32-wasip2 --release
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
  New-Item -ItemType Directory -Force -Path "sites/shortlink" | Out-Null
  Copy-Item "target/wasm32-wasip2/release/shortlink.wasm" "sites/shortlink/index.wasm" -Force
  Write-Host "built sites/shortlink/index.wasm"
  ```
  `build.sh`: equivalent `cargo build --target wasm32-wasip2 --release && mkdir -p sites/shortlink && cp target/wasm32-wasip2/release/shortlink.wasm sites/shortlink/index.wasm`.
- `.gitignore`: `target/`, `sites/shortlink/../data/`? use `data/`, `*.log`; keep `sites/shortlink/index.wasm` tracked/kept.
- `sites/shortlink/site.toml` as spec sample.

- [ ] **Step 2: Build and validate with Tessera**

Run in `D:\Workspace\novel\贵州馨抚\shortlink`:
```powershell
.\build.ps1
Test-Path sites\shortlink\index.wasm   # True
cargo check --target wasm32-wasip2
```
Then from `../website`:
```powershell
cargo run -p tessera -- check --site ..\shortlink\sites\shortlink
```
Expected: `check ok: 1 site(s)` (wildcard domains + scheduler export accepted).

- [ ] **Step 3: Optional commit** (only if `shortlink/` is a git repo)

```bash
git add Cargo.toml src wit assets sites build.ps1 build.sh .gitignore
git commit -m "chore: scaffold shortlink wasm site project"
```

---

### Task 2: Pure Core — Errors, Model, URL Utilities

**Files:**
- Create: `src/errors.rs`, `src/model.rs`, `src/urlutil.rs`
- Modify: `src/lib.rs` (add `pub mod errors; pub mod model; pub mod urlutil;`)

**Interfaces:**
- Produces:
  - `errors`: constants `ERR_INVALID_URL`, `ERR_INVALID_CODE`, `ERR_CODE_EXISTS`, `ERR_NO_VALID_URL`, `ERR_GENERATE_CODE_FAILED`, `ERR_CODE_NOT_FOUND`, `ERR_NO_ACTIVE_TARGET`, `ERR_BAD_CREDENTIALS`, `MSG_LINK_CREATED`, `MSG_LINK_UPDATED`, `MSG_LINK_DELETED`, `ERR_FORM_PARSE`; `pub fn err_code_case_conflict(existing: &str) -> String`.
  - `model`: `pub enum LinkStatus { Active, Banned, Pending }` with `as_str()`, `from_db(&str)`, `label_zh()`; `pub struct LinkTarget { url: String, status: LinkStatus, banned_at: Option<i64>, last_checked_at: Option<i64>, check_message: String }`; `pub struct LinkRecord { code: String, title: String, targets: Vec<LinkTarget>, current_url_index: i64, created_at: i64, updated_at: i64, last_accessed_at: Option<i64>, hits: i64, last_health_check_at: Option<i64> }` with `active_url(&self) -> Option<&str>`, `all_banned(&self) -> bool`, `current_status(&self) -> LinkStatus`.
  - `urlutil`: `validate_and_normalize_urls`, `merge_query_params`, `force_https_for_public`, `is_public_host`, `normalize_redirect_prefix`, `normalize_subdomain_base`, `valid_code`, `generate_code_from_bytes`, `escape_html`, `json_for_attr`, `format_utc`, `escape_like`, `percent_decode_path`.

- [ ] **Step 1: Write failing native unit tests**

Add `#[cfg(test)] mod tests` in each module (run with `cargo test --lib`):
- `model.rs`: `active_url` skips banned targets starting at `current_url_index` and returns None when none active; `all_banned` false for empty targets and true only when every target banned; `current_status` returns Pending for out-of-range index; `LinkStatus::from_db`/`as_str`/`label_zh` roundtrip (`active/正常`, `banned/已封禁`, `pending/待检查`).
- `urlutil.rs`:
  - `validate_and_normalize_urls(&[" https://e.com/a ".into(), "".into(), "https://e.com/a".into(), "http://e.com/b".into()])` → `["https://e.com/a", "http://e.com/b"]`; invalid inputs `"ftp://e.com"`, `"not-a-url"`, `"https://"` → `Err(ERR_INVALID_URL)`; all empty → `Ok(vec![])`.
  - `merge_query_params("https://e.com/a?x=1&y=2#frag", "x=9&z=3")` → `"https://e.com/a?y=2&x=9&z=3#frag"`; `("", ...)` → unchanged; `"https://e.com/a", "a=1&a=2"` → `"https://e.com/a?a=1&a=2"`; empty override returns target unchanged; unparsable target returns input unchanged.
  - `force_https_for_public("http://go.example.com/s/x")` → `"https://go.example.com/s/x"`; `"http://localhost:8080/x"`, `"http://127.0.0.1:8080/x"`, `"http://[::1]:8080/x"` unchanged; https unchanged.
  - `is_public_host`: `localhost`, `127.0.0.1`, `[::1]`, empty → false; `go.example.com` → true.
  - `normalize_redirect_prefix`: `None`/`Some("")`/`Some("/")` → `/s`; `Some("go/")` → `/go`; `Some("/a?b")`, `Some("/../x")`, `Some("/a#b")` → Err.
  - `normalize_subdomain_base`: `" Go.Example.com. "` → `Some("go.example.com")`; `"localhost"`, `"127.0.0.1"`, `"ab"`, `"bad_host.example.com"` → None.
  - `valid_code`: accepts `abc`, `A-Z_09`, 32 chars; rejects 2 chars, 33 chars, `a b`, `a/b`, `中文`.
  - `generate_code_from_bytes(&[0, 1, 35, 10, 11, 36])` → `"01zab0"` (alphabet `0-9a-z`, byte value `% 36`).
  - `escape_html("<a href=\"x\">&'</a>")` → `&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;`.
  - `json_for_attr(&serde_json::json!({"t":"<&\"x\""}))` contains `\u003c`, `\u0026`, `\u0022` and no raw `<`, `>`, `&`.
  - `format_utc(0)` → `"1970-01-01 00:00:00 UTC"`; `format_utc(1_735_689_600_000)` → `"2025-01-01 00:00:00 UTC"`.
  - `escape_like("50%_a\\b")` → `"50\\%\\_a\\\\b"`.
  - `percent_decode_path("/s/%50romo")` → `Some("/s/Promo")`; `"/s/%ZZ"` → None.

Run: `cargo test --lib` — Expected: FAIL (modules/functions missing).

- [ ] **Step 2: Implement modules**

- Write exact constants in `errors.rs` per Global Constraints.
- Implement `model.rs` per Interfaces; derive `Clone, Debug, PartialEq, Eq` where useful.
- Implement `urlutil.rs`:
  - Use `url::Url::parse`; require `matches!(scheme, "http" | "https")` and `host_str().is_some()`; normalized string = `parsed.to_string()`.
  - `merge_query_params`: collect override pairs via `url::form_urlencoded::parse(raw_query.as_bytes())` into `BTreeMap<String, Vec<String>>`; parse target; collect target pairs excluding keys in override then append override entries in BTreeMap order; `target.set_query(Some(&serialized))` only if resulting pairs non-empty; return `target.to_string()`.
  - `force_https_for_public`: parse URL; if scheme `http` and `!is_public_host(host)` false (i.e. host public) set scheme `https`; ignore if parse fails.
  - `is_public_host`: lowercase trim trailing `.`, strip port/IPv6 brackets, reject empty, `IpAddr` parse success, `localhost`, or no `.`.
  - `normalize_subdomain_base`: lowercase trim trailing dot, validate labels `a-z0-9-` len 1–63 not leading/trailing `-`, at least 2 labels, not IP/localhost.
  - `generate_code_from_bytes`: alphabet `0123456789abcdefghijklmnopqrstuvwxyz`, each byte maps modulo 36.
  - `format_utc`: civil-from-days algorithm for `ts_ms.div_euclid(1000)`; format `{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC`.
  - `json_for_attr`: `serde_json::to_string(value)` (fallback `"null"`), replace `<`→`\u003c`, `>`→`\u003e`, `&`→`\u0026`, `'`→`\u0027`, U+2028→`\u2028`, U+2029→`\u2029` (return JSON text, caller escapes for attribute or use directly in JSON script; tests assert escapes).
  - `percent_decode_path`: decode `%XX` bytes, reject invalid hex/invalid UTF-8 with None; `+` stays `+` (path semantics).

Run: `cargo test --lib` — Expected: PASS.

- [ ] **Step 3: Optional commit**

```bash
git add src/lib.rs src/errors.rs src/model.rs src/urlutil.rs
git commit -m "feat: add shortlink core model, errors and url utilities"
```

---

### Task 3: Pure Core — Config, Auth, Cache, Health Logic

**Files:**
- Create: `src/config.rs`, `src/auth.rs`, `src/cache.rs`, `src/health.rs`
- Modify: `src/lib.rs` (add modules)

**Interfaces:**
- Produces:
  - `config`:
    ```rust
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SiteConfig {
      pub base_url: String, pub base_host: String, pub redirect_prefix: String,
      pub subdomain_base: Option<String>, pub admin_username: String,
      pub admin_password: String, pub session_secret: String,
      pub cache_capacity: usize, pub cache_ttl_ms: i64, pub health_check_interval_ms: i64,
    }
    pub fn parse_config(settings: &BTreeMap<String, String>) -> Result<SiteConfig, String>;
    impl SiteConfig {
      pub fn public_base_url(&self) -> String; // force_https_for_public(&base_url)
      pub fn path_short_url(&self, code: &str) -> String;
      pub fn subdomain_url(&self, code: &str) -> Option<String>;
      pub fn is_base_host(&self, host: &str) -> bool;
      pub fn subdomain_code<'a>(&self, host: &'a str) -> Option<&'a str>;
      pub fn cookie_secure(&self, forwarded_proto: Option<&str>) -> bool;
    }
    ```
  - `auth`: `COOKIE_NAME = "shortlink_admin"`, `SESSION_TTL_SECS: i64 = 43_200`, `constant_time_eq`, `sign_session(username, expires_unix, secret) -> String`, `verify_session(token, expected_username, secret, now_unix) -> bool`, `build_session_cookie(token, expires_unix, secure) -> String`, `clear_session_cookie(secure) -> String`, `parse_cookie(header: Option<&str>, name: &str) -> Option<String>`.
  - `cache`: `LookupCache::new(capacity, ttl_ms)`, `get(&mut self, code, now_ms) -> Option<LinkRecord>`, `set(&mut self, record, now_ms)`, `delete(&mut self, code)`, `len(&self) -> usize`.
  - `health`: `MAX_LINKS_PER_TICK: usize = 4`, `HEALTH_TIMEOUT_MS: u64 = 3000`, `HEALTH_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.0"`, `is_due(&LinkRecord, now_ms, min_interval_ms) -> bool`, `classify_head_response(status: u16, wx_punish: Option<&str>) -> (bool, String)`, `next_target_after_ban(&[LinkTarget], active_index: usize) -> Option<usize>`.

- [ ] **Step 1: Write failing native unit tests**

- `config.rs` tests:
  - `parse_config` with all keys from spec sample returns normalized fields (`base_url` trimmed no trailing slash, `base_host = "go.example.com"`, `subdomain_base = Some("go.example.com")`, prefix `/s`, capacity 2048, ttl 600000, health interval 60000).
  - Missing/blank `shortlink.base_url`, `admin_username`, `admin_password`, `session_secret` → Err mentioning the key name; invalid base_url (`ftp://x`, `https://`) → Err; invalid `redirect_prefix` (`"/a?b"`) → Err; invalid numbers (`"abc"`, `"0"`, `"-1"`) for cache capacity/ttl/health interval → Err.
  - Defaults when optional keys absent: prefix `/s`, cache 2048, ttl 600 s, health interval 60 s; explicit empty `subdomain_base` disables (`None`); `base_url = "http://localhost:8080"` yields `subdomain_base = None` and `path_short_url("abc") == "http://localhost:8080/s/abc"`; `base_url = "http://go.example.com"` yields `path_short_url("abc") == "https://go.example.com/s/abc"` and `subdomain_url("abc") == Some("https://abc.go.example.com")`; `base_url = "https://s.example.com"` with `subdomain_base = "example.com"` → `is_base_host("s.example.com")` and `is_base_host("example.com")` true, `subdomain_code("abc.example.com") == Some("abc")`, `subdomain_code("a.b.example.com") == None`, `subdomain_code("ab.example.com") == None`.
  - `cookie_secure`: base https true; base http + `Some("https")` true; base http + None false; `Some("http")` false.
- `auth.rs` tests:
  - `sign_session("admin", 1_700_000_000, "secret")` then `verify_session` true at `now = 1_699_999_999` and at equal expiry; false at `now = 1_700_000_001`, wrong username, tampered token character, secret, malformed base64/parts.
  - Token decodes to `admin|1700000000|<64 lowercase hex>`.
  - `build_session_cookie` contains `shortlink_admin=<token>; Path=/; HttpOnly; SameSite=Lax; Max-Age=43200; Expires=`, GMT date, and appends `; Secure` only when secure; `clear_session_cookie(false)` contains `shortlink_admin=;` and `Max-Age=0` + `Expires=Thu, 01 Jan 1970 00:00:00 GMT`.
  - `parse_cookie(Some("a=1; shortlink_admin=tok; b=2"), "shortlink_admin") == Some("tok")`; missing → None.
  - `constant_time_eq(b"abc", b"abc")` true; different length/content false.
- `cache.rs` tests: set/get returns record; expired (`now >= expires_at`) miss + removes; capacity 2 evicts least recently used (set A, B; get A; set C → B evicted, A/C present); updating existing key doesn't grow; delete removes.
- `health.rs` tests:
  - `is_due`: hits 0 → false; hits>0 + last_check None → true; last_check Some + last_accessed None → false; last_accessed > last_check and elapsed >= min → true; elapsed < min → false; last_accessed <= last_check → false.
  - `classify_head_response(503, Some("1"))` → `(true, "HTTP 503 X-Wx-Punish:1")`; `(503, None)` → `(false, "HTTP 503")`; `(200, Some("1"))` → `(false, "HTTP 200")`.
  - `next_target_after_ban`: targets `[active, banned, banned, pending/active]` from index 0 → `Some(3)`; from last → None; all remaining banned → None.

Run: `cargo test --lib` — Expected: FAIL.

- [ ] **Step 2: Implement modules**

- `config.rs`: read keys with prefix `shortlink.`; trim strings except `admin_password` (use raw value; require non-empty). `base_url` parse with `url::Url`, scheme http/https, host required; normalize trailing `/` removal via `trim_end_matches('/')` after parse string; `base_host = host_str().unwrap().trim_end_matches('.').to_ascii_lowercase()`. `redirect_prefix` via `urlutil::normalize_redirect_prefix`; `subdomain_base`: if key present and trimmed empty → None, if present → `normalize_subdomain_base`, if absent → `normalize_subdomain_base(&base_host)`. Integers parse via helper that returns Err naming the setting; required positive (`< 1` rejected). Comments in errors only key names/values not secrets.
- `auth.rs`: HMAC-SHA256 via `hmac::Hmac<sha2::Sha256>` + `Mac`; hex via `hex::encode`; base64 via `base64::engine::general_purpose::URL_SAFE_NO_PAD`; constant-time compare byte loop (length check + XOR accumulate). HTTP date formatting: implement `http_date(unix_secs)` using civil-from-days with weekday `(days + 4).rem_euclid(7)` (1970-01-01 was Thursday).
- `cache.rs`: entries in `HashMap<String, Entry>` plus monotonic `tick: u64`; on `get` update `last_used`; expand with `now_ms`; expiry `expires_at = now_ms.saturating_add(ttl_ms)`, remove when `now_ms >= expires_at`; eviction removes minimal `last_used` when inserting a new key and `len >= capacity`.
- `health.rs`: pure functions as Interfaces; `classify_head_response` matches status 503 && wx_punish == Some("1") first (exact message) else `(false, format!("HTTP {status}"))`.

Run: `cargo test --lib` — Expected: PASS.

- [ ] **Step 3: Optional commit**

```bash
git add src/lib.rs src/config.rs src/auth.rs src/cache.rs src/health.rs
git commit -m "feat: add shortlink config, session auth, cache and health logic"
```

---

### Task 4: Wasm Runtime Foundation, Admin Auth, Dashboard List and Integration Harness

**Files:**
- Create: `src/bindings_reexport` not needed; create: `src/state.rs`, `src/db.rs`, `src/repository.rs`, `src/service.rs`, `src/web.rs`, `src/health_runner.rs`, `src/pages.rs`
- Modify: `src/lib.rs`, `src/guest.rs`, `src/assets.rs` (keep)
- Create: `tests/common/mod.rs`, `tests/auth_admin.rs`

**Interfaces:**
- Consumes: `config::SiteConfig`, `auth`, `cache::LookupCache`, `errors`, `model`, `urlutil`, WIT bindings in `crate::bindings`.
- Produces:
  - `state.rs` (wasm-only): `pub struct AppState { pub config: SiteConfig, pub repo: Repository, pub cache: LookupCache }`; `#[derive(Clone, Debug, PartialEq, Eq)] pub enum StateError { Config(String), Db(String) }`; `pub fn with_app<R>(f: impl FnOnce(&mut AppState) -> R) -> Result<R, StateError>`; `pub fn now_ms() -> i64` (WASI wall clock seconds*1000 + nanos/1_000_000).
  - `db.rs` (wasm-only): `pub type DbError = String`; `pub fn open() -> Result<Connection, DbError>` (default `Mode::Write`); `pub fn ensure_schema(conn: &Connection) -> Result<(), DbError>` (idempotent CREATE TABLE/INDEX from spec §5.4); column helpers `col_i64`, `col_opt_i64`, `col_text` and value constructors `val_i64`, `val_text`, `val_null`.
  - `repository.rs` (wasm-only): `pub struct Repository { ... }`; `pub fn open() -> Result<Self, DbError>`; `#[derive(Clone, Debug, Default, PartialEq, Eq)] pub struct Stats { pub total_links: i64, pub total_hits: i64, pub normal_links: i64, pub abnormal_links: i64 }`; methods `count_links(&self, keyword: Option<&str>) -> Result<i64, DbError>`, `list_links(&self, keyword: Option<&str>, limit: i64, offset: i64) -> Result<Vec<LinkRecord>, DbError>`, `stats(&self) -> Result<Stats, DbError>`, `get_by_code(&self, code: &str) -> Result<Option<LinkRecord>, DbError>`. (Task 5/6/7 add write/hit/health methods.)
  - `service.rs` (wasm-only): `pub const PAGE_SIZE: usize = 20`; `#[derive(Clone, Debug, PartialEq, Eq)] pub enum ServiceError { Validation(String), Internal(String) }`; `#[derive(Clone, Debug)] pub struct DashboardData { pub links: Vec<LinkRecord>, pub stats: Stats, pub page: usize, pub total_pages: usize, pub total: i64, pub page_size: usize }`; `pub fn parse_page(raw: Option<&str>) -> usize`; `pub fn load_dashboard(state: &mut AppState, keyword: &str, page: usize) -> Result<DashboardData, ServiceError>`.
  - `pages.rs` (portable): view structs:
    ```rust
    pub struct StatsView { pub total_links: i64, pub total_hits: i64, pub normal_links: i64, pub abnormal_links: i64 }
    pub struct TargetView { pub url: String, pub status: String, pub status_text: String, pub is_active: bool, pub banned_at: Option<i64>, pub last_checked_at: Option<i64>, pub check_message: String }
    pub struct LinkView { pub code: String, pub title: String, pub short_url: String, pub subdomain_url: Option<String>, pub hits: i64, pub current_url: Option<String>, pub current_status: String, pub current_status_text: String, pub all_banned: bool, pub target_count: usize, pub created_at: i64, pub updated_at: i64, pub last_accessed_at: Option<i64>, pub targets: Vec<TargetView> }
    pub struct FormState { pub editing: bool, pub original_code: String, pub code: String, pub title: String, pub urls: Vec<String>, pub page: usize, pub q: String, pub error: Option<String> }
    pub struct DashboardView { pub public_base_url: String, pub redirect_prefix: String, pub subdomain_base: Option<String>, pub keyword: String, pub links: Vec<LinkView>, pub stats: StatsView, pub page: usize, pub total_pages: usize, pub total: i64, pub page_size: usize, pub message: Option<String>, pub error: Option<String>, pub login_user: String, pub form: Option<FormState> }
    ```
    `pub fn make_link_view(cfg: &SiteConfig, record: &LinkRecord) -> LinkView`, `pub fn render_landing`, `render_login`, `render_dashboard`, `render_not_found`, `render_unavailable`, `render_error(title, message) -> String`. Initial markup is simple semantic HTML (Task 8 restyles) but must include: `<html lang="zh-CN">`, `<link rel="stylesheet" href="/assets/site.css">`, `<script src="/assets/admin.js" defer></script>`, dashboard root attributes `data-page`, `data-base-url`, `data-redirect-prefix`, `data-subdomain-base`, form fields `name="q"`, `name="title"`, `name="code"`, `name="url[]"`, `name="original_code"`, row attributes `data-code="<escaped>"` and `data-link="<escaped json_for_attr(link_json)>"`, link JSON schema `{"code","title","shortUrl","subdomainUrl","currentUrl","currentStatus","allBanned","hits","targets":[{"url","status","statusText","isActive","bannedAt","lastCheckedAt","checkMessage"}]}`, stats cards with `data-stat="total-links|total-hits|normal-links|abnormal-links"` and `data-stat-value="<integer>"`, `共 {total} 条` pagination, `data-drawer-open="true"` when `view.form.is_some()` on the create/edit drawer with form values populated, error text, sidebar containing `Shortly`/`短链管理`, logout form `POST /admin/logout`, search form `GET /admin/links`.
  - `web.rs` (wasm-only): `pub fn handle_http(request, response_out)`; internal `RequestData { method, path, raw_query, headers, body }` with `header(&self, name)` and `query_param(&self, key)`; `Response { status, headers, body }` with `html`, `redirect`, `text`, `with_header`; route initial: assets (any host), `/` GET/HEAD landing, `/admin/login` GET/POST, `/admin/logout` POST, `/admin/links` GET, method not allowed → 405, others → 404; HTML responses add `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`, and `Cache-Control: no-store`; state errors → 500 `render_error("配置错误", message)` for config / `"服务错误"` for db.
  - `health_runner.rs` (wasm-only): stub `pub fn handle_tick(_now_ms: u64) {}` (Task 7 implements).
  - `guest.rs`: delegate HTTP to `web::handle_http`, tick to `health_runner::handle_tick`.

- [ ] **Step 1: Implement wasm modules and create integration harness**

- `state.rs`: thread-local `RefCell<Option<Result<AppState, StateError>>>`; initializer reads `crate::bindings::wasi::config::store::get_all()` into `BTreeMap<String,String>`; `config::parse_config`; `Repository::open`; `LookupCache::new(cfg.cache_capacity, cfg.cache_ttl_ms)`; on error `eprintln!("shortlink: config error: {msg}")` / `"shortlink: db error: {msg}"` and cache the error; `with_app` returns cloned error on cached failure. `now_ms`: `wasi::clocks::wall_clock::now()` seconds/nanoseconds.
- `db.rs`: schema SQL per spec §5.4 (three statements executed sequentially with `conn.exec(sql, &[])`; map WIT errors with `format!("{err:?}")`). Column lookup by exact name; conversions from generated `Value` variants (`Integer`, `Text`, `Null`, others invalid).
- `repository.rs`: implement schema-backed read methods:
  - `get_by_code`: `SELECT code,title,current_url_index,created_at,updated_at,last_accessed_at,hits,last_health_check_at FROM shortlinks WHERE code = ?`; if none → `Ok(None)`; load targets `SELECT position,url,status,banned_at,last_checked_at,check_message FROM shortlink_targets WHERE code = ? ORDER BY position ASC`; build `LinkRecord` (status via `LinkStatus::from_db`).
  - `count_links`: no keyword → `SELECT COUNT(*) AS n FROM shortlinks`; keyword Some/trimmed nonempty → `lowered = keyword.trim().to_lowercase()`, pattern `format!("%{}%", escape_like(&lowered))`, `WHERE lower(title) LIKE ? ESCAPE '\' OR lower(code) LIKE ? ESCAPE '\'` with two params.
  - `list_links`: same WHERE; `ORDER BY code ASC LIMIT ? OFFSET ?`; params `[Val::Int(limit), Val::Int(offset)]` appended; load targets for each code; None keyword = no WHERE.
  - `stats`: `SELECT COUNT(*) AS total_links, COALESCE(SUM(hits),0) AS total_hits FROM shortlinks`; abnormal: `SELECT COUNT(*) AS n FROM shortlinks l WHERE NOT EXISTS (SELECT 1 FROM shortlink_targets t WHERE t.code = l.code AND t.status != 'banned')`; `normal_links = total_links - abnormal_links`.
- `service.rs`: `parse_page`: trim parse i64, `<1`/invalid → 1. `load_dashboard`: keyword trim; count; `total_pages = max(1, (total + PAGE_SIZE as i64 - 1) / PAGE_SIZE as i64)`; clamp `page = page.clamp(1, total_pages as usize)`; list offset `(page-1)*PAGE_SIZE`; stats; DB error → `ServiceError::Internal("数据库操作失败".into())`.
- `pages.rs`: build strings with `urlutil::escape_html` and `urlutil::json_for_attr`; login form `POST /admin/login` with `name="username"`, `name="password"`, error text; landing has `短链服务`, `进入管理后台` link to `/admin/login`.
- `web.rs`: read incoming request: method string (`Method::Get/Head/Post/...`), path+query (`request.path_with_query()`), headers via `request.headers().entries()` collecting `(name lowercase, String::from_utf8_lossy(value))`, body via `request.consume()` → `IncomingBody::stream()` → `blocking_read` loop (limit host already 1 MiB); response writer: build `Fields`, set `content-type`, `content-length`, extra headers, `OutgoingResponse`, write body via `blocking_write_and_flush`, finish; for `HEAD`, write empty body while keeping `Content-Length` of the original bytes. Auth helper: cookie token verify with `now_ms/1000`, config username/secret. `GET /admin/login` if authed 303 `/admin/links`; `POST /admin/login` parse form `username` trimmed + `password` raw; `constant_time_eq` both credentials → failure 200 login page with `账号或密码错误`; success token `sign_session(username, now_unix + SESSION_TTL_SECS, secret)` + `Set-Cookie: build_session_cookie(token, expires_unix, cfg.cookie_secure(req.header("x-forwarded-proto")))` + 303 `/admin/links`. `POST /admin/logout`: clear cookie + 303 `/admin/login`. `GET /admin/links`: require auth else 303 `/admin/login`; q/page from query; load_dashboard; build DashboardView (links via `make_link_view`, email? no; stats, page info, flash `msg`/`err` from query, login_user = cfg.admin_username, form None); render_dashboard 200.
- `tests/common/mod.rs`:
  - `pub fn wasm_bytes() -> Vec<u8>` reading `CARGO_MANIFEST_DIR/sites/shortlink/index.wasm`, panic message `run build.ps1 or build.sh first` if missing.
  - `pub struct TestSite` or functions: `pub fn settings_default() -> serde_json::Map<String, Value>` with nested `shortlink` object: `base_url "https://go.example.com"`, `redirect_prefix "/s"`, `subdomain_base "go.example.com"`, `admin_username "admin"`, `admin_password "secret-pass"`, `session_secret "test-session-secret"`, `cache_capacity 16`, `cache_ttl_seconds 300`, `health_check_interval_seconds 1`.
  - `pub fn spawn_runtime(dir: &Path, settings: serde_json::Map<String, Value>, schedule: Option<Duration>, timeout_ms: u64) -> Arc<dyn SiteRuntime>`: writes `index.wasm` into `dir` (site_dir), SQLite db at `dir/db.sqlite` with DSN `file:<path>?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(1)`, databases map with `tessera_db::DatabaseConfig { name: "main", driver: "sqlite", dsn, read_dsns: vec![], default: true, max_open_conns: 4, max_idle_conns: 2, conn_max_lifetime: Duration::from_secs(1800), conn_max_idle_time: Duration::from_secs(300) }`, `tessera_config::WasmConfig { schedule_interval: schedule, ..Default::default() }`, `tessera_wasm::WasmConfig { site_id: "shortlink", site_dir, data_dir, wasm, settings, databases, runtime_timeout: Duration::from_millis(timeout_ms), max_request_body: 1 << 20, max_response_body: 16 << 20 }`.
  - Request helpers: `pub fn request(method: &str, host: &str, uri: &str, headers: &[(&str, &str)], body: &[u8]) -> RuntimeRequest` (parse method, uri, insert host header? runtime `RuntimeRequest.host = host`; also header map entries); `pub fn get`, `head`, `post_form(host, uri, fields: &[(&str, &str)], cookie: Option<&str>)` encoding with `url::form_urlencoded::Serializer` and content-type; `pub fn cookie_header(resp) -> Option<String>` first `set-cookie` value up to `;`; `pub async fn login(runtime: &Arc<dyn SiteRuntime>) -> String` asserts 303 `/admin/links` and returns `shortlink_admin=...` cookie pair; `pub fn header(resp, name) -> Option<&str>` (HeaderMap lowercase); `pub fn unescape_attr(s: &str) -> String` for `&quot; &amp; &lt; &gt; &#39;`; `pub fn extract_links(html: &str) -> Vec<serde_json::Value>` scanning `data-code="`/`data-link="` pairs (escape decode then serde_json parse); `pub fn row_codes(html: &str) -> Vec<String>`.
- `tests/auth_admin.rs` tests:
  - `landing_login_logout_and_auth_guard` per Review Focus/behavior above; assert landing 200 with `短链服务`/`进入管理后台`; unauthenticated `/admin/links` → 303 `Location: /admin/login`; wrong creds → 200 containing `账号或密码错误` and no Set-Cookie; success → 303, Set-Cookie contains `shortlink_admin=`, `HttpOnly`, `SameSite=Lax`, `Path=/`, `Max-Age=43200`, `Secure`; authenticated `/admin/links` → 200 containing `短链管理`, `共 0 条`, `data-stat="total-links"` and `data-stat-value="0"`; GET `/admin/login` with cookie → 303 `/admin/links`; logout → 303 `/admin/login` with clearing cookie `shortlink_admin=;` and `Max-Age=0`; tampered cookie value → 303 login; `GET /admin/missing` → 404.
  - `config_error_returns_500_without_secrets`: spawn with settings removing `admin_password` → GET `/` 500 containing `配置错误` and `shortlink.admin_password`, not containing `secret-pass`; same with `redirect_prefix "/bad?x"` → 500.
  - `method_not_allowed_and_unknown_paths`: POST `/` → 405; PUT `/admin/login` → 405; GET `/nope` → 404; HTTP responses include `x-content-type-options: nosniff`, `referrer-policy: same-origin`, HTML `cache-control: no-store`; assets `/assets/site.css` 200 `text/css; charset=utf-8`, `/assets/missing` 404.
- Run: `.\build.ps1` then `cargo test --test auth_admin` and `cargo test --lib`.
- Expected: PASS.

- [ ] **Step 2: Optional commit**

```bash
git add src tests
git commit -m "feat: add shortlink wasm runtime, auth and dashboard list"
```

---

### Task 5: Admin Create/Edit/Delete, Validation, Search/Pagination Tests

**Files:**
- Modify: `src/repository.rs`, `src/service.rs`, `src/web.rs`, `src/pages.rs`
- Create: `tests/admin_crud.rs`

**Interfaces:**
- Consumes: Task 4 types/helpers; `urlutil::validate_and_normalize_urls`, `valid_code`, `generate_code_from_bytes`, `escape_like`.
- Produces:
  - `service.rs`:
    ```rust
    #[derive(Clone, Debug, Default)]
    pub struct CreateOrUpdateInput { pub code: String, pub title: String, pub urls: Vec<String> }
    pub fn create_link(state: &mut AppState, input: CreateOrUpdateInput, now_ms: i64) -> Result<LinkRecord, ServiceError>;
    pub fn update_link(state: &mut AppState, original_code: &str, input: CreateOrUpdateInput, now_ms: i64) -> Result<LinkRecord, ServiceError>;
    pub fn delete_link(state: &mut AppState, code: &str) -> Result<(), ServiceError>;
    ```
  - `repository.rs` methods: `exists_code(&self, code) -> Result<bool, DbError>`, `find_case_conflict(&self, code) -> Result<Option<String>, DbError>` (`SELECT code FROM shortlinks WHERE code_fold = ? AND code != ? LIMIT 1`), `create(&self, record: &LinkRecord) -> Result<(), DbError>`, `update(&self, original_code: &str, record: &LinkRecord) -> Result<bool, DbError>`, `delete(&self, code: &str) -> Result<bool, DbError>`.
  - `web.rs` adds `POST /admin/links` (create when trimmed `original_code` empty, else update) and `POST /admin/links/delete`; form helper `struct ParsedForm { fields: HashMap<String, String>, urls: Vec<String> }` (keys `"url[]"` appended; other keys last-wins); redirect helper `fn dashboard_redirect(kind: &str, message: &str, q: &str, page: usize) -> String` producing `/admin/links?msg=...` or `err=...` with `q` and `page` only when non-empty/`>1`.

- [ ] **Step 1: Write failing integration tests `tests/admin_crud.rs`**

Use `common::*` helpers. Add helper in tests: `async fn post_link(runtime, cookie, fields) -> Response` and `async fn get_dashboard(runtime, cookie, query) -> String`.
- `create_auto_and_custom_codes_and_validation_errors`:
  - login; POST `/admin/links` fields: `title = " 春季活动 "`, `url[] = "https://example.com/a"`, `url[] = ""`, `url[] = "https://example.com/a"`, `code = ""`, `page = "1"`, `q = ""`. Expect 303, `Location` starts `/admin/links?msg=`, decoded `msg=短链已创建`; GET that Location with cookie → 200; row code matches `^[0-9a-z]{6}$`; link JSON title `"春季活动"`, target urls deduped `["https://example.com/a"]`, hits 0, currentStatus `"active"`, allBanned false.
  - POST create custom `code = "Promo_1"`, title `"Promo"`, url[] `https://e.com/p` → 303 `msg=短链已创建`.
  - POST create exact duplicate `code = "Promo_1"` → 200, body contains `短链标识已存在`, `data-drawer-open="true"`, `value="Promo"`, `value="Promo_1"` (escaping exact), `value="https://e.com/p"`; row count unchanged (still 2).
  - POST create `code = "promo_1"` → 200 body contains `短码与已有短码仅大小写不同：已有 &quot;Promo_1&quot;`? Careful error displayed escaped: raw message contains quotes, HTML shows `&quot;`; test assert body contains `短码与已有短码仅大小写不同` and `Promo_1`; not necessarily raw quotes.
  - Invalid code `ab` and `bad code!` → 200 body contains `短链标识只能包含字母、数字、- 和 _，长度为 3-32`; invalid URL `ftp://e.com` and `not-a-url` → 200 contains `短链目标地址必须是 http 或 https URL`; only empty URLs → 200 contains `至少需要一条有效的目标链接`; each error response preserves `data-drawer-open="true"`, submitted title (escaped) and all submitted `name="url[]"` values; dashboard still has 2 rows.
- `edit_rename_case_only_and_conflicts`:
  - create `EditMe` with targets `https://e.com/a`, `https://e.com/b`; POST update `original_code="EditMe"`, `code=""` (keep), `title="改名"`, `url[]="https://e.com/c"` → 303 `msg=短链已更新`; dashboard row `EditMe` target_count 1, target `https://e.com/c`, title `改名`, currentStatus active.
  - POST update `original_code="EditMe"`, `code="editme"` (case-only rename) → 303 updated; old code absent, `editme` row present with 1 target c; original code `EditMe` removed from rows.
  - create `Other`; update `editme` → `code="other"` → 200 error `短码与已有短码仅大小写不同` and `Other`; update `editme` → `code="Other"` (exact) → 200 `短链标识已存在`; ensure unchanged.
  - update `original_code="missing"` → 200 error `短链不存在`, `data-drawer-open="true"`.
  - update with invalid URL → 200 error, preserves original_code/urls, existing target unchanged.
- `search_pagination_stats_and_delete`:
  - create 25 links titled `Alpha 01`..`Alpha 25` with code `alpha-01`..`alpha-25` (valid) plus `beta-01` title `Beta` and `findme` title `Code Match` (use helper loop with login cookie; each create 303).
  - GET `/admin/links?q=alpha` → 200 contains `共 25 条`, rows on page 1 count 20, codes sorted ascending (`alpha-01`..`alpha-20`); GET `?q=alpha&page=2` → 5 rows `alpha-21`..`alpha-25`; GET `?q=alpha&page=99` → same 5 rows, `data-page="2"`; GET `?q=FIND` → 1 row code `findme` (search matches code); GET `?q=%25` (literal `%`) → 0 rows (LIKE escaped, empty state text).
  - stats: dashboard no q contains `data-stat="total-links"` 27? (25 alpha + beta + findme = 27; plus any earlier created? each test uses own runtime/db). Check `total-links` 27, `normal-links` 27, `abnormal-links` 0, `total-hits` 0.
  - DELETE POST `/admin/links/delete` fields code `alpha-25`, page `2`, q `alpha` → 303 Location query includes `msg` with 短链已删除, `q=alpha`, `page=2`; GET that location shows 4 rows; total 26.
  - DELETE missing code `nope` → 303 Location has `err` containing 短链不存在; GET location body shows error text.
  - POST create with page=2 q=alpha and validation error → response body has `data-page="2"`? On form error page retains submitted page/q to render dashboard (clamped) and hidden `page` value 2, q value alpha; assert.

Run: `.\build.ps1` then `cargo test --test admin_crud` — Expected: FAIL.

- [ ] **Step 2: Implement repository writes and service/web handlers**

- `repository.rs`:
  - `create`: begin transaction; insert `shortlinks` (code, code_fold, title, current_url_index, created_at, updated_at, last_accessed_at NULL, hits 0, last_health_check_at NULL); insert each target (`code, position, url, status, banned_at, last_checked_at, check_message`); commit (rollback on error; map error variant names).
  - `update(original_code, record) -> Result<bool, DbError>`: tx; `UPDATE shortlinks SET code=?, code_fold=?, title=?, current_url_index=?, updated_at=? WHERE code=?` (preserve created_at/hits/last_accessed/last_health_check); affected 0 → rollback Ok(false); `DELETE FROM shortlink_targets WHERE code = ? OR code = ?` (original_code, record.code); insert new targets using `record.code`; commit.
  - `delete(code)`: tx; `DELETE FROM shortlink_targets WHERE code = ?`; `DELETE FROM shortlinks WHERE code = ?`; commit; return affected > 0.
- `service.rs`:
  - `create_link`: validate URLs (`validate_and_normalize_urls` → Validation error with exact constant; empty → ERR_NO_VALID_URL); trim code; if empty generate: loop up to 10 attempts using `crate::bindings::wasi::random::random::get_random_bytes(6)` → `generate_code_from_bytes`, accept only if `!exists_code` and `find_case_conflict` none; after 10 return Validation(ERR_GENERATE_CODE_FAILED); if non-empty: `valid_code` else Validation(ERR_INVALID_CODE); exact exists → Validation(ERR_CODE_EXISTS); case conflict `Some(other)` → Validation(err_code_case_conflict(&other)). Build `LinkRecord { code, title: input.title.trim().to_string(), targets: each url LinkTarget { status: Active, banned_at: None, last_checked_at: None, check_message: "" }, current_url_index: 0, created_at: now_ms, updated_at: now_ms, last_accessed_at: None, hits: 0, last_health_check_at: None }`; repo.create map Internal; cache.set(record.clone(), now_ms); return record.
  - `update_link`: trim original_code; get existing (`get_by_code`; None → Validation(ERR_CODE_NOT_FOUND)); validate URLs/targets as create; target code = trimmed input.code or original_code; `valid_code` else Validation(ERR_INVALID_CODE); if `target_code != original_code`: exact `exists_code(target_code)` → Validation(ERR_CODE_EXISTS); then `find_case_conflict(target_code)`: if it returns `Some(conflict)` and `conflict != original_code` → Validation(err_code_case_conflict(&conflict)) (self case-only rename is allowed). Build updated record preserving `created_at`, `hits`, `last_accessed_at`, `last_health_check_at`; set code target_code, title trimmed, targets fresh Active, current_url_index 0, updated_at now_ms. repo.update(original_code, &updated); false → Validation(ERR_CODE_NOT_FOUND); cache.delete(original_code); cache.set(updated.clone(), now_ms); return updated.
  - `delete_link`: trim; repo.delete → false → Validation(ERR_CODE_NOT_FOUND); cache.delete; true → Ok.
- `web.rs`:
  - Auth check both POST routes → 303 `/admin/login`.
  - `POST /admin/links`: parse form; `original_code` trim; `requested_page = parse_page(fields.get("page"))`; `q = fields.get("q").cloned().unwrap_or_default().trim().to_string()`; input code/title and urls (`form.urls`; if empty use `vec![]`); call create or update with `state::now_ms()`; Ok → 303 `dashboard_redirect("msg", created/updated msg, &q, requested_page)`; Err Validation(msg) → load dashboard with `q` and `requested_page` (on internal error from load_dashboard → 500) and render `DashboardView` with `page: data.page` (effective clamped page) and `form: Some(FormState { editing: !original_code.is_empty(), original_code, code, title, urls: non_empty form.urls or vec![String::new()], page: data.page, q: q.clone(), error: Some(msg) })`, `error: None`, status 200; Err Internal → 500 error page.
  - `POST /admin/links/delete`: parse form; code/page/q; call delete_link; Ok → 303 msg 短链已删除; Err (Validation or Internal) → 303 err with message (Internal message `"数据库操作失败"`); preserve q/page.
  - `dashboard_redirect`: `url::form_urlencoded::Serializer::new(String::new())`, append `msg` or `err`, then `q` if non-empty, `page` if > 1; prefix `/admin/links?`.

Run: `.\build.ps1`, `cargo test --test admin_crud`, `cargo test --test auth_admin`, `cargo test --lib` — Expected: PASS.

- [ ] **Step 3: Optional commit**

```bash
git add src tests/admin_crud.rs
git commit -m "feat: add admin create/edit/delete with validation and pagination"
```

---

### Task 6: Redirects, Query Merging, Hit Tracking and Cache Consistency

**Files:**
- Modify: `src/repository.rs`, `src/service.rs`, `src/web.rs`
- Create: `tests/redirect.rs`

**Interfaces:**
- Produces:
  - `repository.rs`: `increment_hit(&self, code: &str, now_ms: i64) -> Result<Option<LinkRecord>, DbError>` (tx: `UPDATE shortlinks SET hits = hits + 1, last_accessed_at = ? WHERE code = ?`; if affected 0 → rollback None; commit; `get_by_code`), `get_by_code_fold(&self, code_fold: &str) -> Result<Option<LinkRecord>, DbError>` (`WHERE code_fold = ?` with `code_fold.to_ascii_lowercase()`).
  - `service.rs`:
    ```rust
    #[derive(Clone, Debug)]
    pub enum RedirectOutcome {
      Redirect { location: String, record: LinkRecord },
      NotFound,
      Unavailable,
    }
    pub fn resolve_for_redirect(state: &mut AppState, code: &str, fold: bool, raw_query: &str, now_ms: i64) -> Result<RedirectOutcome, ServiceError>;
    ```
  - `web.rs` routes: `/` GET/HEAD (base host → landing; subdomain host label → redirect fold=true; else 404), `{redirect_prefix}/{code}` GET/HEAD (redirect fold=false), non-GET/HEAD on those → 405. Redirect response: 302 `Location` + `Cache-Control: no-store` + empty body; 404 `render_not_found()`; 503 `render_unavailable()`; NotFound/Unavailable HTML `Cache-Control: no-store`.

- [ ] **Step 1: Write failing integration tests `tests/redirect.rs`**

- `path_redirect_query_merge_and_hit_tracking`:
  - login; create `Promo` title `活动` target `https://example.com/a?x=1&y=2#frag`.
  - GET host `go.example.com` `/s/Promo` → 302, `location == "https://example.com/a?x=1&y=2#frag"`, `cache-control == "no-store"`, empty body; GET `/s/Promo?x=9&z=3` → 302 `location == "https://example.com/a?y=2&x=9&z=3#frag"`; HEAD `/s/Promo` → 302 empty body (HEAD redirect also counts as a visit).
  - GET dashboard with cookie; link JSON for Promo has `hits == 3` and `targets[0].url == "https://example.com/a?x=1&y=2#frag"`; stats `total-hits == 3`.
- `case_sensitive_path_fold_host_and_subdomain_routes`:
  - create `MixedCase` target `https://example.com/mixed`.
  - GET `/s/mixedcase` → 404 body contains `短链不存在`; GET `/s/MixedCase` → 302.
  - Host `mixedcase.go.example.com` path `/` → 302 `https://example.com/mixed`; Host `MIXEDCASE.GO.EXAMPLE.COM` path `/` → 302; Host `mixedcase.go.example.com` path `/other` → 404; Host `ab.go.example.com` path `/` → 404; Host `go.example.com` path `/` → 200 landing; Host `go.example.com` path `/s/MixedCase` → 302.
- `not_found_methods_and_invalid_paths`:
  - `/s/nope` → 404; `/s/` → 404; `/s/a/b` → 404; POST `/s/MixedCase` → 405; POST `/` → 405; GET `/nope` → 404; GET `/assets/site.css` → 200 css; GET `/assets/nope.css` → 404; unknown host header `evil.test` path `/s/MixedCase` still path redirect? (path redirect works on any routed host; in test runtime handle accepts host; assert 302).
  - HTML responses from server include `content-type: text/html; charset=utf-8`, `x-content-type-options: nosniff`, `cache-control: no-store`.
- `cache_invalidation_on_edit_delete_and_rename`:
  - create `CacheMe` target `https://e.com/a`; GET `/s/CacheMe` → 302 a (cache populated); update targets to `https://e.com/b` → GET `/s/CacheMe` → 302 b; update rename to `CacheRenamed` (same target b) → GET `/s/CacheMe` → 404 and `/s/CacheRenamed` → 302 b; delete `CacheRenamed` → GET → 404. After delete, stats total-links 0.
- Run: `.\build.ps1`, `cargo test --test redirect` — Expected: FAIL.

- [ ] **Step 2: Implement redirect resolution and routing**

- `repository.rs`: implement `increment_hit` + `get_by_code_fold`; transaction rollback helper: call `tx.rollback()` on error paths (ignore rollback error) before returning.
- `service.rs` `resolve_for_redirect`:
  - if `fold`: try cache.get(&code.to_ascii_lowercase(), now_ms) or cache.get(code, now_ms); if miss: `get_by_code(code)?` else `get_by_code_fold(&code.to_ascii_lowercase())?`; if found cache.set(record.clone(), now_ms).
  - else: cache.get(code, now_ms) else `get_by_code(code)?` then cache.set.
  - record None → `Ok(RedirectOutcome::NotFound)`; `record.active_url()` None → `Ok(RedirectOutcome::Unavailable)`; else location = `merge_query_params(active_url, raw_query)`; increment hit via `increment_hit(&record.code, now_ms)`: Ok(Some(updated)) → cache.set(updated.clone(), now_ms); Err → `eprintln!("shortlink: track visit failed: {err}")` and continue; return Redirect with location and record.
  - DB errors → `ServiceError::Internal("数据库操作失败".into())`.
- `web.rs`:
  - Normalize host: lowercase, strip port (handle `[::1]` safely), trim trailing `.`. Compute `decoded_path = percent_decode_path(&req.path)` (invalid → 400/404; return 404).
  - Route order: assets → admin routes → GET/HEAD `/` host logic → redirect paths (`format!("{}/", cfg.redirect_prefix)` prefix; rest must be non-empty and not contain `/`) → other 404; known routes wrong method → 405.
  - `/` host: if `cfg.is_base_host(host)` → landing 200; else if `let Some(label) = cfg.subdomain_code(host)` → call `resolve_for_redirect(state, label, true, &req.raw_query, now_ms)`; else 404.
  - Redirect path: call `resolve_for_redirect(state, code, false, &req.raw_query, now_ms)`.
  - Map outcome → 302 with Location (percent-encode? `HeaderValue` must be ASCII; `url` crate percent-encodes non-ASCII in `to_string()`, so location is ASCII; if header invalid return 500), 404 page, 503 page. `HEAD` uses existing write_response behavior (empty body, Content-Length as GET result; redirect Content-Length 0).
- Run: `.\build.ps1`, `cargo test --test redirect`, `cargo test --test admin_crud`, `cargo test --test auth_admin` — Expected: PASS.

- [ ] **Step 3: Optional commit**

```bash
git add src tests/redirect.rs
git commit -m "feat: add path/subdomain redirects, query merging and hit tracking"
```

---

### Task 7: Tick-Driven Health Checks, Ban Switching and Tests

**Files:**
- Modify: `src/repository.rs`, `src/health_runner.rs`, `tests/common/mod.rs`
- Create: `tests/health.rs`

**Interfaces:**
- Consumes: `health::{is_due, classify_head_response, next_target_after_ban, MAX_LINKS_PER_TICK, HEALTH_TIMEOUT_MS, HEALTH_USER_AGENT}`, `state::with_app`, `tessera:database` and `wasi:http/outgoing-handler` bindings.
- Produces:
  - `repository.rs`:
    - `due_links(&self, now_ms: i64, min_interval_ms: i64, limit: i64) -> Result<Vec<LinkRecord>, DbError>`: SQL `SELECT code FROM shortlinks WHERE hits > 0 AND (last_health_check_at IS NULL OR (last_accessed_at IS NOT NULL AND last_accessed_at > last_health_check_at AND (? - last_health_check_at) >= ?)) ORDER BY COALESCE(last_health_check_at, 0) ASC, COALESCE(last_accessed_at, 0) ASC, code ASC LIMIT ?` with params `[Int(now_ms), Int(min_interval_ms), Int(limit)]`; load each `get_by_code`.
    - `record_healthy_check(&self, code: &str, active_index: i64, checked_at: i64, message: &str) -> Result<Option<LinkRecord>, DbError>`: tx; `UPDATE shortlink_targets SET last_checked_at = ?, check_message = ? WHERE code = ? AND position = ?`; `UPDATE shortlinks SET last_health_check_at = ? WHERE code = ?`; commit; return `get_by_code`.
    - `record_banned_check(&self, code: &str, active_index: i64, checked_at: i64, message: &str) -> Result<Option<LinkRecord>, DbError>`: tx; query `SELECT current_url_index FROM shortlinks WHERE code = ?`; missing or value != active_index → rollback return `Ok(None)`; `UPDATE shortlink_targets SET status = 'banned', banned_at = ?, last_checked_at = ?, check_message = ? WHERE code = ? AND position = ?`; query next: `SELECT position FROM shortlink_targets WHERE code = ? AND position > ? AND status != 'banned' ORDER BY position ASC LIMIT 1` → if Some(next) `UPDATE shortlinks SET current_url_index = ?, last_health_check_at = ? WHERE code = ?` else `UPDATE shortlinks SET last_health_check_at = ? WHERE code = ?`; commit; return `get_by_code`.
  - `health_runner.rs`:
    - `pub fn handle_tick(now_ms: u64)`: clamp to i64; `state::with_app(|state| run_tick(state, now))`; errors log via `eprintln!("shortlink: health check error: {safe}")`; `run_tick`: load `due_links(now, cfg.health_check_interval_ms, MAX_LINKS_PER_TICK as i64)`; for each record call `process_link(state, record, now)`; per-link DB/HTTP errors log and continue with next link (do not abort whole tick).
    - `process_link(state, mut record, now_ms)`: loop with max iterations `record.targets.len() + 1`:
      1. `idx = record.current_url_index`; out of range → break; `url = record.targets[idx].url.clone()`.
      2. `head_check(&url) -> (banned, message)` using WIT outgoing HTTP HEAD: parse `url::Url`; build `OutgoingRequest::new(Fields::new())`, method `Method::Head`, scheme `Scheme::Http/Https`, authority = host (+ `:port` when explicit), path_with_query = path + query; set header `user-agent` to `HEALTH_USER_AGENT`; `RequestOptions::new()` with connect_timeout and first_byte_timeout = `Some(HEALTH_TIMEOUT_MS as u64 * 1_000_000)` (WASI duration nanoseconds; verify generated setter type); call `outgoing_handler::handle(request, Some(options))`; wait result via returned future's blocking `get()`; read status and header `x-wx-punish` (first value UTF-8 lossy); clean up response body per WASI pattern (consume/drop body + drop response); `classify_head_response(status, header)`; URL/build/network failures → `(false, format!("构建请求失败: {reason}"))` or `(false, format!("请求异常: {safe_code}"))` (never ban).
      3. If `!banned`: `record_healthy_check(&record.code, idx, now_ms, &message)`; on Ok(Some(updated)) cache.set(updated, now_ms); break.
      4. If `banned`: `record_banned_check(&record.code, idx, now_ms, &message)`; Ok(Some(updated)): cache.set(updated.clone(), now_ms); if `updated.current_url_index != idx` { record = updated; continue; } else break; Ok(None) → break; Err → log/break.
  - `tests/common/mod.rs` local HTTP server helper:
    ```rust
    pub struct TestHttpServer { pub port: u16, hits: Arc<Mutex<HashMap<String, usize>>> }
    impl TestHttpServer {
      pub fn start() -> Self; // bind 127.0.0.1:0, thread accept loop; respond: /punish* and /punish2* -> 503 + "X-Wx-Punish: 1"; /noheader503 -> 503 no header; /ok* -> 200; record "METHOD path" count; Connection: close
      pub fn url(&self, path: &str) -> String; // http://127.0.0.1:{port}{path}
      pub fn count(&self, key: &str) -> usize; // key like "HEAD /punish"
    }
    ```
    Server reads until `\r\n\r\n`, parses first line `METHOD PATH HTTP/1.1`, ignores body; writes `HTTP/1.1 ...\r\nContent-Length: 0\r\nConnection: close\r\n[headers]\r\n`.
  - `tests/health.rs` helpers: `spawn_health_runtime(dir)` = settings default with `health_check_interval_seconds = 1`, `schedule = Some(Duration::from_millis(60))`, timeout 5000; `async fn poll_link_json(runtime, cookie, code, pred, deadline_ms) -> Value` polling GET `/admin/links` and `extract_links` every 40ms until predicate true or panic; `async fn create_link(runtime, cookie, code, title, urls) -> ()` posting form and asserting 303.

- [ ] **Step 1: Write failing integration tests `tests/health.rs`**

- `tick_bans_punished_target_and_switches_to_next`:
  - server; create link `health1` targets `[server.url("/punish"), server.url("/ok")]`; GET `/s/health1` (302 to `/punish`, hits=1).
  - Poll dashboard link JSON until `targets[0].status == "banned"` and `targets[1].isActive == true` (deadline 4000ms). Assert `targets[0].checkMessage == "HTTP 503 X-Wx-Punish:1"`, `targets[0].bannedAt` number; `targets[1].checkMessage == "HTTP 200"`; server counts `HEAD /punish >= 1` and `HEAD /ok >= 1` (same tick chain).
  - GET `/s/health1` → 302 Location `server.url("/ok")`.
- `tick_skips_multiple_banned_targets_and_all_banned_returns_503`:
  - Create `health2` targets `[punish, punish2, ok2]`, visit once; poll until target index 2 active/current (link JSON `currentUrl == server.url("/ok2")` and targets 0,1 banned, target2 active).
  - Create `health3` targets `[punish, punish2]`, visit once; poll until `allBanned == true` and both banned; GET `/s/health3` → 503 body contains `短链暂无可用目标地址`; dashboard row has `全部目标已封禁`.
- `network_error_and_503_without_header_do_not_ban_and_unvisited_not_checked`:
  - Create `netfail` target `http://127.0.0.1:<closed_port>/x` (bind a `TcpListener` to get free port then drop); visit once; poll until `targets[0].checkMessage` starts with `请求异常: `; assert status still `"active"`, `bannedAt` null; GET `/s/netfail` → 302 to that target.
  - Create `noheader` target `server.url("/noheader503")`; visit once; poll until checkMessage == `"HTTP 503"` and status active; GET `/s/noheader` → 302.
  - Create `unvisited` target `server.url("/punish-unvisited")`; do not visit; sleep 250ms; assert `server.count("HEAD /punish-unvisited") == 0`; then visit once; poll until target banned; assert count >= 1.
- `health_check_respects_interval_after_first_check` (optional if timing stable): target `/ok`; visit; poll checkMessage `HTTP 200`; record `server.count("HEAD /ok")`; visit `/s/<code>` 3 more times within 200ms; sleep 250ms; assert HEAD count still equals recorded count (last_check recent, interval 1s not elapsed). Keep deadline generous; do not fail if slow test runner? Interval 1s and 250ms wait should be safe.

Run: `.\build.ps1`, `cargo test --test health` — Expected: FAIL (tick no-op, methods missing).

- [ ] **Step 2: Implement repository health methods and health_runner**

- Follow Interfaces precisely. WIT outgoing HTTP specifics: mirror `handle_outgoing` pattern in `../website/crates/tessera-wasm/tests/fixtures/guest/src/lib.rs` for constructing request/response; use `RequestOptions` setters with nanosecond durations (`HEALTH_TIMEOUT_MS * 1_000_000`); drain/drop response body to complete exchange; never follow redirects.
- Error logging: only fixed strings + error code names; no URLs? URL is target URL (could contain userinfo? validation allows userinfo? avoid logging URL entirely; log code only).
- Use `state.config.health_check_interval_ms`; all timestamp writes use tick's `now_ms`.

Run: `.\build.ps1`, `cargo test --test health`, then all integration tests `cargo test` — Expected: PASS.

- [ ] **Step 3: Optional commit**

```bash
git add src tests
git commit -m "feat: run tick-driven health checks and target failover"
```

---

### Task 8: Obsidian Aurora UI, Assets, Drawers, Copy/Details/Timestamps

**Files:**
- Replace: `assets/site.css`, `assets/admin.js`, `assets/favicon.svg`
- Modify: `src/pages.rs`, `src/web.rs` (only if extra view fields are needed)
- Create: `tests/ui.rs`

**Interfaces:**
- Consumes: existing `DashboardView`/`LinkView`/`FormState`/`StatsView` and `pages` render functions, `/assets/*` route, `data-code`/`data-link` schema, `data-drawer-open` marker.
- Produces: final styled HTML/CSS/JS satisfying spec §5.8; semantic hooks below are stable for tests.

- [ ] **Step 1: Write failing UI tests**

Native unit tests in `src/pages.rs` `#[cfg(test)]`:
- `render_dashboard_escapes_title_and_link_json`: title `"<script>alert(1)</script>&\"'"`, code `abc`, target URL `https://e.com/?a=1&b=2`; rendered HTML does not contain raw `<script>alert(1)</script>`; contains `&lt;script&gt;alert(1)&lt;/script&gt;`; the `data-link="..."` attribute value contains no raw `"`/`<`/`>` (only escaped `&quot;`/`&lt;`/`&gt;`) and contains `&quot;title&quot;`.
- `render_dashboard_form_state_opens_drawer`: `form: Some(FormState { editing: true, original_code: "abc", code: "abc", title: "T", urls: vec!["https://e.com/a".into(), "https://e.com/b".into()], page: 2, q: "alpha", error: Some("错误".into()) })`; HTML contains `data-drawer-open="true"`, both URL values as `name="url[]"` inputs (2 occurrences), hidden `original_code` value `abc`, hidden page `2`, hidden q `alpha`, error text escaped; rendering with `form: None` has no `data-drawer-open="true"`.
- `render_login_escapes_error_and_landing_links`; `render_error_escapes_message`.

Integration `tests/ui.rs`:
- `assets_served_with_final_theme`: GET `/assets/site.css` 200 `text/css; charset=utf-8`, `cache-control: public, max-age=300`, body contains `#0b1120`, `#0f172a`, `#8b5cf6`, `@media`; GET `/assets/admin.js` 200 `application/javascript; charset=utf-8`, cache-control, body contains `data-drawer-open`, `navigator.clipboard`, `Intl.DateTimeFormat`, `data-confirm-delete`, `url-up`/`url-down`; GET `/assets/favicon.svg` 200 `image/svg+xml`.
- `dashboard_layout_and_data_attributes`: login + create `ui-demo` title `界面测试` targets `https://e.com/a?x=1&y=2`, `https://e.com/b`; GET `/admin/links` body contains: `<link rel="stylesheet" href="/assets/site.css">`, `<script src="/assets/admin.js" defer>`, sidebar markers `class="sidebar"`, brand `Shortly`, active nav `短链管理`, logout form `action="/admin/logout"`, search form `action="/admin/links"` input `name="q"`, button `data-action="open-create"`, stat cards `data-stat="total-links"` with `data-stat-value="1"`, `data-stat="total-hits"` with `data-stat-value="0"`, `data-stat="normal-links"` with `data-stat-value="1"`, `data-stat="abnormal-links"` with `data-stat-value="0"`; row `data-code="ui-demo"` with `data-link` JSON parseable with fields `title`, `targets` length 2, `shortUrl`, `subdomainUrl`; action buttons `data-action="copy-short"`, `data-action="copy-subdomain"`, `data-action="copy-param"`, `data-action="details"`, `data-action="edit"`, delete form `action="/admin/links/delete"` with hidden `code`, `page`, `q` and button `data-confirm-delete`; create/edit drawer markup `id="link-drawer"` with `name="title"`, `name="code"`, `name="url[]"`, `data-action="add-url"`, `data-action="url-up"`, `data-action="url-down"`, `data-action="url-remove"`, `id="short-url-preview"`; details drawer `id="details-drawer"`; no dead nav text `数据概览` / `系统设置`.
- `login_landing_and_error_pages_styled`: GET `/` contains `/assets/site.css`, `进入管理后台`, href `/admin/login`; `/admin/login` contains `后台登录`, `action="/admin/login"`, `name="username"`, `name="password"`, stylesheet; 404 page (`/s/nope`) contains `短链不存在` and stylesheet link (503 styling is covered in `tests/health.rs`); HTML pages include the `auth-body`/`app-shell` theme markers and proper `content-type`.
- `xss_title_escaped_through_admin_flow`: create link title `"<img src=x onerror=alert(1)>"`; dashboard body does not contain raw `<img src=x onerror=alert(1)>`, contains `&lt;img src=x onerror=alert(1)&gt;`; `data-link` attribute value does not contain raw `<` or `"` before its closing quote (use helper to slice between `data-link="` and next `"` and assert no `<`).

Run: `cargo test --lib` and after build `cargo test --test ui` — Expected: FAIL.

- [ ] **Step 2: Implement final pages and assets**

- `pages.rs` (pure HTML builders; use `escape_html` on every dynamic text/attribute; `json_for_attr` + `escape_html` for `data-link` attribute):
  - Shared layout for auth pages: `<!doctype html><html lang="zh-CN"><head>...<link rel="icon" href="/assets/favicon.svg"><link rel="stylesheet" href="/assets/site.css"></head><body class="auth-body">...`.
  - Dashboard layout: `<div class="app-shell"><aside class="sidebar">` brand mark `↗ Shortly 短链`, nav `<a class="nav-item active" href="/admin/links">短链管理</a>`, footer `已登录：{user}` + `<form method="post" action="/admin/logout"><button data-action="logout">退出登录</button></form>`; `<main class="main">` header `短链管理` + subtitle path pattern `{public_base_url}{redirect_prefix}/<code>` and if `subdomain_base` ` · 二级域名：<code>.{subdomain_base}`; header actions search form (`input type="search" name="q"`, clear link when keyword non-empty) + `<button type="button" class="btn-primary" data-action="open-create">＋ 新建短链</button>`; flash banner for message/error (`role="status"` / `role="alert"`); stats grid 4 cards with `data-stat` and `data-stat-value` attrs (`total-links`, `total-hits`, `normal-links`, `abnormal-links`, formatted with thousands separators optional; test reads inner text digits; keep plain integer text to ease assertions); list card table (or cards on mobile via CSS): columns 短链/当前目标/访问量/操作; row `<tr data-code="{code}" data-link="{escaped json}">`; short cell code chip + title or `未设置` + short URL text + subdomain URL text; current target cell status badge (全部目标已封禁 when all_banned, else badge text `正常/待检查/已封禁` + truncated URL + `{target_count} 个目标`); hits cell; actions cell buttons with `data-action` + data attributes for copy (`data-copy-text` computed by JS from data-link; for copy-param current URL is in data-link), delete form with hidden `code`, `page`, `q`, `onsubmit` avoided; button `data-confirm-delete`; pagination `<nav class="pagination">` with `共 {total} 条，第 {page}/{total_pages} 页`, prev/next links preserving q; empty state (keyword non-empty → 没有匹配的短链 + 清除搜索; else 还没有短链记录 + 新建短链引导).
  - Root dashboard wrapper carries `data-base-url="{public_base_url}" data-redirect-prefix="{redirect_prefix}" data-subdomain-base="{subdomain_base or empty}" data-page="{page}" data-q="{q}"`.
  - Create/edit drawer `<aside id="link-drawer" class="drawer {open if form}" data-drawer-open="{true if form}" ...>` with overlay; header title `创建短链`/`编辑短链`; form `method="post" action="/admin/links" id="link-form"`: hidden `original_code`, `page`, `q`; labels+inputs: `title`, target rows container with existing rows (`input type="url" name="url[]" value="..." required`, buttons `data-action="url-up"`, `url-down`, `url-remove`), add button `data-action="add-url"`; `code` input with placeholder `自动生成`; preview `<div id="short-url-preview" class="preview">`; inline form error `<div class="form-error" role="alert">` when `form.error`; submit button text `保存修改`/`创建短链`; cancel button `data-action="close-drawer"`.
  - Details drawer `<aside id="details-drawer" class="drawer" aria-hidden="true">` with title, meta container, target list container `id="details-targets"`.
  - Timestamps: render created/updated/last-accessed and target last-checked/banned times as `<time data-ts="{unix_ms}">{format_utc(unix_ms)}</time>` (or `-` when `None`); JS localizes them.
  - Template for JS URL row: `<template id="url-row-template">` containing row markup.
  - Login page: `.auth-card`, brand, `后台登录`, error, form fields, submit; landing `.landing`, hero `短链服务`, feature chips, CTA `<a class="btn-primary" href="/admin/login">进入管理后台</a>`; 404/503/error `.auth-card` pages with stylesheet.
- `assets/site.css`: full design tokens/theme: dark body background with aurora radial gradients (`radial-gradient` purple/cyan accents); `.app-shell` grid `240px 1fr`; `.sidebar` fixed/sticky dark `#0f172a` border-right; brand mark gradient; nav active gradient tint; footer margin-top auto; `.main` padding 28–32px; `.topbar` flex wrap; `.search` styled dark input; `.btn-primary` gradient; `.stats` grid 4 cols; `.stat-card` `#111a2e` border radius 14px; `.card` list; `.data-table` styling, badges `.badge.ok/.warn/.bad`, code chip purple translucent; `.actions` flex wrap buttons ghost; `.drawer-overlay`/`.drawer` fixed right 480px full height transform/visible states, open class; `.field`, `.url-row` grid; `.preview` dashed purple; `.pagination`; `.flash`; auth pages `.auth-body` centered `.auth-card` glass; landing hero; responsive `@media (max-width: 960px)` sidebar becomes top bar, `@media (max-width: 768px)` stats 2 cols, table → stacked cards or horizontal scroll, drawer width 100%, buttons min-height 40px; focus-visible outlines; reduced-motion respect optional.
- `assets/admin.js` (IIFE, no external deps, strict mode):
  - `q(sel, root)` helper; DOMContentLoaded init:
    - Parse root `#dashboard-app` data attrs: `baseUrl`, `redirectPrefix`, `subdomainBase`, `page`, `q`.
    - Build map `links = new Map()` from all `[data-link]` elements: JSON.parse(getAttribute('data-link')).
    - Drawer open/close helpers toggling `open` class + `aria-hidden`/`inert`; wire `[data-action="open-create"]` (reset form: original_code empty, title/code empty, one empty URL row, title 创建短链, submit label 创建短链, clear error), `[data-action="edit"]` (populate original_code/code/title/URLs from link map, title 编辑短链, submit 保存修改, clear error, open), `[data-action="details"]` (populate details drawer title/target list using textContent, open), `[data-action="close-drawer"]`, overlay clicks, Escape key closes topmost open drawer; if `#link-drawer[data-drawer-open="true"]` is present, keep it open on load.
    - URL rows: clone template for add; remove (if only one row reset value instead of removing); move up/down swapping DOM nodes; update preview on input: code input trimmed or placeholder `自动生成`; preview shows `${baseUrl}${redirectPrefix}/${code || '<自动生成>'}` plus subdomain `${code || '<自动生成>'}.${subdomainBase}` when subdomainBase non-empty; wire input events.
    - Copy: `[data-action="copy-short"]` copies link.shortUrl; `copy-subdomain` copies link.subdomainUrl; `copy-param` copies shortUrl + query string extracted via `new URL(link.currentUrl).search` (try/catch); copy helper uses `navigator.clipboard.writeText` when available + secure fallback textarea/execCommand; feedback label `已复制` for 1.5s with aria-live.
    - Delete: `[data-confirm-delete]` click/submit handler calls `window.confirm('确认删除这个短链吗？')`, preventDefault if false.
    - Time: all `time[data-ts]` set textContent via `Intl.DateTimeFormat(undefined, {year:'numeric',month:'2-digit',day:'2-digit',hour:'2-digit',minute:'2-digit',second:'2-digit',hour12:false}).format(new Date(Number(ts)))` in try/catch.
    - Flash close buttons `[data-action="dismiss-flash"]` remove banner.
- `assets/favicon.svg`: gradient rounded square with white `↗` path/text.

Run: `cargo test --lib`, `.\build.ps1`, `cargo test --test ui`, then full `cargo test` — Expected: PASS.

- [ ] **Step 3: Optional commit**

```bash
git add assets src/pages.rs tests/ui.rs
git commit -m "feat(ui): redesign shortlink admin with Obsidian Aurora theme"
```

---

### Task 9: README, Build Verification and Tessera End-to-End Smoke

**Files:**
- Create: `README.md`
- Modify: `build.ps1`, `build.sh` (if needed)

**Interfaces:**
- Consumes: all prior tasks.
- Produces: complete project documentation and verified artifact.

- [ ] **Step 1: Write `README.md`**

Include:
- Project intro and feature list (public landing, path `/s/<code>`, subdomain `<code>.<subdomain_base>`, query merge, multi-target health check switching, admin auth/CRUD/search/pagination/stats, SQLite persistence, LRU+TTL cache, dark UI).
- Requirements: Rust with `wasm32-wasip2` target (`rustup target add wasm32-wasip2`), sibling Tessera checkout at `../website` with wildcard-host + scheduler support; build commands `.\build.ps1` / `./build.sh`; test commands (must build `index.wasm` first, then `cargo test`); generated `sites/shortlink/index.wasm` is kept for direct use.
- `site.toml` full example + `[settings.shortlink]` key reference/defaults/required + security note (placeholder credentials; `chmod 600` on production; do not commit real secrets) + `[databases.main]` SQLite DSN relative to Tessera process working directory, backup guidance (`shortlink.db` plus `-wal`/`-shm` or stop service), `[wasm] schedule_interval = "60s"` + `runtime_timeout = "20s"` rationale (max 4 HEAD checks × 3s per tick).
- Running locally (from project root):
  ```powershell
  ..\website\target\debug\tessera.exe --sites-dir sites --data-dir data --listen 127.0.0.1:8080
  ```
  and verification with `curl.exe -H "Host: go.example.com" http://127.0.0.1:8080/`; DNS/TLS note: wildcard DNS `*.go.example.com` + certificate binding with `*.go.example.com`/DNS-01; Tessera `certificates` config snippet.
- Behavior notes/differences from Go: configured `subdomain_base` (any depth), tick background checks only recently visited links, synchronous hit tracking, search title+code, preserved form state, fresh SQLite (no bbolt import), ISBN/DNS/image/novel APIs not migrated.

- [ ] **Step 2: Full verification**

In `D:\Workspace\novel\贵州馨抚\shortlink`:
```powershell
.\build.ps1
cargo test --lib
cargo test
```
Expected: all native unit tests and wasm integration tests pass (`auth_admin`, `admin_crud`, `redirect`, `health`, `ui`). Then in `..\website`:
```powershell
cargo run -p tessera -- check --site ..\shortlink\sites\shortlink
```
Expected: `check ok: 1 site(s)`.

- [ ] **Step 3: Real Tessera smoke test**

Build `../website` debug binary if needed (`cargo build -p tessera`), then in `shortlink/` start:
```powershell
..\website\target\debug\tessera.exe --sites-dir sites --data-dir data --listen 127.0.0.1:18080
```
Smoke (new terminal or background process):
```powershell
# 1. landing on exact base host
curl.exe -s -o NUL -w "%{http_code}" -H "Host: go.example.com" http://127.0.0.1:18080/      # 200
# 2. wildcard host routed to guest (unknown subdomain code -> 404 page)
curl.exe -s -o NUL -w "%{http_code}" -H "Host: unknown.go.example.com" http://127.0.0.1:18080/  # 404
# 3. login (save cookie jar)
curl.exe -s -i -c cookies.txt -H "Host: go.example.com" --data "username=admin&password=change-me" http://127.0.0.1:18080/admin/login   # 303 Location: /admin/links, Set-Cookie shortlink_admin
# 4. create link, then redirect via path and subdomain host
curl.exe -s -i -b cookies.txt -H "Host: go.example.com" --data "title=demo&url%5B%5D=https%3A%2F%2Fexample.com%2Fhello&code=smoke1&original_code=&page=1&q=" http://127.0.0.1:18080/admin/links  # 303 msg
curl.exe -s -o NUL -w "%{http_code} %{redirect_url}" -H "Host: go.example.com" http://127.0.0.1:18080/s/smoke1   # 302 https://example.com/hello
curl.exe -s -o NUL -w "%{http_code} %{redirect_url}" -H "Host: smoke1.go.example.com" http://127.0.0.1:18080/    # 302 https://example.com/hello
```
Stop the server process and remove temporary `cookies.txt`/smoke `data/` artifacts; do not leave running processes.

- [ ] **Step 4: Optional commit**

```bash
git add README.md build.ps1 build.sh
git commit -m "docs: document shortlink wasm site build, config and deployment"
```
