# SSL DNS Provider and Deploy Drivers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make each site certificate choose its own DNS-01 provider (`aliyun` or `dnspod`) and deployment driver (`aliyun-alb` or `local`), with ACME email/directory read only from `config.toml`.

**Architecture:** `sitegen.go` parses/validates `dns_provider` and nested `deploy` in each certificate and emits normalized `site.json`; `config.go` aggregates targets and validates `deploy.default` per ALB listener. `acme.go` receives a `dnsProvider` per issue. New `dnspod.go` and deploy-driver modules implement provider/driver interfaces; `ssl.go` coordinates state/retries and `main.go` wires factories without requiring global credentials.

**Tech Stack:** Go 1.24, BurntSushi/toml, existing Aliyun RPC/ACME/ALB stack, new Tencent Cloud DNSPod TC3-HMAC-SHA256 HTTP client, local filesystem deployment.

**Spec:** `docs/superpowers/specs/2026-12-28-ssl-provider-deploy-drivers-design.md`

## Global Constraints

- `CGO_ENABLED=0`, Go `1.24.0`; no new third-party dependencies.
- `config.toml` only allows `[sites]` and `[acme]` (`email`, `directory`); ACME must not be configured via CLI/env (`-ssl-email`, `-ssl-acme-directory`, `XF_SSL_*` removed) and domains/certificates/provider/driver never live in `config.toml`.
- `site.toml` remains Go-only; content data stays in `lib/site-data.js`; top-level content data and `[[pages]]` rejected.
- Credentials only from env: `ALIBABA_CLOUD_ACCESS_KEY_ID`/`ALIBABA_CLOUD_ACCESS_KEY_SECRET`, `TENCENTCLOUD_SECRET_ID`/`TENCENTCLOUD_SECRET_KEY`; never write/log secrets or private keys.
- Preserve ACME issuance/renewal, state v2, CAS history, ALB default+SNI sync/retry, site runtime hot reload, JS/database/contact behavior, no secrets in logs/site.json.
- Version `1.9.0`; update README/build.ps1/Xinfu config and complete deployment verification.

## Review Focus

- `config.toml` containing `[alb]`, `[[certificates]]`, or `[acme].region` must fail with a migration message; ACME email/directory must only come from config.toml (no env/flag fallback), and a missing config.toml uses Let's Encrypt defaults without crashing.
- Each certificate with `dns_provider = "dnspod"` must use DNSPod API requests with correct TC3-HMAC-SHA256 signature/headers/bodies and delete using both zone and record ID; a missing Tencent secret must fail only DNSPod certificates while aliyun certificates still work.
- `deploy.driver = "local"` must reject `listener_id`/`region`/`default`, write only under `<data-dir>/certs/<siteID>/<certName>/{fullchain.pem,privkey.pem}` with correct modes/atomic replace, and missing/mismatched files must trigger re-issuance rather than repeated silent skip.
- `deploy.default` is validated per `listener_id`: each listener with `aliyun-alb` targets has exactly one default; different listeners each have one; multiple listeners must be independently synced without cross-listener interference.
- Mixed targets (`aliyun`+`aliyun-alb`, `dnspod`+`local`, multiple providers/drivers in one process) must route each target to the right provider/driver; provider/deployer credential errors affect only that target and never stop HTTP serving.

---

### Task 1: Config and site metadata model

**Files:**
- Modify: `sitegen.go`, `sitegen_test.go`, `sites/guizhouxinfu/site.toml`
- Modify: `config.go`, `config_test.go`
- Modify: `main.go` only as needed to compile until Task 4 (or do minimal updates)

**Interfaces:**
- `SiteCertificateDeployMeta { Driver string json:"driver"; ListenerID string json:"listener_id,omitempty"; Region string json:"region,omitempty"; Default bool json:"default,omitempty" }`
- `SiteCertificateMeta` replaces `ALBDefault` with `DNSProvider string json:"dns_provider"` and `Deploy SiteCertificateDeployMeta json:"deploy"`.
- `SSLCertDeploy { Driver, ListenerID, Region string; Default bool }`; `SSLCertTarget` adds `DNSProvider string` and `Deploy SSLCertDeploy` (remove top-level `Default`).
- `config.toml` fileConfig only accepts `[sites] root` and `[acme] email/directory`; remove `[alb]`, `region`, and certificate parsing; `AppSSLConfig` only Email/ACMEDirectory; `SSLConfig` removes Region/ALBListenerID.
- `validateCertTargets(targets []SSLCertTarget) error` validates provider/driver and defaults per listener.
- `loadSiteCertTargets(sitesRoot string) ([]SSLCertTarget, error)` and `resolveSSLConfig(opts SSLStartupOptions) (SSLConfig, error)` with options `ExplicitConfigPath, ExecutablePath, SitesRoot, DataDir, Version` only.

**Steps:**
- [ ] Write failing `sitegen_test.go` tests updating certificate TOMLs to include `dns_provider`/`deploy`; add positive multi-certificate test with aliyun-alb + local/dnspod; assert `site.json` fields for both. Add invalid cases: missing/unknown `dns_provider`, missing/unknown `deploy.driver`, old `alb_default`, `aliyun-alb` missing listener/invalid types, `local` with listener/region/default, old cert fields. Update Xinfu expected cert meta.
- [ ] Update `sites/guizhouxinfu/site.toml` cert block with `dns_provider = "aliyun"` and `[site.certificates.website.deploy] driver = "aliyun-alb"`, `listener_id = "lsn-5rt44j9d9ib4xkqjse"`, `region = "cn-hangzhou"`, `default = true`.
- [ ] Rewrite/adjust `config_test.go`: `TestLoadAppConfig` accepts only `[sites]`/`[acme]` (email/directory), rejects `[alb]`/`[[certificates]]`/`[acme].region` with migration messages; `TestLoadSiteCertTargets` asserts target DNSProvider/Deploy; per-listener default validation tests (same listener 0/2 defaults fail; two listeners each one default pass; local ignores defaults); provider/driver invalid cases; `resolveSSLConfig` tests with config ACME only and no env flag fallback.
- [ ] Run tests RED, implement model/parser/validation in `sitegen.go`/`config.go`/minimal main compile, run selected + full tests GREEN, commit.

### Task 2: DNS provider abstraction, Aliyun adapter, DNSPod client

**Files:**
- Create: `dnspod.go`, `dnspod_test.go`
- Modify: `acme.go`, `acme_test.go`, `aliyun.go`, `aliyun_test.go`
- Create: `ssl_drivers.go` (provider factory/adapter; deployers may be added Task 3)

**Interfaces:**
- `dnsProvider interface { AddTXTRecord(ctx, zone, rr, value string, ttl int64) (string,error); DeleteRecord(ctx, zone, recordID string) error; AuthoritativeServers(ctx, zone string) ([]string,error) }`
- `acmeIssuer.Issue(ctx, dns dnsProvider, zone string, domains []string)`; `newACMEIssuer(cfg ACMEConfig, log *slog.Logger)` (no DNS arg); `addTXTRecords(ctx,dns,zone,records)`, `cleanupTXTRecords(dns,zone,ids)`.
- `aliyunDNSProvider` adapts `AliyunClient` Alidns methods to `dnsProvider`.
- `dnspodClient` with TC3-HMAC-SHA256 sign/request helpers; methods `createRecord(ctx, zone, rr, value string, ttl int64) (string,error)`, `deleteRecord(ctx, zone, recordID string) error`, `effectiveDNS(ctx, zone string) ([]string,error)`; `dnspodProvider` implements `dnsProvider` using env credentials via factory.
- `dnsProviderResolver func(name string) (dnsProvider, error)` in runtime factory.

**Steps:**
- [ ] Write failing `dnspod_test.go` fake-server tests for CreateRecord/DeleteRecord/DescribeDomainList request bodies, `X-TC-Action`, `X-TC-Version=2021-03-23`, host/content-type, verifiable TC3 Authorization signature (recompute or assert deterministic signature with fixed timestamp/nonce), response parsing (RecordId/EffectiveDNS), API error response, missing zone match error, secret not leaked in error text.
- [ ] Update `acme_test.go` fake DNS to new interface and `Issue` calls; add test proving per-call provider is used (Alidns/NS/TXT calls against passed provider).
- [ ] Run RED, implement DNSPod client/provider and Aliyun adapter; refactor `acme.go`; update `aliyun_test.go` adapters; run selected/full tests GREEN, commit.

### Task 3: Deploy driver abstraction, Aliyun ALB and local drivers

**Files:**
- Create: `deploy.go`, `deploy_aliyun_alb.go`, `deploy_local.go`, `deploy_test.go`
- Modify: `ssl.go` (extract ALB/CAS logic), `aliyun.go` if needed
- Modify: `ssl_test.go` (adapt fakes/tests to deployers)

**Interfaces:**
- `certificateDeployer interface { Provision(ctx, target, issued) (string,error); Validate(ctx,target,certID) error; Sync(ctx,target,certID,previousID string, otherTargetUses func(string) bool) error }`
- `aliyunALBDeployer` holds `sslCertStore`/`sslALB`/log/now/poll interval/timeout; Provision uploads CAS name `<CASPrefix>-<UTC>`; Sync moves existing listener/default/SNI logic using `target.Deploy.ListenerID`, `target.Deploy.Default`; Validate nil.
- `localDeployer { dataDir string }`: fixed paths, atomic writes, hash `local:<sha256(fullchain PEM)>`, modes, Validate/Sync.
- `deployerResolver func(target SSLCertTarget) (certificateDeployer, error)`.

**Steps:**
- [ ] Write failing `deploy_test.go` tests: local provision writes fixed paths/modes/atomic replace, returns hash; Validate rejects missing/mismatched files/empty key; Sync succeeds only matching; Aliyun driver preserves default/SNI/list listener behaviors using fakes; factory returns local without credentials, aliyun-alb requires Aliyun env and uses target region.
- [ ] Adapt `ssl_test.go` `newTestManager` helpers to new manager wiring; keep existing renewal/ALB tests as manager tests using real `aliyunALBDeployer` or fake deployers. Add mixed local/ALB tests with separate provider/driver factories; missing credentials for one target does not fail another.
- [ ] Run RED, implement drivers/factory; keep existing tests GREEN, commit.

### Task 4: SSL manager orchestration, ACME config, startup wiring

**Files:**
- Modify: `ssl.go`, `ssl_test.go`, `main.go`, `config.go`, `config_test.go`
- Modify: `acme.go`, `acme_test.go` as needed for config issuer
- Modify: `sites/guizhouxinfu/site.toml` already Task 1

**Interfaces:**
- `newSSLManager(cfg SSLConfig, log *slog.Logger, issuer certificateIssuer, dnsResolver dnsProviderResolver, deployerResolver deployerResolver) *sslManager`
- `ensureTarget` selects deployer first, validates state via deployer.Validate, issues via per-target DNS provider, provisions/syncs via deployer; provider/deployer errors isolated per target.
- `main.go` removes `-ssl-email`, `-ssl-acme-directory`, `-ssl-region`, `-alb-listener-id` flags/env; reads ACME email/directory from config.toml via `resolveSSLConfig`; creates `SSLRuntimeFactory` and manager when `len(sslCfg.Certificates)>0` without global AK/SK gate.
- `newACMEIssuer(cfg, log)` takes ACME email/directory/dataDir/userAgent from config/CLI data dir.

**Steps:**
- [ ] Add failing manager/startup tests: target provider selection; local deploy triggers local Provision/Validate/Sync and no CAS/ALB; invalid/missing local files cause reissue; missing provider/driver creds error only that target; two listeners each default sync independently; state previous cleanup; config ACME values flow to issuer; `resolveSSLConfig` has no flag/env fallback and returns ACME config from config.toml.
- [ ] Run RED, implement manager refactor/starter wiring; remove old flags; fix compile/tests; run full tests GREEN, commit.

### Task 5: Docs, version, Xinfu configuration

**Files:**
- Modify: `README.md`, `build.ps1`

**Steps:**
- [ ] Update README for new config.toml ([sites]/[acme] only, no [alb]/region/domain/provider/driver), site.toml certificate `dns_provider` + `deploy` examples, env credentials, provider/driver behavior, local paths/modes, per-listener default validation, migration/removal notes, test/verification sections and v1.9.0 placeholders. Update `build.ps1` default `1.9.0`.
- [ ] Verify no stale config instructions; commit docs/build.

### Task 6: Build, local smoke, ECS deployment, verification record

**Files:**
- Modify: `README.md` verification record; generated `dist/` artifacts if tracked.

**Steps:**
- [ ] Run `go test ./... -count=1`, `go vet ./...`, `CGO_ENABLED=0 go build ./...`, `.\build.ps1 -Version 1.9.0`; inspect `dist/sites/guizhouxinfu/site.json` has `dns_provider` and `deploy.driver` and no data/DSN.
- [ ] Local temp SQLite smoke: healthz 1.9.0, 6 pages, 404/security paths, contact POST; local deploy driver unit smoke via tests (and optionally temporary local deploy test). Clean artifacts.
- [ ] Deploy ECS `c-99c959768e5c`: backup config.toml/site/ssl-state to backups/v1.9.0; update config.toml remove `[alb]`/`[acme].region` keeping `[sites]`/`[acme]`; upload binary/site archive; replace; preserve `aliyun.env`, `data/`; restart; verify active/version/journal warnings; migrate/verify `ssl-state.json` target `guizhouxinfu/website` still valid and ALB default `29367949-cn-hangzhou`; verify pages/healthz/404 `/site.json` `/lib/site-data.js`/contact POST + existing rows; record hashes.
- [ ] Update README v1.9.0 verification record, commit (including tracked dist if convention).

### Task 7: Final review, fixes, merge and push

**Files:** review fixes/tests/README as needed.

**Steps:**
- [ ] Run fresh whole-branch subagent review against spec/plan/Review Focus; sort findings; fix Critical/Important with RED→GREEN tests and rerun full suite; ledger minors/rulings.
- [ ] Final `go test ./... -count=1`/`go vet ./...`/build; merge branch into `main`, push `origin main`, delete feature branch, clean scratch workspace.
