# Inline Certificate DNS Provider Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans (or subagent-driven-development). Steps use checkbox syntax.

**Goal:** Replace certificate-level `dns_provider` name with per-certificate `[site.certificates.<name>.dns]` configuration (type, credential env names, endpoint, TTL) while keeping credentials in env only.

**Architecture:** `sitegen.go` parses/normalizes `dns` into `SiteCertificateDNS`, emits sanitized `dns` into `site.json`; `config.go` aggregates it into `SSLCertTarget.DNS`; provider factory resolves env names/endpoints/TTL per target; `acme.go`/`dnspod.go`/`aliyun.go` use configured TTL and endpoint.

**Spec:** `docs/superpowers/specs/2026-12-28-inline-certificate-dns-provider-design.md`

## Tasks

### Task 1: Config and site model
Files: `sitegen.go`, `sitegen_test.go`, `config.go`, `config_test.go`, `sites/guizhouxinfu/site.toml`.
- Define `SiteCertificateDNS { Type, KeyIDEnv, KeySecretEnv, Endpoint, TTL }` with JSON fields `type/access_key_id_env/access_key_secret_env/secret_id_env/secret_key_env/endpoint/ttl` via provider-specific output struct or generic normalized fields per type. Choose `SiteCertificateDNS` with all fields `omitempty` and set provider-specific fields; `SSLCertTarget.DNS` same.
- `sitegen.go`: replace `dns_provider` with required `dns` table; validate provider-specific fields/defaults (`ALIBABA_CLOUD_ACCESS_KEY_ID`/`SECRET`, `TENCENTCLOUD_SECRET_ID`/`KEY`, default endpoints, TTL 600 range 60–86400, env regex, endpoint http/https URL trimmed), reject old `dns_provider`/cross-provider fields/unknown fields; output normalized `dns` in `site.json`.
- `config.go`: validate `cert.DNS` in aggregation, build target.DNS; keep domain/default/other rules.
- Tests: update sitegen positive/invalid cases + Xinfu expectation; config tests for target.DNS/defaults/custom env/endpoint/ttl and invalid DNS configs. Update Xinfu `site.toml` with inline `[site.certificates.website.dns]`.
- TDD: write failing tests, implement, run `go test ./... -count=1`, commit.

### Task 2: Provider construction with endpoint/TTL/env
Files: `ssl_drivers.go`, `dnspod.go`, `aliyun.go`, `ssl.go`, `acme.go`, tests.
- `dnsProvider` interface: remove TTL arg from `AddTXTRecord` (provider holds configured TTL) or keep TTL passed from provider config; choose `AddTXTRecord(ctx, zone, rr, value string) (string,error)` storing TTL in provider; update acme uses.
- `newDNSProviderResolver(getenv, targetDNS)` or factory takes target: `dnsProviderResolver func(target SSLCertTarget) (dnsProvider, error)`; Aliyun client supports endpoint override (`NewAliyunClient` or new constructor/field), DNSPod client endpoint override; env names read from target DNS config with defaults; missing env error mentions configured var names; TTL passed to requests.
- `ssl.go` ensureTarget calls resolver with target; existing manager tests fake resolvers updated.
- Tests: DNSPod/Aliyun fake endpoint override + TTL request field + custom env names; missing creds isolated; acme tests updated; full suite.
- Commit.

## Verification
`go test ./... -count=1`, `go vet ./...`, `CGO_ENABLED=0 go build ./...`; docs/deploy in combined v1.10.0 final task.
