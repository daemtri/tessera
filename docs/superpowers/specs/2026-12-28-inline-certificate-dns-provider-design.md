# 证书内联 DNS Provider 配置设计（v1.10.0）

日期：2026-12-28

## 1. 目标

将证书的 DNS provider 从单个类型名扩展为每个证书独立、可配置的 provider 参数表，支持同类型多账号、自定义解析 API endpoint 与 TTL，同时继续只从环境变量读取密钥值。

## 2. 配置模型

移除 `[site.certificates.<name>]` 的顶层 `dns_provider` 字段，改为必填 `dns` 表：

```toml
[site.certificates.website]
zone = "guizhouxinfu.com"
extra_domains = ["*.guizhouxinfu.com"]

[site.certificates.website.dns]
type = "aliyun"                                        # 必填：aliyun | dnspod
access_key_id_env = "ALIBABA_CLOUD_ACCESS_KEY_ID"     # 可选，默认同名
access_key_secret_env = "ALIBABA_CLOUD_ACCESS_KEY_SECRET" # 可选，默认同名
endpoint = "https://alidns.aliyuncs.com"               # 可选，默认 Alidns 官方地址
ttl = 600                                              # 可选，默认 600，范围 60–86400
```

DNSPod：

```toml
[site.certificates.website.dns]
type = "dnspod"
secret_id_env = "TENCENTCLOUD_SECRET_ID"       # 可选，默认同名
secret_key_env = "TENCENTCLOUD_SECRET_KEY"     # 可选，默认同名
endpoint = "https://dnspod.tencentcloudapi.com" # 可选，默认官方地址
ttl = 600                                      # 可选，默认 600，范围 60–86400
```

规则：

- `dns` 必填表；`type` 必填且只允许 `aliyun` 或 `dnspod`。
- `aliyun` 只允许 `type`、`access_key_id_env`、`access_key_secret_env`、`endpoint`、`ttl`；`dnspod` 只允许 `type`、`secret_id_env`、`secret_key_env`、`endpoint`、`ttl`；其他字段/其他 provider 字段报错。
- 环境变量名字段必须匹配 `^[A-Za-z_][A-Za-z0-9_]*$`；只保存变量名，密钥值不进入 `site.toml`/`site.json`/仓库。
- `endpoint` 必须为合法 `http(s)://` URL（去掉末尾 `/`）；默认值分别为 `https://alidns.aliyuncs.com` 与 `https://dnspod.tencentcloudapi.com`。
- `ttl` 必须为 60–86400 的整数；默认 600。
- 缺少环境变量/密钥为空只在签发该证书时返回错误并记录该证书 ERROR，不影响其他证书与站点 HTTP。
- 旧顶层 `dns_provider` 字段报错并提示迁移到 `[site.certificates.<name>.dns]`。

`site.json` 证书输出规范化后的脱敏 `dns` 对象：

```json
{
  "dns": {
    "type": "aliyun",
    "access_key_id_env": "ALIBABA_CLOUD_ACCESS_KEY_ID",
    "access_key_secret_env": "ALIBABA_CLOUD_ACCESS_KEY_SECRET",
    "endpoint": "https://alidns.aliyuncs.com",
    "ttl": 600
  }
}
```

DNSPod 对应 `secret_id_env`/`secret_key_env`；不包含密钥值。

## 3. 运行时模型

- `SSLCertDNS` 结构：

```go
type SSLCertDNS struct {
    Type       string
    KeyIDEnv   string
    KeySecretEnv string
    Endpoint   string
    TTL        int64
}
```

`SSLCertTarget` 以 `DNS SSLCertDNS` 取代 `DNSProvider string`。

- provider 工厂接收目标 DNS 配置，而不是只接收类型名：
  - `aliyun`：从 `KeyIDEnv`/`KeySecretEnv` 读取 AK/SK，构造 Alidns endpoint 可覆盖的客户端；
  - `dnspod`：从 `KeyIDEnv`/`KeySecretEnv` 读取 SecretId/SecretKey，构造 endpoint 可覆盖的 TC3 客户端。
- `dnsProvider` 的 TXT 添加使用目标配置的 `TTL`，不再硬编码 600；endpoint 用于请求与 TC3 签名 host（测试可指向 fake server）。
- Aliyun `DescribeDomainInfo`/DNSPod `DescribeDomainList` 等原有 DNS-01 流程、TXT 清理、ACME 签发与部署驱动逻辑不变。
- 运行时不保存/不记录密钥值；错误日志记录证书 ID、provider 类型与错误摘要。

## 4. 代码改动

- `sitegen.go`：移除顶层 `dns_provider` 解析，新增 `dns` 表解析/校验/默认值填充与 `site.json` 输出；`SiteCertificateMeta` 改为 `DNS SSLCertDNS`。
- `config.go`：站点证书聚合校验 `dns` 配置（type/字段/endpoint/ttl/env 名）并生成 `SSLCertTarget.DNS`；移除旧 provider 字符串校验。
- `acme.go` / `ssl_drivers.go` / `dnspod.go` / `aliyun.go`：`dnsProvider` 按目标配置创建，Aliyun/DNSPod endpoint 与 TTL 可配；移除旧的按名称解析工厂（或改为接收目标 DNS 配置）。
- `sites/guizhouxinfu/site.toml` 迁移为内联 `dns` 配置。
- `README.md`、`build.ps1` 版本 `1.10.0` 与验证记录同步更新。

## 5. 测试

- 生成器：正常解析 Aliyun/DNSPod 默认值与自定义 env 名/endpoint/ttl；拒绝旧 `dns_provider`、缺失/非法 `dns.type`、跨 provider 字段、未知字段、非法 env 名、非法 endpoint/ttl、`dns` 非表；`site.json` 输出脱敏 `dns`。
- 聚合：运行时校验 `dns` 配置，构建 `SSLCertTarget.DNS`；缺失 env 名只影响对应证书；不同证书可使用不同 env 名（多账号隔离）；动态 endpoint/TTL 传递到 provider/签发请求。
- DNSPod/Aliyun：fake HTTP server 覆盖自定义 endpoint 请求路径/Host/TC3 签名/请求体（TTL）、Aliyun endpoint/TTL 参数；密钥值不出现在错误日志/生成产物。
- 回归：`go test ./... -count=1`、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.10.0`、本地/线上冒烟与部署验证。
