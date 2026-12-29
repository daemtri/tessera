# 内置 JS 站点管理服务实施计划（配置授权版）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新增一个通过 `config.toml` 显式授权、无任何宿主特权的通用 `sites` JS 能力，并在 `examples/admin-site/` 提供一个普通 JS 示例管理站点（用户自行复制上传），可可视化新建/编辑站点配置、编辑与分块上传源码、删除站点，且所有写入严格限制在授权站点和路径白名单内。

**Architecture:** `config.toml` 的 `[capabilities.sites.<site_id>]` 是唯一授权来源；`SiteRegistry` 只给被授权且授权项存在的 JS 站点注入 `SitesCapability`，普通站点 `require("sites")` 仍失败。能力实现把方法调用转发给受控 `SitesWorkspace`，按授权列表/开关检查目标站点，再按路径白名单、`cap-std` 目录句柄、配额、完整快照校验与文件事务提交执行。示例管理站点是仓库 `examples/admin-site/` 下的普通 JS 站点，用户自行复制到 `sites_root/<id>/` 并配置；登录会话和 CSRF 头由示例 JS 用现有 `hash`/`crypto`/`url` 内置模块自行实现；宿主不增加管理路由、管理 Host、管理 Cookie、安装命令或特权 runtime。

**Tech Stack:** Rust 2024、Axum、Boa JS runtime、`toml`/`serde_json`、`cap-std`、`base64`、`hmac`/`sha2`、`rand`、`url::form_urlencoded`、MiniJinja 模板、原生浏览器 JS/CSS。

**Spec:** `docs/superpowers/specs/2026-12-30-js-site-admin-design.md`

## Global Constraints

- 授权只来自全局 `config.toml` 的 `[capabilities.sites.<site_id>]`；不得写入或读取 `site.toml` 作为授权来源；不按站点名、URL、Host 或内置身份写死任何特权。
- 未配置授权的站点不得加载 `sites` 模块；普通站点仍无 `fs`、`process` 或通用文件能力。
- `sites_root` 之外永不可写；`config.toml` 永不可被 `sites` 能力访问；授权站点自身永远不在可管理目标中。
- 可写范围仅限授权目标站点 `sites_root/<id>/` 下白名单路径：`index.js`、`index.wasm`、`lib/**/*.js`、`templates/*.html`、`public/**`；`site.toml` 只能经配置 API 写入。
- 所有用户输入路径经过白名单校验和 `cap-std` 目录句柄操作；拒绝符号链接、`..`、绝对路径、隐藏段和 Windows 保留设备名。
- 固定配额：单文件 8 MiB、文本 512 KiB、站点 512 文件 / 64 MiB、上传会话 32 MiB、块 512 KiB、暂存 1 小时；示例登录会话 12 小时。
- 所有变更先校验完整快照，失败不得改真实站点文件；成功写入由现有 `notify` watcher 触发热重载。
- 日志不得包含密码、Cookie、会话令牌、完整 `site.toml`/DSN/凭据、文件内容或上传数据；示例站点访问控制只是普通站点 JS 代码，不是宿主认证。
- 不引入 Node.js、前端打包器或外部 CDN；每个任务完成后运行对应测试并提交；最终全工作区测试/检查/格式通过。

## Review Focus

- **配置授权边界**：未授权站点、授权列表外站点、授权站点自身、无 `allow_create/allow_delete` 的操作必须被拒绝，且 `config.toml` 不能被能力修改；由 Task 1 的 `sites_grant_validation_rules`、Task 2 的 `sites_builtin_only_exists_with_capability`、Task 6 的 `explicit_grant_limits_sites_and_blocks_self` 与 `wildcard_grant_excludes_self_and_allows_create_delete` 覆盖。
- **路径逃逸/符号链接替换**：站点目录或中间目录被换成指向 `sites_root` 外部的符号链接（含写入前竞态）时必须拒绝且不得在外部创建/覆盖文件；由 Task 3 的 `path_policy_accepts_only_whitelisted_site_files`、`workspace_rejects_symlinked_site_or_component` 覆盖。
- **配置冲突或语法错误写入**：保存的 `site.toml` 与现有站点 host 冲突、出现第二个 `default = true`、JS/Wasm/template 非法时必须拒绝且原文件/原 runtime 保持不变；由 Task 4 的 `validation_failures_leave_site_unchanged`、`revision_conflict_does_not_overwrite_config` 覆盖。
- **非 UTF-8 二进制上传**：跨多个 512 KiB 分块上传后必须逐字节一致；offset 错误、非法 Base64、未 finish 或超配额必须拒绝且不提交；由 Task 5 的 `chunked_upload_restores_binary_bytes_exactly`、`upload_rejects_bad_offset_base64_and_quota` 覆盖。
- **示例访问控制/CSRF**：未登录、篡改/过期 Cookie、改密后旧 Cookie、缺 `X-Tessera-Admin` 的写请求必须拒绝；登录/登出/Cookie 属性正确；由 Task 7 的 `demo_admin_site_auth_session_and_csrf`、`demo_admin_site_rejects_tampered_expired_and_password_changed_sessions` 覆盖。

---

### Task 1: `config.toml` 能力授权解析与 HostConfig 接线

**Files:**
- Modify: `crates/tessera-config/src/app.rs`
- Modify: `crates/tessera-config/src/lib.rs`
- Test: `crates/tessera-config/tests/config.rs`
- Modify: `crates/tessera-host/src/lib.rs`
- Modify: `crates/tessera/src/main.rs`
- Test initializers: `crates/tessera-host/tests/*.rs`、`crates/tessera-host/src/lib.rs`、`crates/tessera-host/src/registry.rs`

**Interfaces:**
- Consumes: 现有 `parse_app_config`/`load_app_config`、`HostConfig`。
- Produces:
  - `pub struct CapabilitiesConfig { pub sites: BTreeMap<String, SitesGrantConfig> }`（`Debug, Clone, PartialEq, Eq, Default`）
  - `pub struct SitesGrantConfig { pub allowed_sites: Vec<String>, pub allow_create: bool, pub allow_delete: bool }`
  - `AppConfig.capabilities: CapabilitiesConfig`（仅全局 `config.toml`；`site.toml` 中授权字段必须被拒绝）
  - `HostConfig.capabilities: CapabilitiesConfig`

- [ ] **Step 1: 写失败的授权配置测试**

在 `crates/tessera-config/tests/config.rs` 增加：

```rust
#[test]
fn sites_capability_defaults_to_empty_and_parses_valid_grants() {
    let base = Path::new("/tmp/tessera");
    let cfg = parse_app_config("", base).unwrap();
    assert!(cfg.capabilities.sites.is_empty());

    let cfg = parse_app_config(
        "[capabilities.sites.tessera_admin]\nallowed_sites = [\"*\"]\nallow_create = true\nallow_delete = true\n",
        base,
    )
    .unwrap();
    let grant = cfg.capabilities.sites.get("tessera_admin").unwrap();
    assert_eq!(grant.allowed_sites, vec!["*"]);
    assert!(grant.allow_create);
    assert!(grant.allow_delete);

    let cfg = parse_app_config(
        "[capabilities.sites.manager]\nallowed_sites = [\"a\", \"future-site\"]\n",
        base,
    )
    .unwrap();
    let grant = cfg.capabilities.sites.get("manager").unwrap();
    assert_eq!(grant.allowed_sites, vec!["a", "future-site"]);
    assert!(!grant.allow_create);
    assert!(!grant.allow_delete);
}

#[test]
fn sites_grant_validation_rules() {
    let base = Path::new("/tmp/tessera");
    for src in [
        "[capabilities.sites.manager]\n",
        "[capabilities.sites.manager]\nallowed_sites = []\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"*\"]\nallow_create = \"yes\"\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"*\", \"a\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"a\", \"a\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"manager\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"*\"]\nallowed_sites_extra = 1\n",
        "[capabilities.sites.Bad_ID]\nallowed_sites = [\"*\"]\n",
        "[capabilities.sites.manager]\nallowed_sites = [\"Bad ID\"]\n",
    ] {
        assert!(parse_app_config(src, base).is_err(), "{src}");
    }
}

#[test]
fn site_toml_does_not_accept_capability_grants() {
    let base = parse_site_config(
        "manager",
        "base_url = \"https://manager.example.com\"\n[[domains]]\nhost = \"manager.example.com\"\n",
        tessera_config::SiteEntryKind::Js,
    )
    .unwrap();
    assert!(base.domains.len() == 1);
    for src in [
        "base_url = \"https://manager.example.com\"\n[[domains]]\nhost = \"manager.example.com\"\n[capabilities.sites.manager]\nallowed_sites = [\"*\"]\n",
        "base_url = \"https://manager.example.com\"\n[[domains]]\nhost = \"manager.example.com\"\ncapabilities = { sites = {} }\n",
        "base_url = \"https://manager.example.com\"\n[[domains]]\nhost = \"manager.example.com\"\n[sites_grant]\nallowed_sites = [\"*\"]\n",
    ] {
        assert!(
            tessera_config::parse_site_config(
                "manager",
                src,
                tessera_config::SiteEntryKind::Js
            )
            .is_err(),
            "{src}"
        );
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-config --test config sites_capability sites_grant site_toml_does_not_accept -j 2`
Expected: 失败/编译失败（`AppConfig` 尚无 `capabilities` 字段；`parse_site_config` 未知字段测试应已通过，若当前 `site.toml` 意外接受 `capabilities` 则必须修复为拒绝）。

- [ ] **Step 3: 实现授权配置解析**

在 `app.rs`：

- `RawAppConfig` 增加 `#[serde(default)] capabilities: RawCapabilitiesConfig`；`RawCapabilitiesConfig` `#[serde(deny_unknown_fields)]` 含 `#[serde(default)] sites: BTreeMap<String, RawSitesGrant>`；`RawSitesGrant` `#[serde(deny_unknown_fields)]` 含 `allowed_sites: Option<Vec<String>>`、`allow_create: Option<bool>`、`allow_delete: Option<bool>`。
- 站点 ID 校验：与 `site.rs` 的 `^[a-z0-9][a-z0-9_-]{0,31}$` 一致（可把 `site.rs` 的 `is_valid_site_id` 改为 `pub(crate)` 复用）。
- 对每个 `(grantee, raw)`：
  - 校验 `grantee` 是合法站点 ID，错误字段 `capabilities.sites.<grantee>`。
  - `allowed_sites` 必填且非空；若包含 `"*"` 则必须只有这一项；否则每项合法站点 ID、拒绝重复、拒绝等于 `grantee`。错误字段 `capabilities.sites.<grantee>.allowed_sites`。
  - `allow_create`/`allow_delete` 默认 false。
- 构造 `CapabilitiesConfig { sites }` 放入 `AppConfig`；`lib.rs` 导出 `CapabilitiesConfig`、`SitesGrantConfig`。

- [ ] **Step 4: 接线 HostConfig 与 main**

- `HostConfig` 增加 `pub capabilities: CapabilitiesConfig`。
- `main.rs` 在移动 `app` 字段前设置 `capabilities: app.capabilities.clone()`。
- `cargo check --workspace --all-targets -j 2` 找出所有 `HostConfig { ... }` 构造点，补 `capabilities: Default::default()`；`registry.rs` 测试 helper 同样处理。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-config --test config sites_ site_toml_does_not_accept -j 2`
Expected: PASS。
Run: `cargo check --workspace --all-targets -j 2`
Expected: PASS。

```bash
git add crates/tessera-config crates/tessera-host/src/lib.rs crates/tessera-host/src/registry.rs crates/tessera-host/tests crates/tessera/src/main.rs
git commit -m "feat(config): add config-authorized site capability grants"
```

---

### Task 2: JS `sites` 宿主能力与内置模块

**Files:**
- Create: `crates/tessera-js/src/sites.rs`
- Create: `crates/tessera-js/src/builtins/sites.rs`
- Modify: `crates/tessera-js/src/lib.rs`
- Modify: `crates/tessera-js/src/builtins/mod.rs`
- Modify: `crates/tessera-js/src/module.rs`
- Modify: `crates/tessera-js/src/context.rs`
- Test: `crates/tessera-js/tests/builtins_sites.rs`
- Test initializers: `crates/tessera-js/tests/common/mod.rs`、`crates/tessera-js/tests/*.rs`、`crates/tessera-js/src/context.rs` 测试模块、`crates/tessera-host/src/registry.rs`

**Interfaces:**
- Consumes: `JsConfig`、`HostState`、`builtins::load`、`HostState.current_op`。
- Produces:
  - `pub mod sites { pub struct SitesError { pub code: String, pub message: String } impl SitesError { pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self } pub trait SitesCapability: Send + Sync { fn call(&self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, SitesError>; } }`
  - `JsConfig.sites: Option<Arc<dyn SitesCapability>>`
  - 内置模块 `require("sites")` 导出冻结对象 `{ call(method, params?) }`

- [ ] **Step 1: 写失败的 JS 能力测试**

在 `crates/tessera-js/tests/builtins_sites.rs`：

```rust
struct EchoSites;
impl tessera_js::sites::SitesCapability for EchoSites {
    fn call(&self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, tessera_js::sites::SitesError> {
        if method == "fail" {
            return Err(tessera_js::sites::SitesError::new("forbidden", "target not allowed"));
        }
        Ok(serde_json::json!({"method": method, "params": params}))
    }
}
```

测试：

- `sites_builtin_only_exists_with_capability`：普通 `cfg()`（`sites: None`）站点 `require("sites")` 加载失败且错误包含 `unknown builtin module`；`sites: Some(Arc::new(EchoSites))` 站点加载成功且 `Object.isFrozen(require("sites")) === true`。
- `sites_call_roundtrips_json_and_reports_error_code`：路由 `GET /api/echo` 调 `require("sites").call("sites.list", {a:1, nested:[true,"x"]})` 返回 `{"method":"sites.list","params":{"a":1,"nested":[true,"x"]}}`；`call("fail", {})` 捕获 `err.code === "forbidden"` 且 `err.message === "forbidden: target not allowed"`；`call("", {})`、`call("x", [])` 同步抛错。
- `sites_call_is_rejected_during_load`：加载阶段调用 `require("sites").call("x", {})` 使加载失败且错误包含 `sites is only available during an operation`。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-js --test builtins_sites -j 2`
Expected: 编译失败（模块与字段缺失）。

- [ ] **Step 3: 实现能力接口与模块**

- `src/sites.rs` 定义 `SitesError`/`SitesCapability`；`SitesError` 实现 `Error/Display/Debug/Clone/PartialEq/Eq`。
- `JsConfig` 增加 `sites` 字段，手写 `Debug`（不打印 capability）；`lib.rs` 导出 `pub mod sites;`。
- `HostState` 增加 `pub(crate) sites: Option<Arc<dyn SitesCapability>>`；`HostState::new` 接收该参数，`JsEngine::load` 从 `config.sites` 传入。
- `builtins/mod.rs` 的 `load` 增 `"sites"` 分支：从 `HostState.sites` 取 capability；缺失返回 `error("unknown builtin module")`；存在调用 `builtins::sites::build(context, capability)`。
- `builtins/sites.rs`：
  - 模块对象仅暴露 `call` 原生函数。
  - `method` 必须非空字符串；`params` 省略/null 视为 `{}`，否则必须 `is_plain_object` 且 `JSON.stringify` 成功；非法抛 `TypeError`。
  - 检查 `HostState.current_op.get().is_some()`，否则 `Error("sites is only available during an operation")`。
  - `Ok(value)` 用 `JsValue::from_json(&value, context)` 返回；`Err(err)` 构造 JS `Error`，消息 `"<code>: <message>"`（消息截断 ≤512 字符），设置 `err.code = code`；不缓存结果。

- [ ] **Step 4: 更新所有构造点并跑测试**

Run: `cargo test -p tessera-js --test builtins_sites -j 2`
Expected: PASS。
Run: `cargo test -p tessera-js -j 2`
Expected: PASS。

- [ ] **Step 5: 提交**

```bash
git add crates/tessera-js crates/tessera-host/src/registry.rs
git commit -m "feat(js): add config-granted sites capability module"
```

---

### Task 3: 受控站点工作区路径策略、读取与列表

**Files:**
- Create: `crates/tessera-host/src/sites/mod.rs`
- Create: `crates/tessera-host/src/sites/policy.rs`
- Create: `crates/tessera-host/src/sites/workspace.rs`
- Modify: `crates/tessera-host/src/lib.rs`
- Modify: `crates/tessera-host/Cargo.toml`（增加 `base64`、`cap-std`、`hmac`、`rand`、`url`）

**Interfaces:**
- Consumes: `tessera_config::{load_site_config, SiteConfig, SiteEntryKind, detect_site_entry}`、`tessera_js::sites::{SitesCapability, SitesError}`。
- Produces:
  - 常量：`MAX_FILE_BYTES = 8 * 1024 * 1024`、`MAX_TEXT_EDIT_BYTES = 512 * 1024`、`MAX_SITE_FILES = 512`、`MAX_SITE_TOTAL_BYTES = 64 * 1024 * 1024`、`MAX_UPLOAD_TOTAL_BYTES = 32 * 1024 * 1024`、`UPLOAD_CHUNK_BYTES = 512 * 1024`、`UPLOAD_STALE_AFTER = Duration::from_secs(3600)`
  - `pub(crate) fn validate_site_id(id: &str) -> Result<(), SitesError>`
  - `pub(crate) fn validate_site_file_path(path: &str) -> Result<String, SitesError>`
  - `pub(crate) struct SitesWorkspace { sites_root: PathBuf, data_dir: PathBuf, state: Mutex<WorkspaceState> }`
  - `SitesWorkspace::new(sites_root: PathBuf, data_dir: PathBuf) -> Self`
  - 只读方法：`list_sites()`、`sites_get(id)`、`files_list(id)`、`files_read(id, path)`，均返回 `Result<serde_json::Value, SitesError>`

- [ ] **Step 1: 写路径策略与读取测试**

`policy.rs` 的 `#[cfg(test)] mod tests`：

```rust
#[test]
fn path_policy_accepts_only_whitelisted_site_files() {
    for ok in ["index.js", "index.wasm", "lib/a.js", "lib/nested/b.js", "templates/home.html", "public/app.css", "public/a/b/c.bin"] {
        assert!(validate_site_file_path(ok).is_ok(), "{ok}");
    }
    for bad in [
        "site.toml", "config.toml", "../index.js", "/index.js", "lib\\a.js", "lib/a.txt",
        "templates/a/b.html", "templates/x.txt", "public/.env", "public/CON", "public/a.",
        "public/a ", "lib//a.js", "lib/./a.js", "public/a\0b", "index.js/x", "other.txt",
        "public/1/2/3/4/5/6/7/8/9",
    ] {
        assert!(validate_site_file_path(bad).is_err(), "{bad:?}");
    }
}
```

`workspace.rs` 的 `#[cfg(test)] mod tests`：

- `workspace_lists_and_reads_site_files_without_exposing_config`：创建 `b`/`a` 站点，写 `site.toml`（含合法 `[databases.main]`）、`index.js`、`lib/x.js`、`public/logo.bin`（非 UTF-8）；`list_sites` 返回 `["a","b"]`；`sites_get("a")` 返回 `entry_kind == "js"`、64 位 `revision`、`draft.base_url`、`config_toml`、`draft.runtime_timeout == null`；`files_list` 不含 `site.toml`，`public/logo.bin` 为 `kind:"binary", editable:false`；`files_read("a","index.js")` 返回内容与 64 位 `sha256`；读取 `public/logo.bin` 返回 `invalid_argument`。
- `workspace_rejects_symlinked_site_or_component`：`#[cfg(unix)]` 在 `sites_root` 建指向外部目录的 `escape` 符号链接、站内 `public/link -> /tmp`；`list_sites` 不把 `escape` 当有效站点，`files_list("escape")`/`files_read("a","public/link/x")` 返回错误且不读外部文件；Windows 尝试 `symlink_dir`/`symlink_file`，权限不足时跳过。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host sites::policy -j 2`
Expected: 编译失败（模块不存在）。

- [ ] **Step 3: 实现路径策略与安全目录访问**

- `validate_site_id`：ASCII 小写/数字/`-`/`_`，长度 1–32，首字符字母数字。
- `validate_site_file_path`：先拒绝 UTF-8 长度 >256、控制字符、`\`、NUL、前导/尾随 `/`、空段；按 `/` 分割逐段校验正则 `^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$`、拒绝 `..`/`.`、末尾 `.`/空格、Windows 保留设备名（忽略大小写并去扩展名比较）；总段数 ≤8；顶层规则：拒绝 `site.toml`；`index.js`/`index.wasm` 单文件；`lib/...` ≥2 段且末段 `.js`；`templates/...` 恰好 2 段且末段 `.html`（长度 >5）；`public/...` ≥2 段；其他拒绝。
- `is_editable_file(path)`：`index.js`、`lib/*.js`、`templates/*.html`、`public/**` 扩展名属于 `js,css,html,htm,txt,json,svg,xml,md,yaml,yml,toml`。
- 安全打开：canonicalize `sites_root` 后用 `cap_std::fs::Dir::open_ambient_dir`；打开站点目录前 `symlink_metadata` 要求目录且非 symlink；每次访问逐分量检查 `symlink_metadata` 拒绝符号链接，再通过 `cap-std` `Dir` 操作（禁止字符串拼接后直接用 `std::fs` 写用户路径）。

- [ ] **Step 4: 实现读取/列表**

- `WorkspaceState` 含 `uploads: BTreeMap<String, UploadSession>`（Task 5 使用）。
- `list_sites`：遍历 `sites_root` 一级目录（跳过 `.` 开头），合法 ID 尝试 `load_site_config`；成功返回 `{id, valid:true, base_url, default, domains, entry_kind}`；失败返回 `{id, valid:false, error: <=200 字符安全摘要}`；按 id 排序。
- `sites_get`：站点存在；读取 `site.toml`；`load_site_config`（否则 `invalid_config`）；`revision = sha256_hex(site.toml bytes)`；`draft` 的 `settings` 取 `SiteConfig.settings`，`runtime_timeout` 从原始 TOML 顶层读取字符串（缺失为 null），`domains` 转数组；`entry_kind` 由 `detect_site_entry` 返回。
- `files_list`：递归允许根，拒绝 symlink/非普通文件；超文件数/总大小返回 `limit_exceeded`；条目 `{path, size, editable, kind}` 排序。
- `files_read`：校验路径、`is_editable_file`、普通文件、`size <= MAX_TEXT_EDIT_BYTES`；UTF-8 解码失败 `invalid_argument`；计算 sha256 返回 `{path, content, sha256}`。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-host sites::policy sites::workspace -j 2`
Expected: PASS。
Run: `cargo check --workspace --all-targets -j 2`
Expected: PASS。

```bash
git add crates/tessera-host/src/sites crates/tessera-host/src/lib.rs crates/tessera-host/Cargo.toml Cargo.lock
git commit -m "feat(sites): add confined workspace read and path policy"
```

---

### Task 4: 站点配置编辑、新建、校验、事务与删除

**Files:**
- Create: `crates/tessera-host/src/sites/config.rs`
- Create: `crates/tessera-host/src/sites/validate.rs`
- Create: `crates/tessera-host/src/sites/transaction.rs`
- Modify: `crates/tessera-host/src/sites/workspace.rs`
- Modify: `crates/tessera-host/src/registry.rs`（`list_site_dirs` 跳过 `.` 开头目录）
- Modify: `crates/tessera-host/src/reload.rs`（忽略顶层 `.` 开头目录）
- Test: `crates/tessera-host/src/sites/workspace.rs` 测试模块、`crates/tessera-host/tests/host_reload.rs`

**Interfaces:**
- Consumes: Task 3 `SitesWorkspace`/路径策略；`load_site_config`、`TemplateSet::load`、`tessera_js::check_js_syntax`、`tessera_wasm::check_wasm_component_with_schedule`。
- Produces:
  - `SiteDraft`（`Deserialize, Serialize, Clone, Debug`）：`base_url: String`、`default: bool`、`runtime_timeout: Option<String>`、`domains: Vec<DomainDraft>`、`settings: serde_json::Map<String, serde_json::Value>`；`DomainDraft { host: String, certificate: Option<String> }`
  - `SitesWorkspace::{sites_create, sites_update_config, sites_save_raw_config, sites_delete}`
  - 内部 `validate_snapshot(snapshot_dir, site_id, sites_root) -> Result<(), SitesError>`
  - 内部 `apply_change_set(...)` 带测试 failpoint

- [ ] **Step 1: 写失败的配置/校验/事务测试**

`workspace.rs` 测试：

- `create_site_writes_valid_starter_and_rejects_duplicates`：`draft(base_url="https://new.example.com", domains=["new.example.com"], default=false, timeout=Some("2s"), settings={"k":"v"})`；`sites_create("new", draft)` 成功；`load_site_config` 解析出 `settings.k == "v"`；`index.js == "app.get(\"/\", function () { return \"site ready\"; });\n"`；revision 64 位；重复创建 `already_exists`；已有站点 host 相同时 `validation_failed` 且新目录不存在；已有 default 时创建另一个 default `validation_failed`。
- `update_config_preserves_advanced_sections_and_checks_revision`：手工写含合法 `[databases.main]`、合法证书分组（现有测试 fixture 完整字段）和 `[settings]` 的站点；`sites_update_config` 修改 `base_url/domains/settings/runtime_timeout`；结果高级表仍在且 `databases.main.driver == "sqlite"`；返回新 revision；旧 revision 再调返回 `conflict` 且 `site.toml` 字节不变。
- `save_raw_config_validates_and_rejects_invalid_config`：非法 TOML、重复 host、JS 语法 `app.get(`、WasM 站点写 `index.wasm = b"not wasm"` 再保存合法 TOML，均返回 `validation_failed`/`invalid_config` 且 `site.toml`/入口不变；合法新 TOML 成功且不改 `index.js`。
- `transaction_rolls_back_on_io_failure`：对 `apply_change_set(..., fail_after: Some(1))`，原文件 `old`、变更 upsert `new` + 另一文件；返回 `io_error` 后原文件恢复 `old`、另一文件不存在、备份/临时目录清理；生产传 `None`。
- `deleted_site_moves_to_hidden_trash_and_is_not_rescanned`：`sites_delete("gone","wrong")` 返回 `invalid_argument`；正确确认后 `sites/gone` 不存在、`sites/.tessera-admin/trash/*-gone/site.toml` 存在、`list_sites` 不含 `gone`；在 `host_reload.rs` 在运行的 host 下创建 `.hidden/site.toml` 不产生该站点路由（或断言仍 404）。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host sites::workspace -j 2`
Expected: 失败（方法未实现）。

- [ ] **Step 3: 实现 `SiteDraft` 与 TOML 生成**

- `config.rs`：
  - `draft_to_toml(site_id, draft, existing: Option<&str>) -> Result<String, SitesError>`：创建构造 `toml::Table`（`base_url/default/可选 runtime_timeout/domains 数组表/非空 settings`）；更新先 `toml::from_str::<toml::Value>` 要求顶层表，覆盖/删除字段，保留 `certificates/databases/wasm` 等其他顶层表；JSON null/不支持值 `invalid_argument`；`settings` 用 `toml::Value::try_from`。
  - `parse_draft(params)` 用 `serde_json::from_value::<SiteDraft>`（`#[serde(deny_unknown_fields)]`）；domains 为空交给 `parse_site_config` 报 `invalid_config`。
  - 空 `settings` 删除该键；`revision_of_config(dir)` 计算 sha256 hex。
- `sites_create`：校验 id、目录不存在、草稿生成 TOML；在 `<sites_root>/.tessera-admin/tmp/<tx>/site` 写 `site.toml` + starter `index.js`；`validate_snapshot`；校验通过后 `fs::rename` 到 `<sites_root>/<id>`（同文件系统原子；目标存在拒绝）；失败清理 tmp；返回 `{id, revision}`。不直接访问 registry。
- `sites_update_config`：读取现有 `site.toml` 算 revision 与 `expected_revision` 比较；生成新文本；构建完整快照（当前文件 + 覆盖 `site.toml`）；校验；通过后事务写 `site.toml`；返回新 revision。
- `sites_save_raw_config`：同样 revision 检查，使用传入 `config_toml` 文本；快照校验后提交；不改入口文件。
- `sites_get` 的 draft 构造共用 `SiteDraft`。

- [ ] **Step 4: 实现快照校验与跨站点冲突检查**

- `validate.rs`：
  - `collect_snapshot_files(site_dir)` 只收集白名单普通文件；统计文件数/总大小；不跟随符号链接。
  - `validate_snapshot`：`detect_site_entry`（缺失/互斥报 `validation_failed`）、`load_site_config`、`TemplateSet::load`；JS 调 `check_js_syntax`；Wasm 调 `check_wasm_component_with_schedule`（带 `wasm.schedule_interval`）；错误摘要截断 ≤200 字符，不回显源码/配置值。
  - 跨站点：遍历 `sites_root` 一级非 `.` 目录（跳过自身），对可 `load_site_config` 的站点比较精确 host、`*.` 通配 base、`default`；冲突返回 `validation_failed`；创建时检查站点目录/ID 不重复。
- `registry.rs` `list_site_dirs` 跳过 `name.starts_with('.')`；`reload.rs` `classify_event` 首个 relative 分量以 `.` 开头直接忽略。

- [ ] **Step 5: 实现事务提交与删除**

- `transaction.rs`：
  - `ChangeSet { upserts: BTreeMap<String, Vec<u8>>, deletes: BTreeSet<String> }`，路径先经 `validate_site_file_path`；配置变更仅内部调用允许 `site.toml`。
  - `apply_change_set(sites_root, data_dir, site_id, change_set, fail_after: Option<usize>)`：通过 `cap-std` 打开站点目录；先备份将覆盖/删除的旧文件到 `<data_dir>/admin/transactions/<tx>/backup/`；upsert 创建父目录（逐段检查非 symlink）、写同目录临时文件、rename 覆盖；delete 删除普通文件并清理空的 `lib`/`templates`/`public` 子目录；每步后命中测试 failpoint 则返回注入 `io_error`；任何错误回滚（恢复备份/删除新增/重建目录）后返回 `io_error`；成功清理事务目录。
- `sites_delete`：校验 `confirm_id == id`、站点存在；在 `<sites_root>/.tessera-admin/trash/` 创建目录，`fs::rename(site_dir, trash_dir)`；失败保持原站点不动并返回 `io_error`；成功返回 `{id}`（watcher 后续移除路由）。

- [ ] **Step 6: 运行测试与提交**

Run: `cargo test -p tessera-host sites::workspace -j 2`
Expected: PASS。
Run: `cargo test -p tessera-host --test host_reload -j 2`
Expected: PASS。

```bash
git add crates/tessera-host/src/sites crates/tessera-host/src/registry.rs crates/tessera-host/src/reload.rs crates/tessera-host/tests/host_reload.rs
git commit -m "feat(sites): add validated config editing and transactional changes"
```

---

### Task 5: 文本文件写入/删除与分块上传

**Files:**
- Create: `crates/tessera-host/src/sites/upload.rs`
- Modify: `crates/tessera-host/src/sites/workspace.rs`
- Modify: `crates/tessera-host/src/sites/mod.rs`
- Test: `crates/tessera-host/src/sites/workspace.rs`、`crates/tessera-host/src/sites/upload.rs` 测试模块

**Interfaces:**
- Consumes: Task 4 的 `SiteDraft`/`validate_snapshot`/`apply_change_set`；Task 3 路径策略与配额；`cap-std`、`base64`。
- Produces:
  - `SitesWorkspace::{files_write, files_delete, uploads_begin, uploads_add_file, uploads_chunk, uploads_finish_file, uploads_delete_path, uploads_commit, uploads_abort}`
  - `UploadSession { upload_id, site_id, files: BTreeMap<String, UploadFile>, deletes: BTreeSet<String>, created_at: Instant }`
  - `UploadFile { size, received, finished }`

- [ ] **Step 1: 写文件与上传测试**

- `text_file_edit_checks_sha_and_validates_snapshot`：`files_read("a","index.js")` 得 sha；带正确 sha `files_write` 新内容成功并返回新 sha；旧 sha 再写 `conflict` 内容不变；写非法 JS `validation_failed` 原内容不变；新建 `lib/new.js` 成功；已存在文件不传 expected 返回 `conflict`；写 `site.toml`/`../x` 返回 `invalid_path`；写 512 KiB+1 字节 `limit_exceeded`。
- `delete_file_checks_digest_and_cannot_remove_entry`：删除 `public/x.css` 成功；删 `index.js` `validation_failed` 文件仍在；删不存在 `not_found`；错误摘要 `conflict`。
- `chunked_upload_restores_binary_bytes_exactly`：站点 `a`；`uploads_begin("a")`；`uploads_add_file(id,"public/blob.bin", 700*1024)`；`bytes = (0..700*1024).map(|i| (i%251) as u8)`；按 512 KiB 分块标准 base64 调 `uploads_chunk`（验证 offset）；`uploads_finish_file` + `uploads_commit`；磁盘 `sites/a/public/blob.bin` 与 `bytes` 完全相等；暂存目录清理。
- `chunked_upload_switch_entry_js_to_wasm`：站点 `a` 原 `index.js`；用 `include_bytes!("../../../tessera-wasm/tests/fixtures/wasi_http_guest.wasm")` 上传 `index.wasm`，`uploads_delete_path(id,"index.js")`，finish/commit；结果只有 `index.wasm` 且 `load_site_config` 为 `SiteEntryKind::Wasm`；若不同时删 `index.js` 则 `validation_failed` 且旧站点不变。
- `upload_rejects_bad_offset_base64_and_quota`：offset 不等、非法 base64 `"@@@"`、超过声明 size、文件 >8 MiB、会话总声明 >32 MiB、空会话 commit、未 finish commit 分别返回 `invalid_argument`/`limit_exceeded`/`upload_incomplete`；路径 `site.toml`/`../x` 返回 `invalid_path`；`uploads_abort` 后 chunk/commit `not_found`；`data_dir/admin/uploads/` 放超过 1 小时的旧会话目录，`uploads_begin` 后清理。
- `uploaded_delete_and_upload_commit_are_atomic_on_validation_failure`：会话上传 `public/a.css`（合法）同时 `delete_path("public/old.css")`，再上传 `index.js` 为 `app.get(`；commit `validation_failed` 后 `public/old.css` 仍在、`public/a.css` 不存在。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host sites::workspace -j 2`
Expected: 失败（方法未实现）。

- [ ] **Step 3: 实现文本写入/删除**

- `files_write(id, path, content, expected_sha256)`：校验路径/`is_editable_file`/`content.len() <= MAX_TEXT_EDIT_BYTES`；读取现有普通文件（存在则算 sha，expected 缺失/不匹配 `conflict`；不存在但路径存在 `conflict`）；构造 `ChangeSet` 覆盖；完整快照校验；`apply_change_set`；返回 `{path, sha256}`。
- `files_delete(id, path, expected_sha256)`：路径校验；文件必须存在；提供摘要时匹配否则 `conflict`；删除后的完整快照校验（禁止删唯一入口）；事务提交；返回 `{}`。

- [ ] **Step 4: 实现上传会话**

- `UploadSession` 存 `WorkspaceState.uploads`；暂存目录 `<data_dir>/admin/uploads/<upload_id>/files/`；`upload_id` 用 `rand` 16 字节小写 hex。
- `uploads_begin(site_id)`：站点存在且合法；清理 `data_dir/admin/uploads` 中超过 1 小时的目录；创建会话目录；返回 `{upload_id}`。
- `uploads_add_file(upload_id, path, size)`：校验会话/路径（拒绝 `site.toml`）；`size <= MAX_FILE_BYTES`；路径未声明；会话总声明 ≤32 MiB；创建空暂存文件；记录 `{size, received:0, finished:false}`；返回 `{offset:0}`。
- `uploads_chunk(upload_id, path, offset, data_base64)`：校验会话/文件；`offset == received`；`STANDARD.decode` 严格解码，失败 `invalid_argument`；解码长度 ≤512 KiB 且 `received + len <= size`；追加写入；返回 `{offset: received}`。
- `uploads_finish_file`：`received == size` 才置 `finished=true`；返回 `{size}`。
- `uploads_delete_path`：校验路径、不与上传路径重复、不是 `site.toml`；加入 `deletes`。
- `uploads_commit(upload_id)`：至少一个文件或删除且所有文件 finished；读取暂存文件构建当前站点快照叠加 upserts/deletes，重新检查配额；`validate_snapshot`；通过后 `apply_change_set`；清理会话/暂存；返回 `{id, revision}`（提交后 `site.toml` sha256）。
- `uploads_abort`：删除暂存目录与内存会话；不存在 `not_found`。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-host sites::workspace sites::upload -j 2`
Expected: PASS。

```bash
git add crates/tessera-host/src/sites
git commit -m "feat(sites): add text editing and chunked upload support"
```

---

### Task 6: 授权执行、能力分发与 JS runtime 接线

**Files:**
- Create: `crates/tessera-host/src/sites/capability.rs`
- Modify: `crates/tessera-host/src/sites/mod.rs`
- Modify: `crates/tessera-host/src/registry.rs`（`spawn_slot_runtime` 注入 capability）
- Test: `crates/tessera-host/tests/host_sites_capability.rs`

**Interfaces:**
- Consumes: Task 1 `HostConfig.capabilities`、Task 2 `JsConfig.sites`/`SitesCapability`、Task 5 `SitesWorkspace` 全部方法。
- Produces:
  - `pub(crate) struct ScopedSitesCapability { workspace: Arc<SitesWorkspace>, grantee: String, grant: SitesGrantConfig }`
  - `impl ScopedSitesCapability { pub(crate) fn new(workspace: Arc<SitesWorkspace>, grantee: String, grant: SitesGrantConfig) -> Self }`
  - `impl SitesCapability for ScopedSitesCapability`（方法表与授权规则按 Spec 第 3.2、7 节）

- [ ] **Step 1: 写授权执行集成测试**

在 `crates/tessera-host/tests/host_sites_capability.rs`（辅助：写普通站点 `managed`/`other`，写 `manager` 站点 `index.js` 用 `require("sites")` 暴露 `/api/call?method=...` POST JSON params 的测试路由，调用 `sites.call(method, params)`，成功返回结果 JSON，捕获错误返回 `{code, message}` 状态 200 以便断言错误码；构造 `HostConfig` 设置 `capabilities`）：

- `site_without_grant_cannot_load_sites_module`：`manager` 无授权；构建 host；请求 `manager` host `/api/call` 返回 503（首次加载 runtime 失败保留 Host 占位），且站点目录未变。
- `explicit_grant_limits_sites_and_blocks_self`：授权 `manager`：`allowed_sites=["managed"]`，`allow_create=false`，`allow_delete=false`。
  - `sites.list` 只返回 `managed`（不含 `manager`/`other`）；
  - `sites.get managed` 成功；`sites.get manager`、`sites.get other` 返回 `forbidden`；`sites.create`/`sites.delete` 返回 `forbidden`；
  - `files.write managed` 写入 `public/x.css` 成功并返回 sha；`files.write manager` 返回 `forbidden`；
  - `sites.save_raw_config manager` 返回 `forbidden`。
- `wildcard_grant_excludes_self_and_allows_create_delete`：授权 `manager`：`allowed_sites=["*"]`，`allow_create=true`，`allow_delete=true`。
  - `sites.list` 不含 `manager`，含 `managed`/`other`；
  - `sites.create` 创建 `fresh`（合法 draft）成功；轮询 `Host: fresh` 路由生效；`sites.delete fresh confirm fresh` 成功；轮询 `Host: fresh` 返回 404；
  - `sites.get manager`/`files.list manager` 仍 `forbidden`。
- `explicit_preauthorized_new_site_can_be_created`：授权 `manager` `allowed_sites=["future"]`，`allow_create=true`；创建 `future` 成功；创建 `other` 返回 `forbidden`。
- `capability_method_and_argument_errors_are_stable`：未知方法 `invalid_argument`；缺参数 `invalid_argument`；`files.read` 非法路径 `invalid_path`；上传不存在会话 `not_found`；`sites.delete` confirm 不匹配 `invalid_argument`。
- `config_cannot_be_modified_through_capability`：能力方法表不存在读写 `config.toml` 的方法；尝试 `sites.save_raw_config` 写 `../config` 目标被授权/路径校验拒绝；`sites_root` 外文件字节不变。

测试的 `manager` JS 路由要能用现有 `ctx.body`/`ctx.query`；例如：

```js
var sites = require("sites");
app.post("/api/call", function (ctx) {
  var method = ctx.query.method;
  var params = (ctx.body && typeof ctx.body === "object") ? ctx.body : {};
  try {
    return ctx.json(200, { ok: true, data: sites.call(method, params) });
  } catch (err) {
    return ctx.json(200, { ok: false, error: { code: err.code || "io_error", message: String(err.message || err) } });
  }
});
```

（若测试需要真实 HTTP 状态，可让测试只断言 JSON 的 `error.code`；授权错误码契约由能力返回保证。）

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host --test host_sites_capability -j 2`
Expected: 编译失败/授权未实现。

- [ ] **Step 3: 实现 `ScopedSitesCapability`**

- `capability.rs`：
  - 辅助 `fn target_id(params, key: &str) -> Result<&str, SitesError>`；校验 `validate_site_id`。
  - `fn ensure_allowed(&self, target: &str) -> Result<(), SitesError>`：`target != grantee`；`allowed_sites == ["*"]` 或显式包含 `target`；否则 `forbidden`。
  - `call(method, params)` `match method`：
    - `sites.list`：调用 workspace `list_sites`，过滤掉未授权/自身站点后返回 `{sites:[...]}`。
    - `sites.get`/`sites.update_config`/`sites.save_raw_config`/`files.*`：取 target（方法参数键 `id` 或 `site_id`），`ensure_allowed` 后转发 workspace 方法；配置方法要求目标已存在（workspace 处理）。
    - `sites.create`：要求 `grant.allow_create`，目标 `ensure_allowed`（允许预授权未来 ID），转发 workspace；不要求目标已存在。
    - `sites.delete`：要求 `grant.allow_delete`，`ensure_allowed`，转发。
    - `uploads.begin/add_file/chunk/finish_file/delete_path/commit/abort`：对 `uploads.begin` 按 `site_id` 做授权检查；其他 upload 方法由 workspace 在会话中记录 `site_id`，调用前查会话目标并 `ensure_allowed`（workspace 提供 `upload_site_id(upload_id)` 或 capability 持有会话目标查询）；不存在的会话 `not_found`。禁止跨会话操作未授权站点。
    - 未知方法 `invalid_argument("unknown method")`；缺参数/类型错误 `invalid_argument`。
  - `sites.list` 过滤后按 id 排序；`sites.list` 本身无需目标参数。
- `SitesWorkspace` 增加 `upload_site_id(upload_id) -> Result<String, SitesError>` 供 capability 校验（返回会话目标，不存在 `not_found`）。

- [ ] **Step 4: 接线 JS runtime**

- `registry.rs::spawn_slot_runtime`：对 `SiteEntryKind::Js` 且 `host_config.capabilities.sites.get(id)` 存在时：
  - `let workspace = Arc::new(SitesWorkspace::new(host_config.sites_root.clone(), host_config.data_dir.clone()));`
  - `let capability: Arc<dyn SitesCapability> = Arc::new(ScopedSitesCapability::new(workspace, id.to_string(), grant.clone()));`
  - 放入 `JsConfig.sites = Some(capability)`；否则 `None`。
- Wasm 分支不构造 capability。不要在任何地方按 `tessera_admin` 或内置名称判断授权。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-host --test host_sites_capability -j 2`
Expected: PASS。
Run: `cargo test -p tessera-host -j 2`
Expected: PASS。

```bash
git add crates/tessera-host/src/sites crates/tessera-host/src/registry.rs crates/tessera-host/tests/host_sites_capability.rs
git commit -m "feat(sites): enforce config-authorized site capability scopes"
```

---

### Task 7: 示例管理站点（普通 JS 站点）与示例访问控制/API

**Files:**
- Create: `examples/admin-site/site.toml.example`
- Create: `examples/admin-site/index.js`
- Create: `examples/admin-site/templates/login.html`
- Create: `examples/admin-site/templates/index.html`
- Create: `examples/admin-site/public/admin.css`
- Create: `examples/admin-site/public/api.js`
- Create: `examples/admin-site/public/sites.js`（最小占位）
- Create: `examples/admin-site/public/files.js`（最小占位）
- Create: `examples/admin-site/public/admin.js`（最小启动）
- Test: `crates/tessera-host/tests/host_admin_demo.rs`
- Test: `crates/tessera/tests/cli.rs`（仅增加“不存在 install-admin 子命令”的断言）

**Interfaces:**
- Consumes: Task 6 已接线的 `sites` 模块与授权配置；现有 `hash`/`crypto`/`url` 内置模块、模板/静态/响应助手。
- Produces:
  - 仅仓库示例文件 `examples/admin-site/**`；**不修改** `crates/tessera-host/src`（除测试外）、不修改 `crates/tessera/src/main.rs`、不新增二进制资源嵌入或安装命令。
  - 示例 `site.toml.example` 的 `[settings]`：`admin_username`、`admin_password`、`session_secret`（占位值，用户自行修改）。
  - 示例站点访问控制与 API 行为按 Spec 第 4、8 节。

- [ ] **Step 1: 写示例站点/访问控制集成测试**

`crates/tessera-host/tests/host_admin_demo.rs` 辅助 `copy_demo_site(root, site_id, host, password)`：从 `Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/admin-site")` 读取示例文件（不把示例编译进测试二进制），复制到临时 `sites/<site_id>/`（跳过 `site.toml.example`），写入测试用 `site.toml`（`base_url = "https://<host>"`、`runtime_timeout = "30s"`、`[[domains]] host = "<host>"`、`[settings]` 的 `admin_username="admin"`、`admin_password=<password>`、`session_secret="test-session-secret-0123456789abcdef0123456789abcdef"`）；`HostConfig.capabilities` 按测试设置授权。

- `demo_admin_site_files_are_normal_site_assets`：示例目录包含 `site.toml.example`、`index.js`、`templates/login.html`、`templates/index.html`、`public/{admin.css,api.js,sites.js,files.js,admin.js}`；`site.toml.example` 能被 `tessera_config::parse_site_config` 解析（占位 host 合法），`[settings]` 含三个必填键且值为非空字符串；`crates/tessera/src/main.rs` 不包含 `install-admin`/`install_admin`。CLI 测试 `install_admin_command_is_not_provided`：运行 `tessera install-admin` 返回非零（未知子命令）。
- `demo_admin_site_without_grant_fails_to_load`：复制示例并构建 host（无 capability 配置）；请求 `Host: admin.example.com` `/login` 返回 503（runtime 加载失败保留 Host 占位），站点文件未被改动；`tessera check --site` 仍通过（仅静态检查）。
- `demo_admin_site_auth_session_and_csrf`：授权 `tessera_admin` `allowed_sites=["*"], allow_create=true, allow_delete=false`；构建 host。
  - 未登录 `GET /api/sites` -> 401 JSON `error.code == "unauthorized"`；未登录 `GET /` -> 303 `Location: /login`；
  - `GET /login` -> 200 HTML 含 `action="/login"`、`method="post"`、`name="username"`、`name="password"`；
  - 错误登录（`application/x-www-form-urlencoded` `username=admin&password=wrong`）-> 303 `Location: /login?error=1` 且无 `Set-Cookie`；
  - 正确登录 `password=change-me` -> 303 `Location: /`；`Set-Cookie` 含 `tessera_admin_session=`、`HttpOnly`、`SameSite=Strict`、`Path=/`、`Max-Age=43200`；带 `X-Forwarded-Proto: https` 时含 `Secure`；
  - 带 Cookie `GET /api/sites` -> 200 `{"ok":true,...}` 且响应 `Cache-Control: no-store`；
  - 带 Cookie `POST /api/sites/create` 不带 `X-Tessera-Admin` -> 403 `error.code == "forbidden"`；带头且 body 为 `{"id":"managed","draft":{"base_url":"https://managed.example.com","default":false,"runtime_timeout":"2s","domains":[{"host":"managed.example.com","certificate":null}],"settings":{}}}` -> 200；
  - `POST /logout` 带 Cookie+头 -> 204 且 `Set-Cookie` 含 `Max-Age=0`；旧 Cookie 再访问 API -> 401。
- `demo_admin_site_rejects_tampered_expired_and_password_changed_sessions`：
  - 篡改 Cookie 末字符 -> 401；
  - 用测试 `session_secret`、用户名和密码按 JS 相同规则派生 `session_key`，生成 `v1.<exp>.<nonce>.<hmac>` 形式的 `exp=1` 过期令牌（Rust 测试用 `hmac`/`sha2`）-> 401；
  - 修改 `sites/tessera_admin/site.toml` 的 `admin_password`，等待 watcher 重载后用旧 Cookie 访问 API -> 401（新密码登录可成功）。
- `demo_admin_site_api_rejects_self_and_honors_flags`：授权 `allowed_sites=["*"]`、`allow_create=true`、`allow_delete=false`；登录后：
  - `GET /api/sites` 结果不含 `tessera_admin`；
  - `GET /api/site?site_id=tessera_admin` -> 403 `forbidden`；
  - 创建 `managed` -> 200 并轮询 `Host: managed.example.com`（draft 中 host）路由生效；`POST /api/site/delete` `{"id":"managed","confirm_id":"managed"}` -> 403 `forbidden`（无删除授权）；修改配置成功且 revision 更新。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host --test host_admin_demo -j 2`
Expected: 失败（示例目录不存在）。

- [ ] **Step 3: 创建示例站点 `site.toml.example` 与服务端 `index.js`**

- `examples/admin-site/site.toml.example`：
  ```toml
  base_url = "https://admin.example.com"
  runtime_timeout = "30s"

  [settings]
  admin_username = "admin"
  admin_password = "change-me"
  session_secret = "replace-with-a-long-random-secret"

  [[domains]]
  host = "admin.example.com"
  ```
- `examples/admin-site/index.js`：
  - 顶部 `var sites = require("sites"); var hash = require("hash"); var crypto = require("crypto"); var url = require("url");`
  - 读取 `app.settings.admin_username/admin_password/session_secret`，必须是非空字符串，否则 `throw new Error("admin settings missing")`。
  - 工具函数：`sha256Hex(s)`、`constantTimeEqualHex(a,b)`（校验 64 hex 后 `crypto.timingSafeEqual`）、`sessionKey()`（`hash.hmac("sha256", session_secret, "tessera-admin-session-v1\0" + admin_username + "\0" + admin_password, {outputEncoding:"hex"})`）、`parseCookies(header)`、`signSession(exp,nonce)`（用 `sessionKey()` 作 hex key）、`createSession()`、`verifySession(token)`（严格 `v1.<exp>.<nonce>.<mac>`，nonce 32 hex、mac 64 hex，`now < exp && exp - now <= 43200`）、`currentSession(ctx)`、`cookieHeader(token, maxAge, ctx)`（`Secure` 当 `ctx.headers["x-forwarded-proto"] === "https"`）、`clearCookie`、`redirect(ctx, location, headers)`（`ctx.text(303, "", headers)` + `Location`）。
  - 认证路由：`GET /login`（已登录 303 `/`；否则 `ctx.render("login.html", {error: ctx.query.error === "1"})`）；`POST /login`（`content-type` 前缀检查 415；`ctx.bodyText` UTF-8 长度 >8192 -> 413 JSON；`url.decodeQuery` 解析，username/password 必须字符串；SHA-256 hex 常量时间比较；失败 303 `/login?error=1`；成功 303 `/` + `Set-Cookie`）；`POST /logout`（会话+CSRF 检查；清除 Cookie，204）。
  - 中间守卫：`requirePageSession(ctx)`（无效 303 `/login`）、`requireApiSession(ctx)`（无效 401 JSON、非 GET/HEAD 缺 `X-Tessera-Admin: 1` 403 JSON）。
  - `app.static("/assets", "public");` `GET /` 渲染 `index.html`（需页面会话）。
  - API helper `callSites(method, params)` 捕获 `err.code`，映射状态：`invalid_argument/invalid_path/invalid_config/upload_incomplete` 400、`validation_failed` 422、`not_found` 404、`already_exists/conflict` 409、`limit_exceeded` 413、`forbidden` 403、其他 500；成功 `{ok:true,data}`，失败 `{ok:false,error:{code,message}}`。
  - 路由映射按 Spec 第 8 节：GET `/api/sites`、`/api/site`、`/api/files`、`/api/file`；POST `/api/sites/create`、`/api/site/config`、`/api/site/config/raw`、`/api/site/delete`、`/api/file/save`、`/api/file/delete`、`/api/upload/begin`、`add-file`、`chunk`、`finish-file`、`delete-path`、`commit`、`abort`；参数映射（`site_id` -> `id`）按 Spec 第 8 节。
  - 不记录密码/Cookie；`console` 只输出错误摘要或不输出敏感值。

- [ ] **Step 4: 写示例模板与占位前端资源**

- `templates/login.html`：原生表单 `method="post" action="/login"`，字段 username/password，错误提示；外链 `/assets/admin.css`；无内联脚本/样式。
- `templates/index.html`：`<div id="app">`，加载 `/assets/api.js`、`sites.js`、`files.js`、`admin.js`（均 `defer`），外链 `/assets/admin.css`；无内联脚本/样式。
- `public/api.js`：`window.TesseraAdmin = { api }`，`fetch(path, {method, headers:{Accept:"application/json","Content-Type":"application/json","X-Tessera-Admin":"1"}, credentials:"same-origin", body})`，解析 `{ok,data,error}`，失败抛 `Error` 并设 `err.code`；401 跳 `/login`。
- `public/admin.css` 基础样式；`public/sites.js`/`files.js` 先放 `window.TesseraAdminSites = {};`/`window.TesseraAdminFiles = {};`；`public/admin.js` 最小启动占位（Task 8/9 完整实现）。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-host --test host_admin_demo -j 2`
Expected: PASS。
Run: `cargo test -p tessera --test cli install_admin_command_is_not_provided -j 2`
Expected: PASS。
Run: `cargo test -p tessera-host -j 2`
Expected: PASS。

```bash
git add examples/admin-site crates/tessera-host/tests/host_admin_demo.rs crates/tessera/tests/cli.rs
git commit -m "feat(example): add ordinary JS admin site with its own access control"
```

---

### Task 8: 浏览器管理界面（站点列表、新建、配置编辑）

**Files:**
- Modify: `examples/admin-site/public/admin.css`
- Modify: `examples/admin-site/public/admin.js`
- Modify: `examples/admin-site/public/sites.js`
- Modify: `examples/admin-site/templates/index.html`（如需脚本顺序调整）
- Test: `crates/tessera-host/tests/host_admin_demo.rs`

**Interfaces:**
- Consumes: Task 7 的 `/api/*`、`window.TesseraAdmin.api`、登录 Cookie/CSRF 约定。
- Produces: hash 路由 `#/sites`、`#/sites/<id>/config`；站点列表/新建/配置/删除 UI；`window.TesseraAdminSites.renderSites/renderConfig`。

- [ ] **Step 1: 写页面与资源契约测试**

在 `host_admin_demo.rs` 增加 `admin_ui_pages_and_assets_are_served_without_inline_script`：

- 登录后 `GET /` 200 HTML 含 `/assets/admin.css`、`/assets/api.js`、`/assets/sites.js`、`/assets/files.js`、`/assets/admin.js`；所有 `<script` 标签均有 `src=`（无内联脚本）；无 `style=`/`<style` 内联样式（检查无 `<style`）。
- `GET /assets/api.js` 200 含 `X-Tessera-Admin`、`fetch(`；`GET /assets/sites.js` 200 含 `/api/sites/create`、`/api/site/config`、`/api/site/config/raw`、`/api/site/delete`；`GET /assets/admin.js` 200 含 `hashchange`、`#/sites`。
- 未登录 `GET /login` 200 含 `action="/login"`、`method="post"`、`name="username"`、`name="password"`，无内联脚本；`GET /assets/admin.css` 200 `Content-Type` 含 `text/css`。
- 登录后（测试辅助先创建 `managed` 站点）GET `/api/site?site_id=managed` 返回字段 `draft`/`revision`/`config_toml`，与前端读取字段一致。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host --test host_admin_demo admin_ui -j 2`
Expected: 失败（资源占位缺少标记）。

- [ ] **Step 3: 实现路由壳与 API 客户端**

- `public/admin.js`：监听 `hashchange`/`DOMContentLoaded`；默认 `#/sites`；路由解析 `#/sites/<id>/config` -> `TesseraAdminSites.renderConfig(root,id)`，`#/sites/<id>/files` -> `TesseraAdminFiles.render(root,id)`，其他 -> `renderSites`；顶部导航/退出按钮（POST `/logout` 带 `X-Tessera-Admin: 1` 后跳 `/login`）。
- `public/api.js`：实现上述 `api`；401 时跳 `/login`；错误对象保留 `code`。

- [ ] **Step 4: 实现站点列表、新建与配置编辑 UI**

- `public/sites.js`：
  - `renderSites(root)`：GET `/api/sites` 渲染表格（ID、base_url、domains、entry_kind、valid/error、“配置/源码”链接）；无效站点显示安全错误且不提供源码链接；顶部新建站点表单（id、base_url、default、runtime_timeout 默认 `2s`、domains 动态行 host/certificate、settings JSON 文本域）。
  - 新建提交：解析 settings JSON（空 `{}`；非对象本地报错不发请求）；POST `/api/sites/create` body `{id, draft:{base_url, default, runtime_timeout: value||null, domains: domains.map(d=>({host:d.host,certificate:d.certificate||null})), settings}}`；成功跳 `#/sites/<id>/config`。
  - `renderConfig(root,id)`：GET `/api/site?site_id=<encodeURIComponent(id)>`；渲染可视化表单（base_url、default、runtime_timeout、domains 行、settings JSON）和保存按钮 POST `/api/site/config` body `{site_id:id, draft:{...}, expected_revision:data.revision}`；高级原始 TOML 文本域 + 保存按钮 POST `/api/site/config/raw` body `{site_id:id, config_toml, expected_revision}`；删除区域输入 confirm id 后 POST `/api/site/delete` body `{id, confirm_id}` 成功跳 `#/sites`；403 等错误显示 `code: message`；成功后重新加载配置更新 revision；DOM 写入用 `textContent`/属性。
- `public/admin.css` 补充响应式布局、表格、表单、动态行、提示条、按钮样式，无外部字体/资源。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-host --test host_admin_demo admin_ui -j 2`
Expected: PASS。
Run: `cargo test -p tessera-host --test host_admin_demo -j 2`
Expected: PASS。

```bash
git add examples/admin-site crates/tessera-host/tests/host_admin_demo.rs
git commit -m "feat(admin-site): add site and config browser UI"
```

---

### Task 9: 浏览器源码管理与分块上传界面

**Files:**
- Modify: `examples/admin-site/public/files.js`
- Modify: `examples/admin-site/public/admin.css`
- Test: `crates/tessera-host/tests/host_admin_demo.rs`

**Interfaces:**
- Consumes: Task 5/7 的 `/api/files`、`/api/file`、`/api/file/save`、`/api/file/delete`、`/api/upload/*`；`window.TesseraAdmin.api`。
- Produces: `window.TesseraAdminFiles.render(root, siteId)` 及上传队列/文件树/编辑器。

- [ ] **Step 1: 写 UI 资源契约与上传 API 测试**

在 `host_admin_demo.rs` 增加 `admin_file_manager_assets_cover_upload_contract`：

- `GET /assets/files.js` 200 含 `/api/files`、`/api/file/save`、`/api/upload/begin`、`/api/upload/chunk`、`/api/upload/commit`、`512 * 1024`、`file.slice`、`btoa`；`admin.js` 含 `#/sites/` files 路由调用。
- 上传 API 端到端（测试辅助先创建 `managed` 站点；已登录 Cookie+CSRF，授权可管理 `managed`）：POST `/api/upload/begin` `{site_id:"managed"}` 得 upload_id；`add-file` `{upload_id,path:"public/a.bin",size:3}`；`chunk` `{upload_id,path:"public/a.bin",offset:0,data_base64:"AP8v"}` 返回 `offset:3`；`finish-file`；`commit` 得 `{id:"managed",revision}`；磁盘 `managed/public/a.bin` 字节为 `[0,255,47]`；`GET /api/files?site_id=managed` 含该路径且 `editable:false`。
- 同测试 `GET /api/file?site_id=managed&path=index.js` 返回 `content` 与 64 位 `sha256`，用于前端加载。

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p tessera-host --test host_admin_demo admin_file_manager -j 2`
Expected: 失败（`files.js` 占位）。

- [ ] **Step 3: 实现文件树与文本编辑 UI**

- `public/files.js`：
  - `render(root, siteId)`：GET `/api/files?site_id=`；左侧文件树按目录分组（目录优先、文件排序）；点击可编辑文件 GET `/api/file?site_id=&path=<encodeURIComponent>` 加载到 textarea，保存 POST `/api/file/save` body `{site_id, path, content, expected_sha256}`，成功后更新 sha/提示；不可编辑文件显示“仅支持上传替换/删除”；删除确认后 POST `/api/file/delete` body `{site_id, path, expected_sha256}` 并刷新；新建文本文件输入允许路径，保存不传 expected；所有路径以 `textContent` 渲染。
  - 返回站点/配置链接使用对应 hash 路由。

- [ ] **Step 4: 实现分块上传队列**

- 上传 UI：多选文件/目录；为每个文件指定目标站点路径（目录输入或目录上传相对路径；最终以服务端白名单为准）；“开始上传”：
  - 同一批调用一次 POST `/api/upload/begin` `{site_id}` 得 `upload_id`（失败则显示错误并中止）；
  - 对每个文件 POST `/api/upload/add-file` `{upload_id,path,size}`；
  - 按 `var CHUNK = 512 * 1024;` 循环 `file.slice(offset, offset+CHUNK).arrayBuffer()`；Uint8Array 分块转二进制串并 `btoa` 得标准 Base64（避免一次性 `apply` 栈溢出）；POST `/api/upload/chunk` `{upload_id,path,offset,data_base64}`，校验返回 advance offset；完成后 POST `/api/upload/finish-file`；
  - 所有文件完成且无待提交删除时可 POST `/api/upload/commit` `{upload_id}`；失败显示错误并允许 POST `/api/upload/abort`；支持队列删除已有文件 `POST /api/upload/delete-path` 并确认后一起 commit；
  - 显示文件名/大小/进度/成功失败；提交成功后刷新文件树。
- `admin.css` 增加文件树、编辑器、上传队列/进度样式。

- [ ] **Step 5: 运行测试与提交**

Run: `cargo test -p tessera-host --test host_admin_demo admin_file_manager -j 2`
Expected: PASS。
Run: `cargo test -p tessera-host --test host_admin_demo -j 2`
Expected: PASS。

```bash
git add examples/admin-site crates/tessera-host/tests/host_admin_demo.rs
git commit -m "feat(admin-site): add file manager and chunked upload UI"
```

---

### Task 10: 文档、全量验证与收尾

**Files:**
- Modify: `README.md`
- Update if needed: `docs/superpowers/specs/2026-12-30-js-site-admin-design.md`

**Interfaces:**
- Consumes: 前 9 个任务全部实现与测试。
- Produces: 授权配置、示例复制/配置方法、示例访问控制说明、权限边界与部署文档；全量验证通过记录。

- [ ] **Step 1: 更新 README**

加入章节说明：

```toml
# config.toml：只有被显式授权的站点才能加载 sites 模块
[capabilities.sites.tessera_admin]
allowed_sites = ["*"]
allow_create = true
allow_delete = false
```

- 使用方式（示例站点只是普通 JS 站点，不内置安装）：
  1. 把仓库 `examples/admin-site/` 复制/上传为 `sites/tessera_admin/`（或任意合法站点 ID），将 `site.toml.example` 改名为 `site.toml`，修改 `base_url`、`[[domains]]` 和 `[settings]` 中的 `admin_username`、`admin_password`、`session_secret`（使用长随机值）。
  2. 在 `config.toml` 写入上面的授权片段并重启 `tessera`。
  3. 访问 `https://<domain>/login` 登录后使用；修改示例配置后由现有 watcher 自动重载。
- 说明：管理界面只是示例普通 JS 站点；授权只来自 `config.toml`；示例自带登录/会话 Cookie/写操作 CSRF 校验，均由示例 JS 使用 `hash`/`crypto`/`url` 实现，不是宿主内置认证；生产使用前应审查/替换示例访问控制并启用 HTTPS。
- 可写范围仅授权目标站点的白名单路径；`config.toml` 与授权站点自身不可由管理界面修改；普通站点无 `sites` 能力；无 `tessera install-admin` 命令。
- 配额表（单文件 8 MiB、文本 512 KiB、站点 512 文件/64 MiB、上传 32 MiB、块 512 KiB、暂存 1h、示例会话 12h）、`data_dir/admin/uploads`、`data_dir/admin/transactions`、`sites_root/.tessera-admin/trash` 行为；删除站点为移入隐藏 trash（不自动清理）；事务失败自动回滚。
- 安全建议：`site.toml` 与 `config.toml` 设 `0600`；示例只作 demo，生产可自行添加更强访问控制或反向代理认证。

- [ ] **Step 2: 全量验证**

Run:

```bash
cargo fmt --check
cargo test --workspace -j 2
cargo check --workspace --all-targets -j 2
```

Expected: 全部通过。再运行临时目录：

```bash
cargo run -p tessera -- check --config <临时 config.toml> --sites-dir <临时 sites>
```

Expected: `check ok: ...`（临时目录不提交）。

- [ ] **Step 3: 最终自审与提交**

- 检查 `git diff`：确认没有新增宿主管理路由/管理 Host/管理 Cookie/按身份写死的特权/安装命令；示例站点只是 `examples/admin-site/` 普通文件；所有 `require("sites")` 能力仅在 `[capabilities.sites.<site_id>]` 配置下注入；普通站点/所有测试默认 `JsConfig.sites: None`；日志无敏感值；隐藏 `.tessera-admin` 被 registry/watcher 忽略。
- 对照 Spec 第 9 节逐项确认测试存在且通过。
- 提交：

```bash
git add README.md docs/superpowers/specs/2026-12-30-js-site-admin-design.md docs/superpowers/plans/2026-12-30-js-site-admin.md
git commit -m "docs: document config-authorized JS site admin demo"
```

---

## 计划自审记录

- **授权模型**：唯一授权来源为 `config.toml [capabilities.sites.<site_id>]`（Task 1），宿主注入与 JS 模块检查（Task 2/6）；无宿主管理路由/特权 runtime（计划中已完全移除）。
- **Spec 覆盖**：配置授权（Task 1）、JS `sites` 能力（Task 2）、路径与工作区（Task 3）、配置/校验/事务/删除（Task 4）、文件/上传（Task 5）、授权执行与 runtime 接线（Task 6）、普通示例管理站点及示例访问控制（Task 7）、浏览器 UI（Task 8/9）、文档/验证（Task 10）均有任务。
- **接口一致性**：`SitesCapability::call(method, params)`、`SitesGrantConfig`、`HostConfig.capabilities`、`SitesWorkspace` 方法与 Spec 第 7 节一致；管理站点 API 参数映射（`site_id -> id`、`draft`）在 Spec 第 8 节与 Task 7/8/9 一致。
- **Review Focus 测试归属**：配置授权→Task 1/2/6；路径逃逸→Task 3；配置冲突/语法失败/revision→Task 4；二进制上传/配额→Task 5；示例访问控制/CSRF→Task 7。
