# 同一域名下路径挂载站点设计（方案 A）

**状态：** 已批准
**日期：** 2027-01-02

## 1. 背景与目标

当前每个站点只按 `Host` 路由，同一域名只能属于一个站点。目标是在**一个域名**下用不同路径挂载多个独立站点，例如 `example.com/inkos`、`example.com/go`、`example.com/admin`，所有站点平级，不引入“主站/父子站点”关系：

- 每个站点仍独立配置 runtime、数据库、Wasm、静态目录与 `runtime_timeout`。
- 站点自己声明占用的 `(host, path_prefix)`；`/` 只是普通路径，不要求存在根路径站点。
- 证书按域名（SNI）共享：由某个配置了 `certificate` 的站点负责签发/部署，其他同域名的路径站点直接复用；`deploy.driver = "local"` + `server.https_listen` 同样共享。
- 每个挂载前缀是独占命名空间：宿主先按外部路径选站点并剥离前缀，子站点内部 `/static/...` 等路径互不冲突。

## 2. 范围与非目标

### 2.1 范围

- `tessera-config`：`[[domains]]` 新增可选 `path`；路径规范化/校验；`base_url` 的 host+path 匹配；站点内 `(host,path)` 去重。
- `tessera-ssl`：证书域名（SAN）忽略 `path`，同一域名跨证书目标重复校验；本地证书按 host 查找不受 path 影响。
- `tessera-host`：
  - 注册表路由表扩展为 `(host, path_prefix) -> site`，精确 Host > 通配 Host > default，同一 Host 下最长路径前缀优先，段边界匹配。
  - 请求路径剥离；`/prefix` 自动 308 到 `/prefix/`；挂载匹配先于根站点 runtime/static/proxy/notFound。
  - 静态文件按外部前缀隔离；子站点内 `app.static("/static", ...)` 保持不变。
  - HTTP→HTTPS 重定向按原始外部路径生成，避免子站点 `base_url` 路径重复拼接。
  - 本地 HTTPS SNI 证书解析仍按 host 选择；同域名的无证书路径站点共用证书归属站点的本地证书。
- 站点管理台草稿/保存保留 `path` 字段（不因可视化编辑丢失）。
- 测试与 README。

### 2.2 非目标

- 不做全局域名/证书配置解耦（那是方案 B，不采用）。
- 不做自动 HTML/JS 资源 URL 重写；子站点静态资源链接统一使用 `base_url`（含挂载路径）或相对路径，写死根绝对路径 `/static/...` 会命中根路径站点。
- 不做同源 `Location`/`Set-Cookie` 自动前缀重写（首版保持原样，由站点使用 `base_url`/相对路径或自行设置 Cookie Path）。
- 不做路径通配符、正则路径、URL 重写规则、反向代理 upstream 路由表。
- 不改变现有仅 Host 路由的站点行为与 `base_url` 配置兼容性。

## 3. 配置模型

`[[domains]]` 新增可选 `path`，缺省为 `"/"`：

```toml
# 证书归属站点（路径不必是 /）
base_url = "https://example.com/admin"
[[domains]]
host = "example.com"
path = "/admin"
certificate = "main"

[certificates.main]
zone = "example.com"
challenge = "dns-01"
[certificates.main.dns]
type = "aliyun"
# ...
[certificates.main.deploy]
driver = "local"

# 其他路径站点：不写 certificate
base_url = "https://example.com/inkos"
[[domains]]
host = "example.com"
path = "/inkos"
```

校验规则：

- `path` 缺省为 `/`；需以 `/` 开头，去除首尾空白；`"/"` 或形如 `/a`、`/a/b` 的段路径；禁止空段（`//`）、尾部 `/`（根路径除外）、`.`/`..` 段、`?`、`#`、`*`、空白/控制字符、反斜杠；错误字段 `domains[i].path`。存储为规范化后的无尾斜杠形式（根为 `/`）。
- 站点内同一个 `(host, path)` 重复报错（同一 host 不同 path 允许）。
- `base_url` 必须存在一个 `[[domains]]` 条目同时覆盖其 host（精确或单层通配符）与路径：URL path 归一化（空/`/` → `/`，去尾部 `/`）后必须等于某个 domain 条目的 `path`；否则报错 `base_url 的主机或路径不在 domains 中`。
- `certificate` 绑定只看 `host`，`path` 不参与 SAN：证书目标的域名收集继续取绑定该证书的 `domain.host` + `extra_domains`（host 去重）；路径不影响证书签发/部署。
- 跨站点证书归属校验：同一域名（精确字符串）不能出现在多个证书目标的 SAN 中；`collect_targets` 返回 `SslTargetsError::DuplicateCertificateDomain { domain, first, second }`。无证书的路径站点不参与该检查，直接复用同 host 的证书。
- 现有 DNS/HTTP/TLS-ALPN 验证、部署驱动、ALB listener 默认证书规则不变。

## 4. 宿主路由与请求处理

### 4.1 注册表路由

`SiteRegistry` 维护按 host 分组的路径路由表：

```rust
struct PathRoute { path: String, slot: Arc<SiteSlot> }
// exact: HashMap<String, Vec<PathRoute>>（按 path 长度降序，同长按站点顺序）
// wildcards: HashMap<String, Vec<PathRoute>>
// default_slot: Option<Arc<SiteSlot>>（仅根路径兜底）
```

- 精确 Host 路由组非空时只在该组内匹配，失败返回 404（不落到通配/default）；否则匹配单层通配 Host 组；都不存在时落到 `default = true` 站点根路径（现有行为）。
- 同组内最长 `path` 前缀匹配，要求段边界：`/` 匹配所有；`/go` 匹配 `/go`、`/go/...`，不匹配 `/google`。
- 相同 `(host, path)` 视为冲突：沿用现有跨站点冲突语义（站点目录名排序先到先得，后加载站点拒绝并记录 ERROR）；同一 host 不同 path 可共存。
- 新增 `resolve_request(host, path) -> Option<RouteMatch { slot, mount_path: String, needs_trailing_slash: bool }>`；保留 `resolve(host)` 供证书/兼容用途（返回该 host 根路径路由或首个匹配路由）。
- `has_host` 判断任意路径路由存在。

### 4.2 Router 流程

顺序保持：ACME 验证路径 → `/api/healthz` → HTTPS 重定向 → 未知 Host 重扫 → 路由匹配 → proxy/runtime。

- 路由匹配：`mount_path != "/"` 且请求 path 恰好等于 mount path（无尾 `/`）时，返回 `308 Permanent Redirect`，`Location = mount_path + "/" + 原查询串`。
- 匹配后构造子站点内部 URI：剥离 mount 前缀（`/inkos/foo` → `/foo`，`/inkos/` → `/`），保留 query；根站点保持原路径。
- 子站点内部 `runtime.proxy_table().match_request` 与 runtime `RuntimeRequest.uri` 都使用剥离后的 URI；`Host` 头保持原值；`is_api` 判断基于原始外部路径（`/api` 宿主级路径优先）与子站点处理保持现有语义。
- `base_url` 在站点加载时已经是 `https://example.com/inkos`：JS `app.baseURL`、模板 `base_url` 自然带前缀；`ctx.path`/模板 `current_path` 为剥离后的站点内路径。
- 静态文件：子站点 `app.static("/static", "public")` 接收 `/static/...`，与根站点/其他挂载站点完全隔离。
- HTTP→HTTPS 重定向：若命中站点 `base_url` 为 `https://host/prefix`，重定向目标使用该 URL 的 `https://host` 源加上**原始外部 path+query**，不重复拼 `/prefix`。

### 4.3 HTTPS 与证书共享

- 本地 HTTPS SNI 解析继续按 host 扫描本地部署证书（绑定域名 + `extra_domains`，精确优先于单层通配）；证书归属站点可在任意路径（如 `/admin`），所有同 host 路径站点共享该证书，续期文件更新自动生效。
- ALB 模式证书仍由 ALB listener 的默认/SNI 证书覆盖整个域名，无证书路径站点无需额外配置。

## 5. 站点管理台与文档

- `SitesWorkspace` 草稿 `DomainDraft` 增加 `path: Option<String>`（读取现有 `site.toml` 时保留，更新配置时原样写回；缺省不输出或输出 `"/"` 视为根路径），保证可视化保存不会丢失路径挂载。站点管理台前端若展示/编辑域名，保留默认路径兼容。
- README 更新：`[[domains]].path` 配置、一个域名多路径示例、路由/静态隔离/证书共享规则、`base_url` 必须带挂载路径、写死根绝对资源的限制、HTTP/HTTPS/验证方式兼容性。

## 6. 测试要点

- **配置**：默认 path `/`；合法嵌套 path 规范化；非法 path 报错字段；同站点重复 `(host,path)` 报错、同 host 不同 path 允许；`base_url` host/路径不匹配报错；证书 SAN 不包含 path；跨站点同域名双证书目标报错；无证书路径站点通过。
- **路由**：多站点同 host 不同 path 共存；最长前缀/段边界；`/go` → 308 `/go/`（保留 query）；无根站点时 `/` 404；根站点 static/proxy/notFound 不截获子路径；子站 runtime 收到剥离路径/query、`Host` 不变；`app.baseURL` 带前缀；静态文件两站都用内部 `/static/x` 时按外部前缀返回各自内容；`default` 兜底与精确/通配 host 优先级保持。
- **HTTPS/证书**：证书归属站点 `path="/admin"` 用 local 部署，无证书站点 `/inkos`、`/go` 通过同一域名 HTTPS 握手都拿到该证书；HTTP→HTTPS 重定向 `/inkos/a?x=1` → `https://example.com/inkos/a?x=1`。
- **管理台**：带 `path` 的站点读取草稿与保存配置后 `path` 保留。
- **回归**：现有单站点/多域名/通配符/ACME/local HTTPS/ALB 测试全部通过。
