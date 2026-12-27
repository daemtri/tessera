# 官网自动 SSL 证书设计

日期：2026-12-27
状态：已确认（待实现）

## 1. 背景与目标

贵州馨抚官网当前以 Go 单二进制部署在阿里云 ECS（i-bp1bcrhljfqc9eh1myzw，192.168.0.216，cn-hangzhou），程序监听 `0.0.0.0:8080`，由后续创建的 ALB 提供公网入口。域名 `guizhouxinfu.com` 已备案并托管在阿里云 DNS（解析记录为空）。

目标：在网站程序内实现 SSL 证书的全生命周期自动化：

- 自动向 Let's Encrypt 申请 `guizhouxinfu.com` 与 `www.guizhouxinfu.com` 的免费证书（ACME DNS-01）。
- 自动通过阿里云接口添加/删除 DNS 验证记录、上传/更新 CAS 证书、更新 ALB HTTPS 监听的默认证书。
- 自动续期：后台定时检查，到期前 30 天自动续签。
- 保持单二进制、单进程、无外部脚本、无 cron。

说明：阿里云「个人测试证书（免费版）」目前没有公开的领取/下单 OpenAPI（V1 接口返回 `InsufficientQuota`，V2 需要在控制台领取实例），因此证书签发渠道采用 Let's Encrypt（90 天，ACME DNS-01）。

## 2. 非目标

- 不自动创建或修改域名注册、ICP 备案、RAM 用户或策略。
- 不自动创建 ALB、服务器组、DNS A/CNAME 解析记录（这些由部署流程通过阿里云接口一次性完成）。
- 不管理多个独立 DNS Zone；`-ssl-domain` 即 DNS Zone。
- 不自动删除历史证书；续期时上传新证书并切换监听，旧证书保留。
- 不实现付费证书或阿里云免费证书控制台领取。

## 3. 架构与组件

新增/修改文件：

- `ssl.go`：证书生命周期管理（状态文件、ACME 订单、DNS-01、CAS 上传、ALB 更新、定时循环）。
- `aliyun.go`：阿里云 RPC 客户端（签名、请求，仅实现所需 Action）。
- `main.go`：新增命令行参数/环境变量，启动 SSL 管理协程，优雅退出时取消。
- `app.go`：HTTP→HTTPS 301 重定向中间件。
- `README.md`：配置、权限策略、部署与续期说明。
- `go.mod`：新增 `golang.org/x/crypto`（唯一第三方依赖，使用其中的 `acme` 包）。

依赖约束：除 `golang.org/x/crypto` 外，其余均使用 Go 标准库；阿里云接口签名与 HTTP 调用自行实现。

## 4. 配置项

命令行参数优先于环境变量：

| 参数 | 环境变量 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `-ssl-domain` | `XF_SSL_DOMAIN` | 空 | 主域名（如 `guizhouxinfu.com`），启用自动 SSL；证书自动包含主域名与 `www.<域名>`，DNS Zone 即该主域名 |
| `-ssl-email` | `XF_SSL_EMAIL` | 空 | Let's Encrypt 账户联系邮箱，可选 |
| `-alb-listener-id` | `XF_ALB_LISTENER_ID` | 空 | 要更新默认证书的 ALB HTTPS 监听 ID；为空时只签发并上传 CAS，不更新 ALB（首次签发引导用） |
| `-ssl-region` | `XF_SSL_REGION` | `cn-hangzhou` | CAS/ALB 地域 |
| `-ssl-acme-directory` | `XF_SSL_ACME_DIRECTORY` | Let's Encrypt 生产目录 | 测试用：可指向 Let's Encrypt Staging |

凭证仅来自环境变量（不写入 CLI 参数、配置文件、日志或仓库）：

- `ALIBABA_CLOUD_ACCESS_KEY_ID`
- `ALIBABA_CLOUD_ACCESS_KEY_SECRET`

现有参数保持：

- `-base-url https://guizhouxinfu.com`：设置后开启 HTTP→HTTPS 重定向。
- `-trust-proxy`：信任 ALB 传入的 `X-Real-IP` / `X-Forwarded-For`。
- `-data /mnt/app/website/data`：保存留言、ACME 账户密钥与 SSL 状态文件。

## 5. 证书生命周期

### 5.1 启动与定时

- 配置 `-ssl-domain` 后，启动时立即执行一次 `ensure()`，随后后台 goroutine 每 12 小时执行一次。
- 续期阈值：证书到期时间距今不足 30 天（720h）即续签。
- 收到 SIGINT/SIGTERM 时取消后台任务，不阻塞优雅关闭。
- 任一外部调用失败只记录日志（不含密钥），不终止 HTTP 服务；下个周期自动重试，旧证书继续生效。

### 5.2 本地状态

数据目录（`-data`）下保存：

- `acme-account.key`：ACME 账户私钥（ECDSA P-256，PEM，权限 0600），首次运行生成并注册账户，后续复用。
- `ssl-state.json`：JSON，权限 0600，字段：
  - `domain`：主域名
  - `domains`：证书包含的域名列表（主域名与 `www.<域名>`）
  - `cert_identifier`：CAS 上传后的证书全局 ID
  - `not_after`：证书到期时间（RFC3339）
  - `issued_at`：签发时间（RFC3339）

状态文件使用临时文件 + 原子重命名写入。证书私钥只保存在内存中并上传 CAS，不落盘。

### 5.3 ensure() 流程

1. 读取 `ssl-state.json`；若 `domain`、`domains` 匹配，且 `not_after` 距今超过 30 天，则视为证书有效：
   - 若配置了 `-alb-listener-id`，确认监听默认证书是否为 `cert_identifier`，不一致则调用 ALB 更新；一致则跳过。
   - 结束。
2. 否则签发新证书：
   1. 构造 ACME 订单，标识符为 `[domain, "www."+domain]`。
   2. 对每个授权读取 DNS-01 challenge；计算 TXT 记录：
      - 主域名：RR `_acme-challenge`，域名 `domain`
      - www 子域名：RR `_acme-challenge.www`，域名 `domain`
      - 值为 ACME challenge 的 DNS TXT 内容，TTL 600。
   3. 调用 Alidns `AddDomainRecord` 添加 TXT 记录；如返回记录 ID 则保存用于清理。
   4. 等待权威 DNS 生效：解析 Zone 的权威 NS（`DescribeDomainInfo`），逐个查询该 NS 的 TXT 记录，直到出现期望值；总超时 2 分钟。
   5. 调用 ACME `Accept` 触发验证，轮询授权/订单状态直到 Ready（超时 3 分钟）。
   6. 本地生成 ECDSA P-256 私钥与 CSR（SAN 为主域名与 www），Finalize 订单并轮询直到 Valid，下载完整证书链 PEM。
   7. 无论成功失败，`defer` 调用 Alidns `DeleteDomainRecord` 清理本次添加的 TXT 记录。
   8. 调用 CAS `UploadUserCertificate`：
      - `Name`：`<domain>-<UTC 时间戳>`（同一账号下不重复）
      - `Cert`：完整证书链 PEM
      - `Key`：私钥 PEM
      - 得到证书全局 ID（CertIdentifier，形如 `<CertId>-<region>`）。
   9. 若配置了 `-alb-listener-id`，调用 ALB `UpdateListenerAttribute` 将监听默认证书设为新证书。
   10. 写入 `ssl-state.json`（先写证书信息；若第 9 步失败，仍保存新证书 ID，下个周期会再次尝试更新 ALB）。

### 5.4 阿里云接口清单

使用 RPC 风格签名（HMAC-SHA1，Query 参数规范排序编码）HTTPS 调用：

- Alidns（Version `2015-01-09`）：`AddDomainRecord`、`DeleteDomainRecord`、`DescribeDomainInfo`
- CAS（Version `2020-04-07`）：`UploadUserCertificate`
- ALB（Version `2020-06-16`）：`UpdateListenerAttribute`、`ListListenerCertificates`

### 5.5 HTTP→HTTPS 重定向

- 当 `-base-url` 以 `https://` 开头时启用。
- 判断请求头 `X-Forwarded-Proto`（由 ALB 监听开启注入）等于 `http`，且路径不是 `/api/healthz` 时，返回 301 跳转到 `https://<Host><RequestURI>`；健康检查保持 200 以免 ALB 探活失败。
- 直连本机（未经过 ALB、无 `X-Forwarded-Proto`）不触发重定向，方便本机测试与 ALB 回源。

## 6. 凭证与权限

新建专用 RAM 用户 `xinfu-website-ssl`，仅授予自定义策略所需动作：

- Alidns：`AddDomainRecord`、`DeleteDomainRecord`、`DescribeDomainInfo`
- CAS：`UploadUserCertificate`
- ALB：`UpdateListenerAttribute`、`ListListenerCertificates`

ALB 动作尽量使用监听资源 ARN 限定到 `xinfu-website-alb` 的 HTTPS 监听；DNS/CAS 动作如不支持资源级授权则资源为 `*`。

服务器侧：

- `/etc/xinfu-site/aliyun.env`：`ALIBABA_CLOUD_ACCESS_KEY_ID=...`、`ALIBABA_CLOUD_ACCESS_KEY_SECRET=...`，`root:root`、权限 0600。
- systemd 服务通过 `EnvironmentFile=/etc/xinfu-site/aliyun.env` 注入环境变量。
- AK/SK 不进入仓库、不打印到日志。

## 7. ALB 与 DNS 部署步骤

资源现状（cn-hangzhou）：

- ECS：`i-bp1bcrhljfqc9eh1myzw`，私网 IP `192.168.0.216`，安全组 `sg-bp1i5y1c0otlityabb0z`（当前未放行 8080）。
- VPC：`vpc-bp1w78itzt65pl6gfytkm`（`192.168.0.0/16`）。
- 交换机：`vsw-bp15fbm4yrs1e26jlcq0q`（cn-hangzhou-b，`192.168.0.0/24`）、`vsw-bp1gkg0i7giyu9qthou38`（cn-hangzhou-j，`192.168.1.0/24`）。
- 域名：`guizhouxinfu.com`（阿里云 DNS，Zone ID `eb48aa002a7c458ca6cd31d2a23c4410`，当前无解析记录）。

部署顺序：

1. 构建并部署新版程序（暂不带 `-alb-listener-id`），配置 `-ssl-domain guizhouxinfu.com`、`-ssl-email`、`-base-url https://guizhouxinfu.com`、`-trust-proxy` 与阿里云凭证环境文件；启动后程序完成首次签发并上传 CAS，日志与 `ssl-state.json` 中输出证书全局 ID。
2. 创建 ALB：基础版（Basic）、按量付费（PostPay）、公网（Internet），位于上述 VPC 的两个交换机（cn-hangzhou-b / cn-hangzhou-j），名称 `xinfu-website-alb`。费用：实例费约 0.049 元/小时（≈35.8 元/月）+ LCU（0.049 元/LCU·小时）+ 公网 EIP 流量费；基础版不支持 ALB 原生重定向，故由程序 301 重定向，避免升级标准版（约 0.147 元/小时）。
3. 创建服务器组：`xinfu-website-sg`，类型 Instance，后端协议 HTTP，端口 8080，健康检查 HTTP `/api/healthz`（端口 8080），开启健康检查；添加 ECS `i-bp1bcrhljfqc9eh1myzw`（端口 8080，权重 100）。
4. 在 ECS 安全组 `sg-bp1i5y1c0otlityabb0z` 添加入方向规则：允许 TCP 8080 来自 `192.168.0.0/16`（仅 VPC 内网，供 ALB 回源）。
5. 创建 HTTPS 443 监听：默认证书为步骤 1 得到的证书 ID，默认动作转发到服务器组；开启 `X-Forwarded-Proto`、`X-Forwarded-For`。
6. 创建 HTTP 80 监听：默认动作转发到同一服务器组；开启 `X-Forwarded-Proto`（程序负责 301 跳转，健康检查路径豁免）。
7. 更新 systemd 服务配置：加入 `-alb-listener-id <HTTPS 监听 ID>`，重启服务；程序确认监听证书一致后进入日常续期检查。
8. 阿里云 DNS 添加解析：`@` 与 `www` 指向 ALB 的公网地址（按 ALB 返回使用 CNAME 或 A 记录；若根域名 CNAME 不被接受则使用 ALB 公网 IP 的 A 记录）。
9. 清理临时验证记录（程序自动删除 TXT；确认无残留）。

## 8. 错误处理

- 阿里云 API 返回非 2xx 或错误码：记录 Action、RequestId、错误码与消息（脱敏），不输出 AK/SK。
- DNS 生效等待超时或 ACME 验证失败：删除本次 TXT 记录，保留现有证书与状态不变，下个周期重试。
- CAS 上传失败：不更新状态，不切换 ALB。
- CAS 上传成功但 ALB 更新失败：保存新证书状态；下个周期重试 ALB 更新（证书仍在有效期内亦可触发对齐）。
- 状态文件损坏：视为无状态重新签发。
- ACME 账户注册/续期失败：不影响网站 HTTP 服务运行。

## 9. 测试与验证

- 单元测试：
  - 阿里云 RPC 签名（使用官方文档示例参数/固定向量校验）。
  - TXT 记录 RR/FQDN 计算（主域名与 www）。
  - 续期判断（无状态、剩余 >30 天、剩余 <30 天、域名不匹配）。
  - 状态文件读写与损坏容错。
- 集成验证（部署到 ECS）：
  - 用 Let's Encrypt Staging 目录验证 DNS-01 全流程与 TXT 清理。
  - 切换到生产目录完成首次签发，确认证书包含 `guizhouxinfu.com` 与 `www.guizhouxinfu.com`。
  - 确认 ALB `ListListenerCertificates` 默认证书为新证书。
  - 通过 DNS 访问 `https://guizhouxinfu.com` 与 `https://www.guizhouxinfu.com`，检查证书链、ICP 页面渲染。
  - 访问 `http://guizhouxinfu.com` 返回 301 到 https；`/api/healthz` 返回 200 JSON。
  - 模拟状态文件剩余有效期 <30 天，确认触发续期并更新 ALB。
- 回归：`gofmt`、`go vet ./...`、`go test ./...`、`go build` 通过，原有留言表单与页面正常。

## 10. 交付物

- 代码变更与单元测试。
- 更新后的 `README.md`（配置表、RAM 权限、自动 SSL 说明、依赖变化）。
- 构建产物（Windows/Linux amd64/Linux arm64）与 git 提交。
- 已部署的 ECS 服务、ALB、证书、DNS 解析与验证结果说明。
