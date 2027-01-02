# 同域名路径挂载站点 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一个域名下用 `host + path` 挂载多个平级站点，静态文件与路由按独占前缀隔离，证书按域名由任一证书归属站点统一签发并被所有路径站点（含 local HTTPS）复用。

**Architecture:** `tessera-config` 给 `[[domains]]` 增加可选 `path` 并校验 `base_url` host+path；`tessera-host` 注册表改成 `(host, path_prefix)` 路由表，router 在进入 runtime/proxy/static 前按最长前缀选站并剥离前缀；`tessera-ssl` 证书 SAN 忽略 path 并校验跨目标重复域名；管理台草稿保留 path。

**Tech Stack:** Rust edition 2024、Axum、Tokio、serde/TOML。

**Spec:** `docs/superpowers/specs/2027-01-02-path-mounted-sites-design.md`

## Global Constraints

- `[[domains]].path` 缺省 `/`；只接受 `/` 或 `/a`、`/a/b` 形式；禁止空段/尾斜杠/`.`/`..`/`?`/`#`/`*`/空白/反斜杠。
- 路由顺序：精确 Host 组 > 单层通配 Host 组 > `default` 根兜底；同组最长前缀、段边界；相同 `(host,path)` 冲突沿用目录名排序先到先得并记录 ERROR。
- 挂载路径独占；请求路径剥离前缀后交给子站点 runtime/proxy/static；根站点不得截获子挂载路径。
- `base_url` 须匹配某个 domain 条目的 host 与 path；证书 SAN 只看 host；同一域名只能属于一个证书目标。
- 不自动重写 HTML/JS 静态 URL 或 `Location`/`Set-Cookie`；模板 `base_url`/JS `app.baseURL` 已包含挂载路径。
- 不改变现有仅 Host 站点行为与配置兼容性；`/api/healthz` 与 ACME 验证路径继续宿主优先。
- 每任务运行测试并单独提交。

## Review Focus

- 两个站点内部都使用 `app.static("/static", "public")` 时，外部 `/static/...` 与 `/inkos/static/...` 必须各自返回自己站点文件，根站点 proxy/notFound 不得截获 `/inkos/...` — Task 3 host 测试覆盖。
- 子站点无 `certificate`、证书归属站点 `path="/admin"` 配置 `local` 部署时，`/admin`、`/inkos` 的 HTTPS 握手都必须拿到该证书 — Task 4 host TLS 测试覆盖。
- 挂载站点的 HTTP→HTTPS 重定向必须保留原始外部路径不重复拼接 `/inkos` — Task 3 host 测试覆盖。
- `base_url` 路径与 `[[domains]].path` 不匹配、非法 path、站点内重复 `(host,path)`、跨站点同域名双证书目标必须在配置/`check` 阶段报错 — Task 1 测试覆盖。
- 管理台读取/保存站点配置后 `[[domains]].path` 不能丢失 — Task 4 workspace 测试覆盖。

---

### Task 1: 配置 `path` 字段、base_url 校验与证书域名校验

**Files:**
- Modify: `crates/tessera-config/src/site.rs`
- Test: `crates/tessera-config/tests/config.rs`
- Modify: `crates/tessera-ssl/src/targets.rs`
- Test: `crates/tessera-ssl/tests/targets.rs`

**Interfaces:**
- Produces:
  ```rust
  pub struct DomainConfig {
      pub host: String,
      pub path: String,              // normalized: "/" or "/a" or "/a/b"
      pub certificate: Option<String>,
  }
  // SslTargetsError 新增
  DuplicateCertificateDomain { domain: String, first: String, second: String }
  ```
- RawDomain 新增 `path: Option<String>`。

- [ ] **Step 1: 写失败配置测试**（`crates/tessera-config/tests/config.rs`）
  - `site_domain_path_defaults_and_validation`：
    - 无 `path` 时 `DomainConfig.path == "/"`；
    - `path = " /inkos/ "` 归一化为 `"/inkos"`；嵌套 `"/a/b"` 允许；
    - 非法 path：`""`、`"inkos"`、`"/"` 以外带尾斜杠 `"/inkos/"`、`"//a"`、`"/a//b"`、`"/."`、`"/a/../b"`、`"/a?b"`、`"/a#b"`、`"/a*"`、`"/a b"`、`"\\a"` 均报错且字段路径含 `domains[i].path`；
    - 同站点重复 `host = "example.com", path = "/a"` 两次报错；同 host `path="/"` + `"/a"` 允许；
    - `base_url = "https://example.com/inkos"` + `[[domains]] host="example.com" path="/inkos"` 通过；`base_url` path `/other` 与 domain path `/inkos` 不匹配报错含 `base_url`；根 path `/` 配 `base_url = "https://example.com"` 通过；
    - `base_url = "https://wild.example.com/a"` 搭配 `host="*.example.com", path="/a"` 通过。
  - `site_certificate_domains_ignore_path`：同一站点证书绑定 `host="example.com", path="/admin"`，解析后 certificate SAN 域名仍为 `example.com`（无 `/admin`）。
- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-config site_domain_path` 编译/断言失败。
- [ ] **Step 3: 实现配置**
  - `DomainConfig` 增加 `path: String`；`RawDomain.path: Option<String>`。
  - 实现 `normalize_mount_path(raw: Option<&str>, field: &str) -> Result<String, ConfigError>`：缺省 `"/"`；trim；必须 `/` 开头；`len > 1` 不允许末尾 `/`；按 `/` 分段，每段非空、不是 `.`/`..`、不含空白/控制/`?`/`#`/`*`/`\`；返回原样规范化路径。
  - `parse_site_config` 解析每个 domain 的 path，重复检查改为 `(host, path)`；`base_url` 解析后取 URL path（空或 `/` → `/`，去尾部 `/`），要求存在一个 domain 满足 `domain_covers_host(host, base_host)` 且 `domain.path == base_path`；否则 `ConfigError::invalid("base_url", "base_url 的主机或路径不在 domains 中")`。
  - 证书绑定逻辑保持按 `domain.certificate` 收集 `domain.host`；`seen_cert_domains`/SAN 不变。
- [ ] **Step 4: 写/实现证书跨目标重复域名校验**
  - `targets.rs`：`collect_targets` 构建每个目标后按 `domain` 检查跨目标重复（`BTreeMap<&str, &str>` 记录 domain -> target.id）；重复返回 `SslTargetsError::DuplicateCertificateDomain { domain, first, second }`（Display 含域名与两个目标 ID）。
  - `tests/targets.rs` 新增 `rejects_duplicate_certificate_domain_across_targets`（两个站点分别配置同一 host 的证书 → 报错；只给其中一个站点配置证书、另一个站点同 host 不同 path 无证书 → 成功收集，证书目标 domains 仍只含 host）。同时检查现有测试中多站点是否复用同 host（若有不含证书的路径站点可调整；测试数据目前域名独立）。
  - `tests/targets.rs` 更新/新增 `path` 字段解析后的断言（domain path 不影响 SslTarget.domains）。
- [ ] **Step 5: 运行测试**：`cargo test -p tessera-config`、`cargo test -p tessera-ssl` 全部 PASS。
- [ ] **Step 6: 提交**：`git commit -m "feat: add path-based site domain configuration"`

---

### Task 2: 注册表 `(host, path)` 路径路由表

**Files:**
- Modify: `crates/tessera-host/src/registry.rs`
- Test: `crates/tessera-host/src/registry.rs` 测试模块

**Interfaces:**
- Produces:
  ```rust
  pub(crate) struct RouteMatch {
      pub slot: Arc<SiteSlot>,
      pub mount_path: String,
      pub needs_trailing_slash: bool,
  }
  impl SiteRegistry {
      pub(crate) fn resolve_request(&self, host: &str, path: &str) -> Option<RouteMatch>;
      pub(crate) fn resolve(&self, host: &str) -> Option<Arc<SiteSlot>>; // 兼容：根路由或首个路由
      pub(crate) fn has_host(&self, host: &str) -> bool;
  }
  ```

- [ ] **Step 1: 写失败注册表测试**
  - `path_routes_same_host_longest_prefix_and_boundaries`：站点 `root` host `example.com` path `/`，`inkos` host `example.com` path `/inkos`，`admin` host `example.com` path `/admin`，`api` host `example.com` path `/inkos/api`；`resolve_request("example.com","/inkos/x")` 选 inkos，mount `/inkos`，`needs_trailing_slash=false`；`"/inkos"` 选 inkos 且 `needs_trailing_slash=true`；`"/inkos/api/v1"` 选 api（最长前缀）；`"/inkos2"` 选 root；`"/other"` 选 root；请求 query 不影响选择（由调用方只传 path）。
  - `path_routes_conflict_and_host_priority`：同 `(host,path)` 后加载站点被拒绝并记录冲突日志，先加载站点生效；精确 Host 若有路由但路径都不匹配返回 None（不落 default）；精确 Host 不存在时匹配单层通配 Host 路径；都没有时返回 default 站点 root（`needs_trailing_slash=false`）；`has_host` 对仅路径挂载的 host 返回 true；无根站点时 `/` 返回 None（不凭空兜底）。
  - `path_routes_survive_rescan_and_reload`：重扫/替换站点后路径路由表正确更新（沿用现有 reload 测试辅助）。
- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-host --lib path_routes` 编译/断言失败。
- [ ] **Step 3: 实现注册表**
  - `RegistryState` / `Assignment` 的 `hosts`/`wildcards` 改为 `HashMap<String, Vec<PathRoute>>`（路径按长度降序，同长按站点顺序）；增加构建函数 `build_routing(&slots)`：
    - 遍历站点时对每个 domain 的 `(host, path)` 生成路由；对精确 host 使用 host 字符串，对 `*.base` 使用 base；
    - 相同 `(host,path)` 若已存在，保留第一个并在站点加载阶段按现有 duplicate/invalid host 机制记录冲突（`conflicting_host` 需扩展为冲突描述，日志保持现有错误关键词）。
  - 实现 `resolve_request(host, path)`：
    1. host 非空且 exact routes 有该 host：在其中找最长路径匹配；没有匹配返回 None；匹配条件：route.path == "/" 或 path == route.path 或 path.starts_with(route.path + "/")；`needs_trailing_slash = route.path != "/" && path == route.path`。
    2. 否则 wildcard routes：单层 label 匹配 (`host.split_once('.')` 且非空 label)；找到后同上；没有路径匹配返回 None。
    3. 否则 default_slot 返回根路径 `/` 的 RouteMatch（`needs_trailing_slash=false`，新增内部 root 路由或直接构造）。
  - `resolve(host)` 保持兼容：非空 host 有 exact/wildcard 路由时选最长路由（或根路由优先？既有测试根路由）返回 slot；否则 default。原有 registry 测试应全部保持通过（现有站点均为 `/`）。
  - `has_host` 检查 exact/wildcard 路由表存在（host 或 wildcard base）。
  - 更新现有 `build_routing`/`apply_slot`/conflict/assignment 代码与测试辅助。
- [ ] **Step 4: 运行测试**：`cargo test -p tessera-host --lib registry` 全部 PASS（含既有）。
- [ ] **Step 5: 提交**：`git commit -m "feat: route sites by host and path prefix"`

---

### Task 3: Router 路径剥离、静态隔离、重定向与协议兼容

**Files:**
- Modify: `crates/tessera-host/src/router.rs`
- Test: `crates/tessera-host/tests/host_core.rs`、`crates/tessera-host/tests/host_path_routes.rs`（新建）

**Interfaces:**
- Consumes: `SiteRegistry::resolve_request`、`RouteMatch`。
- Produces: 挂载前缀路由行为；无新公共 API。

- [ ] **Step 1: 写失败集成测试**（`crates/tessera-host/tests/host_path_routes.rs`）
  - fixture 辅助创建站点目录（toml/index.js/public）；站点 `main` host `example.com` path `/`；`inkos` host `example.com` path `/inkos`；`shortly` host `example.com` path `/go`（Wasm/JS 均可，用 JS 模拟）。
  - `routes_by_path_and_isolates_static_files`：
    - main `public/style.css = "main"`，`app.static("/static", "public")`，index route 返回 `main:${ctx.path}`；
    - inkos `public/style.css = "inkos"`，`app.static("/static", "public")`，index `app.get("/", ...)` + `app.get("/hello", ...)` 返回 `inkos:${ctx.path}:${ctx.req.url?}` / 使用 `app.baseURL` 和 `ctx.path`/query；
    - 请求 `/static/style.css` → 200 `main`；`/inkos/static/style.css` → 200 `inkos`；`/inkos/hello?x=1` → 子 runtime 看到 path `/hello`（query 保留）；`/inkos` → 308 `Location: /inkos/`（带 query 保留）；`/inkos/` → 子站点 `/` 响应；`/inkos2` 命中 main 而不是 inkos；`/go` → 308 `/go/`；主站点 `app.get("/inkos/hijack")` / `app.proxy("/inkos")` / `app.notFound` 不得截获 `/inkos/...`。
    - 无根站点测试：仅挂载 `/inkos`，访问 `/` → 404，`/inkos/` 正常。
  - `https_redirect_preserves_mounted_path`：各站点 `base_url = "https://example.com/inkos"`；GET `/inkos/a?x=1` 带 `X-Forwarded-Proto: http` → 301 Location `https://example.com/inkos/a?x=1`（不重复 `/inkos`）；根站点 `/x` → `https://example.com/x`。
  - `healthz_and_acme_stay_host_level`：`/api/healthz` 200 不受挂载影响；HTTP-01 challenge path 在 `acme_challenges` 启用时仍由宿主返回（即使 `/api` 或根站点有路由）。
- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-host --test host_path_routes` 失败。
- [ ] **Step 3: 实现 router**
  - `handle_inner`：在 HTTPS 重定向之后、`registry.resolve` 之前调用 `resolve_request(&host, path)`：
    - 若 `needs_trailing_slash`：返回 308，Location 为 `format!("{mount_path}/{query}")`？正确为 `mount_path` + `/` + 原 query；空 query 不加 `?`；`Response` 空 body，带 Location。
    - 若无匹配：按现有 404/API 错误（`is_api` 基于原始 path）返回。
    - 拿到 `RouteMatch` 后：`site = slot.config.id`；计算内部 path：若 mount_path=="/" 则原 path 否则 `&path[mount_path.len()..]`（以 `/` 开头）；构造内部 `Uri`：`internal_path` + 原 query；proxy `table.match_request(&method, internal_path)`；`RuntimeRequest.uri = internal_uri`；body 限制基于原始请求不变。
    - runtime 返回后响应头/状态原样返回（不自动重写 Location/Set-Cookie）。
  - 更新 `resolve_https_base(state, host)`：站点 base_url 为 https 时返回其 origin（scheme+authority，去掉 path）；config base_url 保持现有行为（若已有 path 也可取 origin? 按测试保持现有）；redirect_target 用原始 uri path+query。
  - `handle_request` 日志继续用原始外部 path/host；`site` 用命中站点 ID。
  - 未知 Host 重扫逻辑使用 `has_host` 新语义。
- [ ] **Step 4: 运行测试**：`cargo test -p tessera-host --test host_path_routes` 与 `cargo test -p tessera-host` 全部 PASS。
- [ ] **Step 5: 提交**：`git commit -m "feat: serve mounted sites under path prefixes"`

---

### Task 4: 本地证书共享、HTTPS 测试与管理台 path 保留

**Files:**
- Modify: `crates/tessera-host/tests/host_tls.rs`
- Modify: `crates/tessera-host/src/sites/workspace.rs`
- Test: `crates/tessera-host/tests/host_tls.rs`、`workspace.rs` 测试

**Interfaces:**
- Consumes: `DomainConfig.path`；现有 `local_certificate_dir_for`/证书解析。
- Produces: 管理台 `DomainDraft` 增加 `path: Option<String>`（`sites_get` 输出 path、`sites_update_config` 写回 path）。

- [ ] **Step 1: 写失败测试**
  - `host_tls.rs` 新增 `https_shares_local_certificate_across_path_sites`：
    - 站点 `admin`：`base_url = "https://example.com/admin"`，domain host `example.com` path `/admin` certificate `web`，`[certificates.web]` zone example.com + dns aliyun + deploy local；在 `data/certs/admin/web/` 写 cert（SAN example.com）；
    - 站点 `inkos`：`base_url = "https://example.com/inkos"`，domain host `example.com` path `/inkos`，无 certificate、无 certificates 表；
    - 启动 `https_listen` + local HTTPS；对 SNI `example.com` 连接 `http/1.1` 握手捕获证书 DER 等于 admin/web 的本地证书，分别请求 `/admin/api/healthz` 与 `/inkos/...` 均成功且证书一致（即使证书归属站点路径不是 `/`）；证书未配置时同 SNI 握手失败（可选用例）。
  - `workspace.rs` 测试：
    - 读取现有带 `[[domains]] path = "/inkos"` 的站点草稿，`sites_get` 的 domains JSON 含 `path: "/inkos"`（或保留原值）；
    - `sites_update_config` 提交带 `path` 的 `DomainDraft` 后落盘 `site.toml` 保留 `path = "/inkos"`，重新加载解析正确；未指定 path（`None`）输出不写或写 `/` 后解析为 `/`。
- [ ] **Step 2: 运行确认失败**：`cargo test -p tessera-host --test host_tls https_shares` 与 workspace 测试失败。
- [ ] **Step 3: 实现**
  - `workspace.rs`：`DomainDraft` 增加 `#[serde(default)] path: Option<String>`；`sites_get` 返回 domain JSON `path`（缺失按 `"/"` 或保留 None 输出，实现保持前端兼容）；配置序列化时按 path 写 `path = "..."`（仅非根或始终写均可，测试与加载一致）；`SiteDraft`/JSON 反序列化兼容旧客户端不传 path（默认 None → 根 `/`）。若前端静态资源有类型定义/表单，可仅保持可选字段不强制展示。
  - `local_certificate_dir_for` 已按 host 扫描本地证书，确认不需要 path 过滤（证书归属站点 path `/admin` 也能匹配 host `example.com`）；若需要更新注释/测试覆盖。
- [ ] **Step 4: 运行测试**：`cargo test -p tessera-host --test host_tls` 与 `--lib` 相关测试 PASS。
- [ ] **Step 5: 提交**：`git commit -m "feat: share local HTTPS certificates across path sites"`

---

### Task 5: README 文档与全量验证

**Files:**
- Modify: `README.md`

- [ ] **Step 1: 更新 README**
  - 站点配置章节：`[[domains]]` 支持可选 `path`（默认 `/`），说明一个域名多路径站点平级挂载、最长前缀/段边界、冲突规则、无根站点也可工作。
  - 证书配置/自动 SSL 章节：证书按 host 绑定（path 不参与 SAN），同一域名只能一个证书归属站点；无证书路径站点复用证书归属站点的证书（ALB 与 local + `https_listen` 均适用）；跨站点同域名重复证书目标在 `check` 报错。
  - 安全与限制/静态资源：挂载前缀独占；宿主剥前缀后子站 `app.static("/static")` 隔离；资源链接必须使用 `base_url`（含挂载路径）或相对路径，写死根绝对路径会命中其他站点；`/prefix` 308 到 `/prefix/`；`/api/healthz` 与 ACME 路径宿主优先。
  - 站点管理台：域名 path 字段保留/可编辑说明（按实际实现）。
- [ ] **Step 2: 全量验证**：`cargo test --workspace --quiet -j 2`、改动 crate 定向 clippy、格式化改动文件（记录基线 fmt/clippy 问题 ruling）。
- [ ] **Step 3: 提交**：`git commit -m "docs: document path-mounted sites"`
