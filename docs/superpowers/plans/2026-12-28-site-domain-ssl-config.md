# Site-Owned Domains and Certificates Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Move all domain/certificate configuration from application `config.toml` into each site's `site.toml`, and run automatic SSL from site metadata aggregated at startup.

**Architecture:** `sitegen.go` parses `[[site.domains]]` plus `[site.certificates.<name>]`, validates them, and emits both `hosts` and expanded `certificates` into `site.json`. `config.go` keeps only application-level `[sites]/[acme]/[alb]` config and provides a strict aggregator that turns all sites' `certificates` into `[]SSLCertTarget`. `ssl.go` identifies targets by `siteID/certName` and `main.go` wires the aggregator into startup.

**Tech Stack:** Go 1.24, BurntSushi/toml, existing goja/GORM/ACME/ALB stack, standard `testing`.

**Spec:** `docs/superpowers/specs/2026-12-28-site-domain-ssl-config-design.md`

## Global Constraints

- `CGO_ENABLED=0`, Go `1.24.0`; only existing dependencies.
- `site.toml` remains Go-only: content data stays in `sites/guizhouxinfu/lib/site-data.js`; top-level content data and `[[pages]]` must still be rejected.
- No DSN values or credentials in `site.json` or logs; form/SQL parameters never logged.
- Generator mode does not read config/env or touch network/database.
- Existing behavior must remain: per-site goja runtime, 2s timeout, async/await, GORM multi-database/read-write split, contact SQLite persistence + 1-year cleanup, privacy copy, hot reload/rescan, automatic SSL certificate lifecycle (issue/renew/CAS/ALB default+SNI), HTTP→HTTPS redirect.
- Version `1.8.0`; do not retain compatibility for `[site].hosts`, `config.toml [[certificates]]`, or `-ssl-domain`.
- Do not print or commit Alibaba credentials, DSNs, or secrets.

## Review Focus

- A `base_url` whose hostname differs only by case, trailing dot, or explicit port must match the normalized `site.domains` host; a `base_url` host absent from `site.domains` must be rejected.
- A site directory with missing/malformed `site.json` or invalid `certificates` metadata during SSL aggregation must return an error (no panic), causing main to log and skip automatic SSL while HTTP serving continues.
- A certificate group with no bound domain, an `extra_domains` value duplicating a bound host/another extra, or a certificate producing >100 or zero SANs must fail generation; never emit an empty/oversized certificate target.
- Duplicate site IDs, duplicate domains across certificates or sites, or duplicate certificate identities must fail SSL aggregation instead of silently overwriting state or ALB bindings; `alb_default` counts must enforce at most one globally and exactly one when an ALB listener + targets exist.
- A valid site with no `[site.certificates]` must still generate/route HTTP hosts and contribute zero SSL targets (automatic SSL disabled when all sites have no certs).

---

### Task 1: Site config parsing and `site.json` certificates

**Files:**
- Modify: `sitegen.go`
- Modify: `sitegen_test.go`
- Modify: `xinfu_test.go`
- Modify: `sites/guizhouxinfu/site.toml`

**Interfaces:**
- Consumes: existing `normalizeCertDomain`, `normalizeZone`, `rawString`, `rawStrings`, `rawBool`, `validateBaseURL`, `siteIDRe`.
- Produces:
  - `type SiteCertificateMeta struct { Name string `json:"name"`; Zone string `json:"zone"`; Domains []string `json:"domains"`; ALBDefault bool `json:"alb_default,omitempty"` }`
  - `SiteMeta` keeps `ID`, `Hosts`, `BaseURL`, `Default` and adds `Certificates []SiteCertificateMeta`.
  - `SiteRuntimeMeta` adds `Certificates []SiteCertificateMeta `json:"certificates,omitempty"``.
  - `loadSiteSource(siteDir string) (*SiteSource, error)` accepts only `[site]` keys `id`, `base_url`, `default`, `domains`, `certificates`; rejects `hosts` with a message to use `[[site.domains]]`.
  - `generateSite` writes derived `hosts` and expanded `certificates` into `site.json`.

**Steps:**
- [ ] **Step 1: Write failing generator tests in `sitegen_test.go`.**

Add `TestGenerateSiteDomainsAndCertificates` that builds a site with:
```toml
[site]
id = "testsite"
base_url = "https://test.example.com"
default = true

[[site.domains]]
host = "test.example.com"
certificate = "website"

[[site.domains]]
host = "WWW.Test.Example.com."
certificate = "website"

[[site.domains]]
host = "plain.example.com"

[site.certificates.website]
zone = "test.example.com"
extra_domains = ["*.test.example.com"]
alb_default = true
```
Assert generated `site.json` has `Hosts == ["test.example.com","www.test.example.com","plain.example.com"]` and one certificate `{Name:"website", Zone:"test.example.com", Domains:["test.example.com","www.test.example.com","*.test.example.com"], ALBDefault:true}`; assert a site without certificates emits no `"certificates"` key.

Replace `validTestSiteTOML` with the new `[[site.domains]]` shape (two hosts, no certs), and add table-driven invalid cases asserting non-nil errors for: old `hosts`, empty/non-array `domains`, missing/empty/non-string `host`, wildcard/scheme/port/IP/duplicate host, `base_url` host not in domains (plus a pass case with uppercase/trailing-dot/port base_url host matching a normalized domain), unknown domain key, unknown certificate reference, certificate group with no bound domain, invalid certificate name, missing/invalid `zone`, `extra_domains` non-array/empty/duplicate-bound-host/outside-zone/duplicate-extra, SAN >100, duplicate domain across certificate groups, non-bool `alb_default`, and two `alb_default = true` groups in one site.

Update `TestGenerateExampleSite` to assert `meta.Hosts` and `meta.Certificates` contain `website`, zone `guizhouxinfu.com`, domains `["guizhouxinfu.com","www.guizhouxinfu.com","*.guizhouxinfu.com"]`, and `ALBDefault == true`.

Update `sites/guizhouxinfu/site.toml` to the spec example (`[[site.domains]]` for apex+www bound to `website`, `[site.certificates.website]` with `zone`, `extra_domains = ["*.guizhouxinfu.com"]`, `alb_default = true`), keeping `[databases.main]`.

- [ ] **Step 2: Run tests to verify failure.**

Run: `go test ./... -run 'TestGenerateSite|TestGenerateExampleSite' -count=1`
Expected: FAIL with compile/assertion errors for missing domains/certificates behavior.

- [ ] **Step 3: Implement domain/certificate parsing and validation in `sitegen.go`.**

Add `SiteCertificateMeta`; parse `siteRaw["domains"]` via a helper accepting `[]any`/`[]map[string]any` tables; validate each table keys `host`/`certificate`; normalize exact hosts and reject wildcard; validate `base_url` hostname (lowercase, strip trailing dot, `u.Hostname()`) is in domains. Parse `siteRaw["certificates"]` as map keyed by `^[a-z][a-z0-9_-]{0,31}$`, fields `zone`, `extra_domains`, `alb_default`; require each group referenced at least once; expand SANs in domain declaration order followed by `extra_domains`; enforce zone containment, uniqueness across all groups/SANs, `1..100` domains, and at most one `alb_default` per site. If `hosts` exists, return error `%s [site].hosts 已移除；请改用 [[site.domains]] 配置路由域名及可选证书`. Emit `Certificates` in `SiteRuntimeMeta` during `generateSite` (sorted by certificate name for deterministic output).

- [ ] **Step 4: Run task tests.**

Run: `go test ./... -run 'TestGenerateSite|TestGenerateExampleSite|TestXinfu' -count=1`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add sitegen.go sitegen_test.go xinfu_test.go sites/guizhouxinfu/site.toml
git commit -m "feat: move site domains and certificates into site.toml"
```

---

### Task 2: Application config cleanup and site certificate aggregation

**Files:**
- Modify: `config.go`
- Modify: `config_test.go`
- Maybe modify: `main.go` (only if needed to compile until Task 4; keep final signature aligned with Task 4)

**Interfaces:**
- Consumes: `SiteRuntimeMeta`, `SiteCertificateMeta`, `siteIDRe`, `normalizeCertDomain`, `normalizeZone`, `SiteSource`, `findConfigFile`, `resolveSitesRoot`.
- Produces:
  - `type SSLCertTarget struct { SiteID string; Name string; Domains []string; DNSZone string; Default bool }`
  - `AppSSLConfig` drops `Certificates`; `Config` continues to expose `Sites`.
  - `loadConfigFile(path string) (AppSSLConfig, error)` / `loadAppConfig(path string) (AppConfig, error)` reject `[[certificates]]` with a migration error.
  - `type SSLStartupOptions struct { ExplicitConfigPath, ExecutablePath, SitesRoot, Email, ListenerID, Region, ACMEDirectory, DataDir, Version string }`
  - `resolveSSLConfig(opts SSLStartupOptions) (SSLConfig, error)` loads app config (or app-level flags defaults), calls `loadSiteCertTargets(opts.SitesRoot, appCfg.ALBListenerID)`, and returns disabled config when no targets.
  - `loadSiteCertTargets(sitesRoot, listenerID string) ([]SSLCertTarget, error)` scans all `<sitesRoot>/*/site.json`, validates per-site certificates and cross-site uniqueness/default rules, and returns normalized targets.
  - `validateCertTargets(targets []SSLCertTarget, listenerID string) error` checks valid site/name, 1–100 domains, zone containment, duplicate domains/cert IDs, at most one default globally, and exactly one default when listenerID non-empty and targets non-empty.
  - Remove `legacyConfig`, `certFileConfig`, and old `[[certificates]]` parsing; `loadAppConfig` keeps `[sites]`, `[acme]`, `[alb]` and unknown-field errors.

**Steps:**
- [ ] **Step 1: Rewrite/add failing config tests in `config_test.go`.**

Replace old multi-certificate config tests with:
- `TestLoadAppConfig` asserting `[sites]/[acme]/[alb]` parse with defaults (`region=cn-hangzhou`, `root=sites`), unknown keys error, and `[[certificates]]` returns error containing `site.toml` / `site.domains` / `site.certificates`.
- `TestLoadSiteCertTargets` with temp `sitesRoot` directories containing `site.json`: two sites with certs -> targets with `SiteID`, `Name`, final domains, `Default`; site without certificates ignored; listener configured with exactly one default passes; no cert targets returns nil/empty with no error.
- Invalid aggregation cases (all assert error): no default with listener, two defaults (with or without listener), duplicate domain within/across sites, duplicate certificate target identity (duplicate site ID dirs), malformed/missing `site.json`, invalid site ID, invalid cert name/zone/empty domains/>100/outside zone/wildcard zone, duplicate cert name within a site.
- `TestResolveSSLConfig` using a temp `SitesRoot` with a site cert: explicit/auto config file loads app ACME/ALB + site target; no config file uses app-level flags fallback (`Email`, `ListenerID`, `Region`, `ACMEDirectory`) with site target; missing explicit config errors; invalid app config errors; no certs disables SSL (`SSLConfig{}` zero). Remove `TestLegacyConfig` and assertions about `AppSSLConfig.Certificates`.

- [ ] **Step 2: Run tests to verify failure.**

Run: `go test ./... -run 'TestLoadAppConfig|TestLoadSiteCertTargets|TestResolveSSLConfig' -count=1`
Expected: FAIL/compile errors on changed types/functions.

- [ ] **Step 3: Implement config aggregation and cleanup in `config.go`.**

Update types and `loadAppConfig` to populate only app SSL fields/sites root. Detect undecoded `certificates*` keys and return the migration hint; leave other undecoded keys as unknown-field errors. Implement `loadSiteCertTargets` strictly: skip non-directories, read every directory's `site.json` (missing/parse error is an error), validate site ID, map each `SiteCertificateMeta` to `SSLCertTarget{SiteID: meta.ID, ...}` after normalizing fields, then call `validateCertTargets(targets, listenerID)`. Implement `validateCertTargets` including global duplicate domains/IDs and default count rules. Implement `resolveSSLConfig` with `SitesRoot` in options and exact 2-value signature; load app config from found `config.toml`, otherwise build `AppSSLConfig` from options with trimmed defaults (`Region` falls back to `defaultSSLRegion`); call aggregator; return disabled zero config when `len(targets)==0`; otherwise `AppSSLConfig.toSSLConfig(dataDir, version, targets)`. Update `AppSSLConfig.toSSLConfig` signature to accept `targets []SSLCertTarget`.

- [ ] **Step 4: Run task tests.**

Run: `go test ./... -run 'TestLoadAppConfig|TestLoadSiteCertTargets|TestResolveSSLConfig|TestFindConfigFile|TestResolveSitesRoot' -count=1`
Expected: PASS.

- [ ] **Step 5: Update `main.go` call site minimally so the package compiles.**

Change the `resolveSSLConfig` call to the new 2-value signature and pass `SitesRoot: *sitesDir` temporarily; leave full flag/startup cleanup for Task 4.

Run: `go test ./... -run '^$'`
Expected: compile succeeds.

- [ ] **Step 6: Commit.**

```bash
git add config.go config_test.go
git commit -m "feat: aggregate site-owned SSL targets from site metadata"
```

---

### Task 3: Composite certificate identity for SSL state/CAS

**Files:**
- Modify: `ssl.go`
- Modify: `ssl_test.go`

**Interfaces:**
- Consumes: `SSLCertTarget` with `SiteID`/`Name` from Task 2.
- Produces:
  - `func (t SSLCertTarget) ID() string` -> `t.SiteID + "/" + t.Name`
  - `func (t SSLCertTarget) CASPrefix() string` -> `t.SiteID + "-" + t.Name`
  - `sslManager` uses `target.ID()` for `ssl-state.json` map keys, error/log `certificate` labels, `certUsedByOtherTarget`, and `target.CASPrefix()+"-"+timestamp` for CAS upload names.

**Steps:**
- [ ] **Step 1: Update/add failing SSL tests in `ssl_test.go`.**

Set `defaultTarget()` to `SiteID: "guizhouxinfu", Name: "website"` and `apiTarget()` to `SiteID: "guizhouxinfu", Name: "api"`. Update all state map keys to `"guizhouxinfu/website"` / `"guizhouxinfu/api"` and expected CAS name in `TestEnsureRenewsWhenNearingExpiry` to `"guizhouxinfu-website-20261227T090000Z"`. Add `TestCertTargetIdentity` asserting `ID()` and `CASPrefix()` values; keep/add assertion that an old bare key `"website"` does not make a new target valid (reissue occurs).

- [ ] **Step 2: Run tests to verify failure.**

Run: `go test ./... -run 'TestCertTargetIdentity|TestEnsure|TestSSLState' -count=1`
Expected: FAIL: targets lack SiteID/ID methods/state expects old names.

- [ ] **Step 3: Implement identity methods and replace key/name usages in `ssl.go`.**

Add methods on `SSLCertTarget`; replace `target.Name` state lookups/writes with `target.ID()`; use `target.ID()` in logs/errors (`证书 %s`); replace CAS upload prefix with `target.CASPrefix()`; update `certUsedByOtherTarget` parameter semantics to composite ID. Keep ALB sync/renewal behavior unchanged.

- [ ] **Step 4: Run SSL tests.**

Run: `go test ./... -run 'TestCertTargetIdentity|TestEnsure|TestSSL|TestNormalizeDomain' -count=1`
Expected: PASS.

- [ ] **Step 5: Commit.**

```bash
git add ssl.go ssl_test.go
git commit -m "feat: scope SSL state and CAS names by site and certificate"
```

---

### Task 4: Main startup wiring and removal of app-side domain flag

**Files:**
- Modify: `main.go`
- Modify: `config_test.go` (startup/resolve options coverage)

**Interfaces:**
- Consumes: `resolveSSLConfig(SSLStartupOptions) (SSLConfig, error)` and `SSLStartupOptions.SitesRoot` from Task 2.
- Produces:
  - `main.go` resolves `sitesRoot` once via `resolveSitesRoot`, logs fallback on error, then passes it into `resolveSSLConfig`.
  - Remove `-ssl-domain` / `XF_SSL_DOMAIN` flag and `LegacyDomain` option; keep `-ssl-email`, `-alb-listener-id`, `-ssl-region`, `-ssl-acme-directory` as app-level defaults when no `config.toml`.
  - Startup log/behavior: SSL config error logs `加载 SSL 配置失败，跳过自动 SSL`; no `sslSource`/`-ssl-domain` warning branch.

**Steps:**
- [ ] **Step 1: Write failing startup/config tests.**

In `config_test.go`, remove any remaining `LegacyDomain` usage and add tests that:
- `resolveSSLConfig` uses the passed `SitesRoot` (temp dir with site cert) with no `config.toml`, applying app-level flag defaults and returning the site target;
- an invalid site `site.json` causes `resolveSSLConfig` to return an error (main path will log and skip SSL);
- a valid site without certificates returns disabled config;
- `main.go` no longer defines `-ssl-domain` (check by source-level test only if practical; otherwise ensure the flag is removed and documented).

- [ ] **Step 2: Run tests to verify failure.**

Run: `go test ./... -run 'TestResolveSSLConfig|TestMain' -count=1`
Expected: FAIL due main/config signature mismatch.

- [ ] **Step 3: Update `main.go` startup and flags.**

Remove `sslDomain` flag and references. Move `sitesRoot` resolution before SSL config and pass `SitesRoot: sitesRoot`, `SitesDir` removed from SSL options; call `resolveSSLConfig` with 2 returns; remove `sslSource` warning. Keep AK/SK gate, issuer/manager construction, `go sslMgr.Run(ctx)` unchanged. Keep `-base-url`, `-addr`, `-data`, `-trust-proxy`, `-generate`, `-out`, `-sites-dir`, `-config`, `-version`.

- [ ] **Step 4: Run compile/startup tests.**

Run: `go test ./... -run 'TestResolveSSLConfig|TestLoadAppConfig|TestFindConfigFile|TestResolveSitesRoot' -count=1`
Expected: PASS; `go test ./... -run '^$'` compiles all packages.

- [ ] **Step 5: Commit.**

```bash
git add main.go config_test.go
git commit -m "feat: load SSL targets from sites during startup"
```

---

### Task 5: Documentation and build version

**Files:**
- Modify: `README.md`
- Modify: `build.ps1`

**Interfaces:**
- Consumes: implemented configs/APIs from Tasks 1–4.
- Produces: README accurately documents `config.toml` app-only fields, `site.toml` `[[site.domains]]`/`[site.certificates.<name>]`, `site.json` `hosts`+`certificates`, SSL aggregation/composite state keys, removed `-ssl-domain`/`[[certificates]]`/`[site].hosts`; default build version `1.8.0`.

**Steps:**
- [ ] **Step 1: Update README sections.**

Replace all old `[site].hosts` examples/descriptions with `[[site.domains]]` + `[site.certificates.<name>]`; update repo tree (`site.toml`, `site.json`, config docs), site source format and validation rules, `site.json` output description (add `certificates`, derived `hosts`, no DSN/data), template/runtime docs unaffected except domain references, CLI table remove `-ssl-domain` and describe remaining flags as app-level defaults without `config.toml`, config.toml section remove `[[certificates]]` and show migration error, auto SSL section replace certificate config table/lifecycle examples with site config + startup aggregation + target ID `<siteID>/<certName>` and CAS prefix `<siteID>-<certName>`, add note SSL changes require restart, update how-to change domain/cert instructions, backup mention config/site config, build version examples `1.8.0`, and add a v1.8.0 verification placeholder that will be filled after Task 6.

- [ ] **Step 2: Update `build.ps1` default version.**

Change `[string]$Version = "1.7.0"` to `[string]$Version = "1.8.0"`.

- [ ] **Step 3: Verify docs references and build.**

Run: `rg -n "\\[site\\]\\.hosts|\\[\\[certificates\\]\\]|ssl-domain|1\\.7\\.0|site\\.json.*data" README.md build.ps1`
Expected: only intentional migration/removed-history mentions and v1.7.0 historical verification records; no stale current-config examples.

- [ ] **Step 4: Commit.**

```bash
git add README.md build.ps1
git commit -m "docs: document site-owned domains and certificates (v1.8.0)"
```

---

### Task 6: Full test/build/local smoke and ECS deployment verification

**Files:**
- Modify: `README.md` (add v1.8.0 verification record with actual hashes/results)
- Generated artifacts in `dist/` (ignored/not committed unless tracked convention; follow existing repo status)

**Interfaces:**
- Consumes: all tasks 1–5.
- Produces: verified v1.8.0 artifacts, deployed production service, README evidence.

**Steps:**
- [ ] **Step 1: Run full checks.**

Run:
```powershell
go test ./... -count=1
go vet ./...
$env:CGO_ENABLED='0'; go build ./...
.\build.ps1 -Version 1.8.0
```
Expected: all pass; `dist/sites/guizhouxinfu/site.json` contains keys `id/hosts/default/base_url/asset_version/databases/certificates`, no `data`, no DSN; `lib/site-data.js` present; binary builds for Windows/Linux amd64/arm64.

- [ ] **Step 2: Local smoke test.**

Start `dist\tessera-windows-amd64.exe` on a free localhost port with `-sites-dir dist\sites -base-url https://guizhouxinfu.com -data <temp>` and temp SQLite DSN; verify `/api/healthz` returns `1.8.0`, `/` `/services` `/about` `/scope` `/contact` `/privacy` return 200 with company/ICP from `lib/site-data.js`, `/nope` `/site.json` `/lib/site-data.js` return 404, and `[site].certificates` generated output matches spec. Stop process and clean temp.

- [ ] **Step 3: Deploy to ECS (`c-99c959768e5c`).**

Use SSH to `/mnt/app/website`: backup `/mnt/app/website/config.toml` and `/mnt/app/website/sites/guizhouxinfu`; update `config.toml` to remove `[[certificates]]` (keep `[sites]`, `[acme]`, `[alb]`; do not print credentials); upload new Linux binary and site archive; replace binary and site dir while preserving `config.toml`, `aliyun.env`, `data/`; ensure permissions, `systemctl restart tessera`, check `systemctl is-active`, `-version`, journal warnings. For certificate continuity, migrate `data/ssl-state.json` key `website` to `guizhouxinfu/website` only if domains still match the new target; if domains changed, let manager reissue normally, verify ALB default cert remains `29367949-cn-hangzhou` and status Associated, record actual certificate result. Never print secrets.

- [ ] **Step 4: Verify production behavior.**

From local machine verify `https://guizhouxinfu.com/api/healthz` returns `version:1.8.0`; 6 pages 200 and contain company/ICP; `/nope` 404; `/site.json` `/lib/site-data.js` 404; `/mnt/app/website/data/contact.db` existing rows retained and a test `POST /api/contact` writes a row (or if writing new test row, record count before/after; keep data safe); ALB default cert unchanged; no warning/error logs. Compute SHA256 of uploaded binary/site package.

- [ ] **Step 5: Update README verification record with actual hashes/results and commit.**

```bash
git add README.md
git commit -m "docs: record v1.8.0 deployment verification"
```

---

### Task 7: Final review, fixes, merge and push

**Files:**
- Any files changed by review fixes; tests for fixes; README if behavior/verification changes.

**Interfaces:**
- Consumes: branch state after Task 6.
- Produces: reviewed, tested, pushed `main`.

**Steps:**
- [ ] **Step 1: Run fresh whole-branch subagent review.**

Dispatch a fresh `general` subagent with the spec, plan, and branch diff (`git diff main...HEAD`); require findings grouped Critical/Important/Minor and explicit spec coverage check (domain/cert parsing, app config migration errors, aggregation validation, SSL identity/state/CAS, startup order, tests/docs). If Critical/Important findings arise, add failing tests first (RED), fix to GREEN, rerun full checks, rebuild/redeploy if production-visible, and update README hashes/results.

- [ ] **Step 2: Re-run final verification.**

Run: `go test ./... -count=1`, `go vet ./...`, `$env:CGO_ENABLED='0'; go build ./...`
Expected: all pass.

- [ ] **Step 3: Merge and push.**

Ensure clean status, merge branch into `main` (fast-forward or merge commit per repo style), push `origin main`, verify `git rev-parse origin/main` equals local HEAD, delete feature branch if merged, ensure no dist temporary tar/untracked leftovers.
