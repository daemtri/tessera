# JS 站点管理能力与示例站点设计（配置授权版）

**状态：** 设计已修正，待实施
**日期：** 2026-12-30
**前置设计：** `2026-12-28-rust-rewrite-phase1-core-host-design.md`、`2026-12-29-js-builtin-modules-design.md`

---

## 1. 目标与非目标

### 1.1 目标

- 新增一个**配置授权的通用 JS 宿主能力** `sites`，让站点 JS 可以管理 `sites_root` 中指定的其他站点：查看站点、新建站点、编辑 `site.toml`、编辑/删除源码、分块上传源码、删除站点。
- **授权只能来自配置，不存在按身份写死的特权**：
  - 不增加宿主专用的管理 URL、管理 Host、管理 Cookie、管理 runtime 或安装命令。
  - 不自动赋予任何站点能力；普通站点仍无文件系统能力。
  - 只有 `config.toml` 中显式配置 `[capabilities.sites.<站点ID>]` 的站点才能加载内置 CommonJS 模块 `sites`。
- 在仓库 `examples/admin-site/` 提供一个**普通 JS 示例站点**（demo）：演示如何用 `sites` 能力实现可视化站点管理 UI，并在示例 JS 内用普通站点配置与现有内置模块实现访问控制。它不编译进 `tessera` 二进制，不提供安装命令，不由宿主特殊加载；用户可自行复制/上传到 `sites/<id>/` 并编辑配置。
- **访问控制由示例站点自己实现，不是宿主内置认证**：宿主不实现管理登录/会话/CSRF 子系统；示例通过自身 `site.toml [settings]` 保存凭据与会话密钥，使用 `hash`/`crypto`/`url` 实现登录页、签名会话 Cookie 和写操作 CSRF 校验。用户可以修改、替换或在其前面加反向代理认证；生产使用必须更换默认凭据和 `session_secret` 并启用 HTTPS。
- 严格限制可写范围：`sites` 能力仅能操作配置授权列表中的站点，且在每个目标站点内只允许白名单路径；`config.toml` 永远不可由该能力写入。
- 所有变更先构建完整站点快照并校验，再按文件事务提交；校验失败不修改真实站点文件。

### 1.2 非目标

- 不提供 `tessera install-admin`、内置管理站点安装、资源物化、宿主管理路由或宿主认证子系统；示例站点的访问控制只是普通 JS 站点代码。
- 不提供任意文件系统浏览器、终端、进程管理、服务重启或 `config.toml` 编辑。
- 不提供 `fs`/`process`/通用 `child_process` 模块；`sites` 是窄接口能力。
- 不实现多用户、角色权限、持久化审计日志或细粒度 ACL。
- 不实现在线二进制编辑器；二进制文件只支持列表、上传替换和删除。
- 不实现浏览器端打包工程或外部 CDN；示例前端为普通静态 JS/CSS。

---

## 2. 配置授权模型

### 2.1 `config.toml` 新增 `[capabilities.sites.<site_id>]`

```toml
# 只有名为 tessera_admin 的站点获得管理能力；授权来自此配置。
[capabilities.sites.tessera_admin]
allowed_sites = ["*"]      # 必填；["*"] 或显式站点 ID 列表，始终排除授权站点自身
allow_create = true        # 可选，默认 false
allow_delete = false       # 可选，默认 false
```

规则：

- `capabilities` 是 `config.toml` 顶层表；`sites` 是表，键为被授权站点 ID。站点 ID 必须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`。
- 每个授权项必须包含非空 `allowed_sites`：
  - `["*"]` 表示允许操作 `sites_root` 中除授权站点自身以外的所有站点；`"*"` 不能与其他项混用。
  - 显式列表每项必须是合法站点 ID；拒绝重复；**不得包含授权站点自身**，否则配置解析报错。
  - 列表可以包含尚未创建的站点 ID，用于预授权新建；`sites.list` 只返回实际存在的站点。
- `allow_create`、`allow_delete` 为可选布尔，默认 `false`。
- 未知字段拒绝。
- 配置只在启动时读取并随 `HostConfig` 传入；修改 `config.toml` 需要重启生效；JS 运行时不能修改授权。
- **`site.toml` 不承载能力授权**：站点配置解析保持 `deny_unknown_fields`，在 `site.toml` 写入 `capabilities`、`[capabilities.sites.*]` 或其他授权字段会作为未知字段报错；管理能力的唯一来源是全局 `config.toml`。
- 未配置授权的站点 `require("sites")` 必须失败并保持 `unknown builtin module` 语义；配置了授权但站点目录不存在/不是 JS 站点时授权未使用，不影响其他站点。

### 2.2 数据结构与宿主接线

```rust
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CapabilitiesConfig {
    pub sites: BTreeMap<String, SitesGrantConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SitesGrantConfig {
    pub allowed_sites: Vec<String>, // ["*"] 或显式 ID
    pub allow_create: bool,
    pub allow_delete: bool,
}
```

- `AppConfig.capabilities: CapabilitiesConfig`，`lib.rs` 导出上述类型。
- `HostConfig.capabilities: CapabilitiesConfig`（`main.rs` 从 `AppConfig` 填充；测试默认 `Default::default()`）。
- `SiteRegistry::spawn_slot_runtime` 只对 JS 站点、且 `host_config.capabilities.sites.get(site_id)` 存在时构造 `ScopedSitesCapability` 并传给 `JsConfig.sites`；其他情况 `None`。Wasm 站点不获得该能力。

---

## 3. JS `sites` 宿主能力

### 3.1 接口

```rust
pub mod sites {
    pub struct SitesError { pub code: String, pub message: String }
    pub trait SitesCapability: Send + Sync {
        fn call(
            &self,
            method: &str,
            params: &serde_json::Value,
        ) -> Result<serde_json::Value, SitesError>;
    }
}
```

- `JsConfig` 增加 `pub sites: Option<Arc<dyn SitesCapability>>`；保留 `Clone`，`Debug` 手写且不输出 capability 内部内容。
- 新增内置 CommonJS 模块 `sites`：
  - 仅当 `JsConfig.sites` 为 `Some` 时可加载；否则 `require("sites")` 报 `unknown builtin module`。
  - 模块对象冻结，只暴露 `call(method, params?)`。
  - 仅能在请求处理器、notFound 或定时任务的活动操作中调用；加载阶段或操作结束后调用同步抛 `Error("sites is only available during an operation")`。
  - `method` 必须非空字符串；`params` 省略/null 视为 `{}`，否则必须普通对象且可 JSON 序列化；非法同步抛 `TypeError`。
  - 成功返回 JSON 解析后的 JS 值；失败抛 JS `Error`，消息 `"<code>: <message>"`，设置 `err.code = code`。错误消息不包含文件内容或完整配置值。
- 普通站点及所有现有测试的 `JsConfig` 默认 `sites: None`。

### 3.2 授权执行（宿主侧强制）

`SitesCapability` 实现持有：`sites_root`、`data_dir`、`grantee_site_id`、`SitesGrantConfig`、受控工作区。每次调用检查：

1. **目标站点授权**：`allowed_sites == ["*"]` 时允许除 `grantee_site_id` 以外的任何合法站点 ID；显式列表时目标 ID 必须在列表中。请求授权站点自身永远返回 `forbidden`（即使 `"*"`）。
2. **新建授权**：`sites.create` 需要 `allow_create = true`，且目标 ID 通过上面的授权判断（显式列表可预授权尚未存在的 ID）。
3. **删除授权**：`sites.delete` 需要 `allow_delete = true`，且目标 ID 已授权。
4. **路径白名单与配额**：只允许第 5 节路径和配额；`config.toml` 不在工作区可访问范围。
5. **方法白名单**：仅第 7 节方法；未知方法 `invalid_argument`；参数类型错误 `invalid_argument`。

`forbidden` 映射 HTTP 403（示例站点 API 使用），其余错误码见第 7 节。

---

## 4. 示例管理站点（普通 JS 站点，自带访问控制演示）

- 示例位于仓库 `examples/admin-site/`：
  - `site.toml.example`：示例站点配置（`base_url`、`[[domains]]`、`[settings]` 中的 `admin_username`、`admin_password`、`session_secret` 占位值）。
  - `index.js`：服务端路由与访问控制实现，使用 `require("sites")`、`hash`、`crypto`、`url`。
  - `templates/login.html`、`templates/index.html`
  - `public/admin.css`、`public/api.js`、`public/sites.js`、`public/files.js`、`public/admin.js`
- 使用方式完全由用户决定：
  1. 将 `examples/admin-site/` 复制/上传为 `sites/<site_id>/`，把 `site.toml.example` 改名为 `site.toml`，修改域名与 `admin_username`/`admin_password`/`session_secret`。
  2. 在 `config.toml` 添加 `[capabilities.sites.<site_id>]` 授权并重启。
  3. 按普通站点访问 `https://<domain>/login` 登录后使用。
- 仓库中的示例不被 `tessera` 二进制引用，不提供 `install-admin` 命令；测试可将示例文件复制到临时 `sites_root` 后作为普通站点加载。
- 没有配置 `sites` 授权时示例站点因 `require("sites")` 失败而不可用。
- **访问控制规则（示例 JS 实现，不是宿主模块）**：
  - 凭据来自示例自己的 `site.toml [settings]`：`admin_username`、`admin_password`、`session_secret` 必须为非空字符串，缺失时示例站点加载失败。
  - `GET /login` 渲染登录页；`POST /login` 读取 `ctx.bodyText`（>8192 字节 413），要求 `Content-Type` 以 `application/x-www-form-urlencoded` 开头（否则 415），用 `url.decodeQuery` 解析 `username`/`password`（重复键/非字符串非法）；用户名、密码分别 SHA-256 hex 后常量时间比较；失败 303 到 `/login?error=1`，成功 303 到 `/` 并设置 Cookie。
  - Cookie：`tessera_admin_session`，`Path=/`，`HttpOnly`，`SameSite=Strict`，`Max-Age=43200`；请求头 `x-forwarded-proto` 为 `https` 时追加 `Secure`。
  - 令牌格式：`v1.<exp_unix>.<nonce_hex>.<mac_hex>`；`session_key = hash.hmac("sha256", session_secret, "tessera-admin-session-v1\0" + admin_username + "\0" + admin_password, {outputEncoding:"hex"})`；`nonce = crypto.randomBytes(16,{encoding:"hex"})`；`mac = hash.hmac("sha256", session_key, "v1.<exp>.<nonce>", {keyEncoding:"hex", outputEncoding:"hex"})`；`exp = now + 43200`。校验格式、`now < exp`、`exp - now <= 43200`、HMAC 常量时间比较。修改密码或 `session_secret` 使旧会话失效。
  - `POST /logout` 需要有效会话和 `X-Tessera-Admin: 1`，清除 Cookie 返回 204。
  - `GET /` 页面无有效会话时 303 到 `/login`；`/api/*` 无有效会话返回 401 JSON `{"ok":false,"error":{"code":"unauthorized","message":"需要登录"}}`；有效会话的非 GET/HEAD 请求必须带 `X-Tessera-Admin: 1`，否则 403 JSON `{"ok":false,"error":{"code":"forbidden","message":"缺少管理请求头"}}`。
  - API 响应 `Cache-Control: no-store`；日志不记录密码、Cookie、令牌或配置内容。
- 示例的访问控制是普通站点代码，用户可自行修改或替换；生产上线前必须更换默认凭据/随机 `session_secret` 并通过 HTTPS 暴露。Tessera 不提供内置认证兜底。

---

## 5. 受控工作区与可写范围

### 5.1 路径白名单与站点范围

所有站点文件操作只作用于规范化后的 `sites_root` 内、合法 `site_id` 目录（`^[a-z0-9][a-z0-9_-]{0,31}$`），且目标站点通过第 3.2 节授权检查。站内可读写路径仅允许：

| 路径 | 规则 |
| --- | --- |
| `index.js` | 单个 JS 入口文件 |
| `index.wasm` | 单个 Wasm 入口文件（二进制） |
| `lib/<相对路径>.js` | 允许嵌套子目录，扩展名必须 `.js` |
| `templates/<name>.html` | 仅 `templates/` 下一层，`*.html`，不含 `/`/`\`/`..` |
| `public/<相对路径>` | 允许嵌套子目录，任意允许文件名 |

禁止：

- 通过源码文件 API 读写 `site.toml`（只能走配置 API）；禁止其他顶层文件/目录、隐藏文件、目录逃逸、绝对路径、`..`/`.` 段、反斜杠、NUL、控制字符、空段。
- 路径段必须匹配 `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`，不能以 `.` 或空格结尾，不能是 Windows 保留设备名（`CON`、`PRN`、`AUX`、`NUL`、`COM1`–`COM9`、`LPT1`–`LPT9`，忽略大小写，含带扩展名形式）。
- 路径总深度（含文件名）不超过 8 段，长度不超过 256 字节。
- 所有路径分量（含站点目录、中间目录、目标文件）不得是符号链接；只允许普通文件/目录；拒绝非常规文件。
- 文件操作使用 `cap-std` 基于打开的目录句柄进行，并在每个分量上检查 `symlink_metadata`；不得用字符串拼接后直接 `std::fs` 写入用户路径。
- `sites_root` 之外（含 `config.toml`、`config.toml` 所在目录、授权站点自身、`data_dir` 其他内容）永不可访问。

### 5.2 配额

| 常量 | 值 |
| --- | --- |
| `MAX_FILE_BYTES` | 8 MiB（单个站点文件） |
| `MAX_TEXT_EDIT_BYTES` | 512 KiB（文本编辑器保存/读取上限） |
| `MAX_SITE_FILES` | 512 个文件 |
| `MAX_SITE_TOTAL_BYTES` | 64 MiB（快照全部允许路径文件之和） |
| `MAX_UPLOAD_TOTAL_BYTES` | 32 MiB（单个上传会话声明的文件总量） |
| `UPLOAD_CHUNK_BYTES` | 512 KiB（解码后单块） |
| `UPLOAD_STALE_AFTER` | 1 小时（启动及新上传时清理过期会话） |

超限返回 `limit_exceeded`；不允许通过上传或覆盖使站点快照超过总配额。

### 5.3 内部目录

- `<data_dir>/admin/uploads/<upload_id>/`：上传暂存；仅宿主工作区访问。
- `<data_dir>/admin/transactions/<tx_id>/`、`<sites_root>/.tessera-admin/tmp/<tx_id>/`：校验快照与备份；提交/回滚后清理。新建站点在隐藏 tmp 目录完成快照校验后整体重命名到 `<sites_root>/<id>`。
- `<sites_root>/.tessera-admin/trash/<UTC时间戳>-<site_id>/`：删除站点的同文件系统移入位置；`SiteRegistry::list_site_dirs` 与 reload watcher 忽略以 `.` 开头的顶层目录。
- 上述内部目录不属于 `sites` 能力可访问路径；`sites_root` 下隐藏目录对站点扫描不可见。

---

## 6. 配置编辑、校验与事务

### 6.1 可视化草稿模型

`sites.get` 返回：

- `id`、`config_toml`、`revision`（`site.toml` 字节 SHA-256 hex）、`entry_kind`（`"js"` | `"wasm"` | `"invalid"`）。
- `draft`：`{ base_url, default, runtime_timeout: string|null, domains: [{host, certificate: string|null}], settings: object }`；`settings` 来自当前 `[settings]` 的 JSON 值；`runtime_timeout` 取自原始 `site.toml` 顶层字符串，缺失为 `null`。

可视化保存接受同样的 `draft`：

- 宿主解析现有 `site.toml` 为 `toml::Value` 表，更新 `base_url`、`default`、`runtime_timeout`（null/空串删除键）、`domains`（重写为 `[[domains]]`）、`settings`（必须是普通对象；空对象删除 `[settings]`；JSON null/非字符串键报 `invalid_argument`）。
- 其他顶层表（`certificates`、`databases`、`wasm` 等）保持语义不变；可视化保存输出规范化 TOML，不保留注释/原始排版。需要保留原文时使用原始 TOML 保存接口。
- `expected_revision` 必须等于当前 `site.toml` 的 SHA-256；不一致返回 `conflict`。

### 6.2 快照校验

每次创建站点、保存配置、写入/删除文件、提交上传、删除站点前执行：

1. 构建包含当前站点全部允许路径文件并叠加本次变更的完整临时快照（创建时为空 + 新文件）。
2. 校验 `site_id`、目录不存在/存在状态、配额、入口互斥（只能有 `index.js` 或 `index.wasm` 之一）、`site.toml` 可解析。
3. 校验 `site.toml`（`load_site_config`）、模板（`TemplateSet::load`）、JS 语法（`tessera_js::check_js_syntax`）或 Wasm Component（`tessera_wasm::check_wasm_component_with_schedule`，带 `[wasm].schedule_interval`）。
4. 扫描 `sites_root` 其他有效站点，校验候选站点不会产生精确域/单层通配域重复或多于一个 `default = true`；站点 ID 重复拒绝。
5. 任一失败返回 `validation_failed` 或更具体错误码，不修改真实站点目录。

### 6.3 事务提交与热重载

- 校验通过后只对变更路径提交：先备份将被覆盖/删除的现有文件到事务目录，再通过同目录临时文件 + 原子重命名写入新内容；删除文件后清理变空的 `lib/`/`templates/`/`public/` 子目录（不删除站点根）。
- 任一 I/O 失败从备份恢复已改动文件并返回 `io_error`；成功后清理备份与快照。
- 提交成功后不直接访问 registry，由现有 `notify` watcher 触发站点重载/发现/移除；测试通过轮询等待路由生效。
- 删除站点整体移入隐藏 trash 后由 watcher 移除路由；不删除 `site.toml` 通过文件 API，删除唯一入口的快照校验失败。

### 6.4 上传协议

- JS runtime 请求体按 UTF-8 文本/JSON 暴露，二进制上传用 JSON + Base64 分块：
  - `uploads.begin` 创建会话（目标站点存在且已授权）。
  - `uploads.add_file` 声明 `path` 与总字节数；白名单路径，`site.toml` 禁止；同会话同路径只能一次。
  - `uploads.chunk` 的 `offset` 必须等于当前已接收字节数；`data_base64` 严格标准 Base64，解码 0–512 KiB，累计不超过声明大小。
  - `uploads.finish_file` 校验已接收字节数等于声明大小。
  - `uploads.delete_path` 在提交时删除已有文件（不能与上传路径重复）。
  - `uploads.commit` 要求所有文件 finished 且至少一个文件或删除操作；构建完整快照校验后事务提交。
  - `uploads.abort` 删除暂存；过期暂存启动/begin 时清理。
- 文本文件可直接 `files.write`（UTF-8 ≤512 KiB）；二进制文件只能走上传会话。

---

## 7. `sites` 能力方法契约

所有方法通过 `sites.call(method, params)` 调用，返回 JSON；错误映射：

| `code` | HTTP 状态（示例站点 JS 使用） |
| --- | --- |
| `invalid_argument`、`invalid_path`、`invalid_config` | 400 |
| `validation_failed` | 422 |
| `not_found` | 404 |
| `already_exists`、`conflict` | 409 |
| `limit_exceeded` | 413 |
| `upload_incomplete` | 400 |
| `forbidden` | 403 |
| `io_error` | 500 |

方法：

| method | params | result |
| --- | --- | --- |
| `sites.list` | `{}` | `{sites:[{id, valid, error?, base_url?, default?, domains?, entry_kind?}]}`，仅授权范围内实际存在站点，按 id 排序 |
| `sites.get` | `{id}` | `{id, config_toml, revision, entry_kind, draft}` |
| `sites.create` | `{id, draft}` | `{id, revision}`；同时创建 starter `index.js`：`app.get("/", function () { return "site ready"; });` |
| `sites.update_config` | `{id, draft, expected_revision}` | `{id, revision}` |
| `sites.save_raw_config` | `{id, config_toml, expected_revision}` | `{id, revision}` |
| `sites.delete` | `{id, confirm_id}` | `{id}`；`confirm_id` 必须等于 `id` |
| `files.list` | `{id}` | `{files:[{path, size, editable, kind}]}`，`site.toml` 不包含 |
| `files.read` | `{id, path}` | `{path, content, sha256}`；仅可编辑文本且 ≤512 KiB |
| `files.write` | `{id, path, content, expected_sha256?}` | `{path, sha256}`；文件已存在时必须提供匹配摘要 |
| `files.delete` | `{id, path, expected_sha256?}` | `{}`；存在且提供摘要时必须匹配 |
| `uploads.begin` | `{site_id}` | `{upload_id}` |
| `uploads.add_file` | `{upload_id, path, size}` | `{offset:0}` |
| `uploads.chunk` | `{upload_id, path, offset, data_base64}` | `{offset}` |
| `uploads.finish_file` | `{upload_id, path}` | `{size}` |
| `uploads.delete_path` | `{upload_id, path}` | `{}` |
| `uploads.commit` | `{upload_id}` | `{id, revision}` |
| `uploads.abort` | `{upload_id}` | `{}` |

- 所有目标为站点的方法执行前按第 3.2 节检查授权；`sites.list` 过滤未授权站点；`sites.create`/`sites.delete` 还检查对应开关。
- `sites.list` 对授权内无效站点返回 `valid:false` 与截断安全摘要，不因单个坏站点失败。
- `sites.get`/`sites.save_raw_config` 返回/接受完整 `site.toml`，可能含密钥/DSN；示例页面不缓存 API 响应，不写日志。
- `files.read` 的 `sha256` 为内容字节摘要；`files.write` 返回新摘要；二进制/超限/不可编辑扩展分别返回 `invalid_argument`/`limit_exceeded`。

---

## 8. 示例站点路由与浏览器端

示例站点是普通 JS 站点，使用自身 Host/domains 与根路径；访问控制由示例 JS 按第 4 节规则实现：

- `GET /login`、`POST /login`、`POST /logout`：示例登录页/登录/登出。
- `GET /`：需要页面会话，渲染管理页面壳。
- `/assets/*`：静态资源（`app.static("/assets", "public")`），可未登录访问以供登录页加载样式。
- `GET /api/sites` → `sites.list`
- `GET /api/site?site_id=` → `sites.get`（`site_id` 转为 `id`）
- `GET /api/files?site_id=` → `files.list`
- `GET /api/file?site_id=&path=` → `files.read`
- `POST /api/sites/create` body `{id, draft}` → `sites.create`
- `POST /api/site/config` body `{site_id, draft, expected_revision}` → `sites.update_config {id: site_id, draft, expected_revision}`
- `POST /api/site/config/raw` body `{site_id, config_toml, expected_revision}` → `sites.save_raw_config {id: site_id, config_toml, expected_revision}`
- `POST /api/site/delete` body `{id, confirm_id}` → `sites.delete`
- `POST /api/file/save` body `{site_id, path, content, expected_sha256?}` → `files.write {id: site_id, ...}`
- `POST /api/file/delete` body `{site_id, path, expected_sha256?}` → `files.delete {id: site_id, ...}`
- `POST /api/upload/begin|add-file|chunk|finish-file|delete-path|commit|abort` → 对应 `uploads.*`（同名参数）
- API 返回 JSON：成功 `{ok:true,data:...}`；失败 `{ok:false,error:{code,message}}`，HTTP 状态按第 7 节；请求 JSON 非法/缺字段/未知方法返回 400 `invalid_argument`。
- 所有 `/api/*` 请求先校验示例会话与写操作 CSRF 头（第 4 节）；API 响应使用 `Cache-Control: no-store`。

浏览器端（`public/`）：

- hash 路由：`#/sites`、`#/sites/<id>/config`、`#/sites/<id>/files`；API 请求带 `X-Tessera-Admin: 1`、`content-type: application/json`、`credentials:"same-origin"`；401 跳 `/login`；错误展示 `code: message`。
- 站点列表与新建表单：id、base_url、default、runtime_timeout、domains（host + 可选 certificate，可增删行）；创建成功跳配置页。
- 配置页：可视化字段提交 `update_config`；高级原始 TOML 文本域提交 `save_raw_config`；保存成功后刷新 revision；删除站点输入 ID 确认后调用 `sites.delete`（未授权显示 403 错误）。
- 源码页：文件树；文本文件加载/保存（带 `sha256`）；删除文件带确认；新建文本文件；多文件上传队列用 `File.slice` 按 512 KiB 读取、标准 Base64 分块发送 `uploads.*`，显示进度/失败/重试；可排队删除已有文件并与上传一起提交；切换 JS/Wasm 入口提示同一提交上传新入口并删除旧入口。
- 页面不内联脚本/样式，无外部 CDN；DOM 写入用 `textContent`/属性避免 XSS。

---

## 9. 测试与验收

- **配置授权**：`[capabilities.sites.<id>]` 默认无授权；`allowed_sites` 必填、`"*"` 不可混用、显式列表不得含自身、重复/非法 ID/未知字段拒绝；`allow_create/allow_delete` 默认 false。
- **JS 能力**：普通站点 `require("sites")` 失败；有授权站点可加载、模块冻结；加载阶段调用失败、活动操作可调用；参数/返回/错误 `code` 正确。
- **授权执行**：`allowed_sites=["managed"]` 时 `list/get/files/uploads` 只能访问 `managed`，访问自身/其他站点 `forbidden`；无 `allow_create/allow_delete` 时对应操作拒绝；`"*"` 自动排除自身；显式预授权新站点 ID 后可创建；`config.toml` 无法访问/修改；普通站点无能力。
- **路径与范围**：白名单读写成功；`site.toml` 经文件 API 拒绝；`..`、绝对路径、反斜杠、NUL、隐藏段、Windows 保留名、越界站点 ID、符号链接全部拒绝；只读/写入不触碰 `sites_root` 外。
- **配置与校验**：新建站点生成合法 starter；可视化保存保留高级表（`databases`/`certificates`/`wasm` 语义）、revision 冲突 409；非法 TOML/重复域/重复默认站点/JS 语法错误/Wasm 非法组件/删除唯一入口均拒绝且原文件不变；提交后 watcher 自动重载。
- **文件与上传**：文本读写/摘要冲突/删除；分块二进制字节精确还原、offset/Base64/未 finish/空会话拒绝；配额；上传与删除同一提交生效；`site.toml` 上传拒绝；abort/过期清理。
- **事务与删除**：校验失败无变更；事务 failpoint 回滚；提交仅改目标文件；删除站点移入隐藏 trash、路由移除、隐藏目录不被扫描/watcher 处理。
- **示例站点**：测试把 `examples/admin-site/` 复制为普通临时站点并配置授权后可访问页面/静态资源/API；无授权时因 `require("sites")` 失败不可用；示例文件不被打包进二进制、没有 `install-admin` 命令；端到端 create/config/file/upload/delete 通过。
- **示例访问控制**：未登录 API 401/页面 303；错误登录 303 `/login?error=1` 无 Cookie；正确登录 Cookie 属性完整、HTTPS `Secure`、过期/篡改/改密或换 `session_secret` 后失效；登出清除 Cookie；非 GET/HEAD 缺 `X-Tessera-Admin` 403；API 响应 `no-store`；日志不泄露密码/Cookie。
- **质量门槛**：`cargo test --workspace`、`cargo check --workspace --all-targets`、`cargo fmt --check` 通过；README 更新授权配置、示例复制/配置方法、访问控制说明、权限边界、配额、备份/trash 与生产安全提示。
