# 短链 Wasm 站点与宿主通配符/定时任务设计

**状态：** 设计已确认
**日期：** 2026-12-29
**前置设计：**
- `2026-12-28-rust-rewrite-phase1-core-host-design.md`
- `2026-12-29-wasm-wasi-keyvalue-design.md`
- `2026-12-29-wasm-database-design.md`

**范围：** 将 `short-openapi`（Go）的完整短链功能移植为独立的 Tessera Wasm 站点项目；为支撑该站点，在本仓库为 Tessera 宿主新增两项通用能力：`[[domains]]` 单层通配符 Host 路由，以及 Wasm 站点可选的定时任务导出（`tessera:scheduler@0.1.0`）。

---

## 1. 目标与非目标

### 1.1 目标

- 完整移植短链功能：公开首页、`/s/<code>` 跳转、`<code>.<subdomain_base>` 二级域名跳转、查询参数按 key 覆盖合并、访问计数、多目标按顺序启用、后台登录/会话 Cookie、列表搜索分页、创建/编辑/删除、目标详情、健康检查与封禁自动切换、LRU+TTL 解析缓存、SQLite 持久化。
- 按已确认方案全新设计短链后台页面与交互：布局 A（侧边栏工作台）+ 视觉风格 C（暗夜极光）。
- 宿主增强通用可用：
  - `[[domains]]` 支持最左侧单层通配符域名（如 `*.example.com`），按“精确 > 单层通配 > default”匹配。
  - Wasm 组件可选导出 `tessera:scheduler/handler@0.1.0` 的 `tick(now-ms: u64)`；`site.toml` 新增 `[wasm] schedule_interval` 控制调用周期；短链站点用它在后台执行健康检查，不阻塞跳转。
- 新建同级独立项目目录 `D:\Workspace\novel\贵州馨抚\shortlink`（不在本仓库内提交），产出可直接被 Tessera 加载的 `sites/shortlink/{site.toml,index.wasm}`。
- 不修改 `sites/inkos/`。

### 1.2 非目标

- 不迁移 Go 项目的 ISBN、DNS、图片 OCR/AI 编辑、小说等非短链接口。
- 不自动导入旧 bbolt `data/shortlinks.db` 数据；SQLite 新库开始。
- 不引入模板引擎；页面由 Wasm guest 内嵌 HTML/CSS/JS 输出。
- 不实现 JS 的 `app.every`/`app.cron` 等价全功能调度（多任务声明、cron 表达式等）；只提供 `tick` 回调 + 周期性配置。
- 不支持多级通配符（`*.*.example.com`、`a.*.example.com`）或通配符匹配根域（`*.example.com` 不匹配 `example.com`）。
- 不改动现有 JS 站点定时任务语义、Wasm 数据库/WASI keyvalue/HTTP 语义。
- 不做旧短链记录迁移工具的持久化；不改变 `[databases]` 配置格式。

### 1.3 已确认决策

| 主题 | 决策 |
|---|---|
| 移植范围 | 只移植完整短链功能 |
| 实现语言 | Rust guest 重写为 `wasm32-wasip2` Component |
| 持久化 | `tessera:database@0.1.0` + SQLite（WAL），新库开始 |
| 项目位置 | 同级新目录 `shortlink`，站点产物放 `shortlink/sites/shortlink/` |
| 二级域名 | 宿主补通配符 Host 支持，站点配置 `*.go.example.com` |
| 健康检查触发 | 宿主补 Wasm `tick` 定时任务，后台执行 HEAD 检查与封禁切换 |
| 后台布局/风格 | 布局 A 侧边栏工作台 + 风格 C 暗夜极光 |

---

## 2. 总体架构与分工

### 2.1 本仓库（`website`）

1. `crates/tessera-config`：允许 `[[domains]].host` 为单层通配符；`base_url` 主机可被精确或通配域覆盖；`[wasm]` 新增可选 `schedule_interval`。
2. `crates/tessera-host`：注册表区分精确 Host 与通配符域，路由解析实现“精确 > 单层通配 > default”；冲突检查、热重载、`has_host`、HTTPS 重定向同步支持。
3. `crates/tessera-wasm`：
   - WIT 新增 `tessera:scheduler@0.1.0`；可选导出校验与调度调用。
   - worker 事件循环按 `schedule_interval` 调用组件导出的 `tick(now_ms)`，与 HTTP 请求串行、受超时/fuel/epoch 约束、失败后重建实例。
4. 测试与 `README.md` 文档更新。

### 2.2 同级新项目（`shortlink`）

```text
D:\Workspace\novel\贵州馨抚\shortlink\
├─ Cargo.toml / Cargo.lock          # 独立包（非 website workspace 成员）
├─ build.ps1 / build.sh             # cargo build --target wasm32-wasip2 --release 并复制 index.wasm
├─ README.md                        # 构建、配置、部署、泛域名 DNS/证书说明
├─ wit/
│  ├─ world.wit                     # 导出 HTTP incoming-handler + scheduler tick；导入 database 与 WASI
│  └─ deps/                         # wasi、tessera-database、tessera-scheduler 等 WIT 依赖
├─ assets/                          # 内嵌静态资源（include_str! 编译进组件）
│  ├─ site.css
│  ├─ admin.js
│  └─ favicon.svg
├─ src/
│  ├─ lib.rs                        # 组件导出入口；HTTP 分发与 scheduler tick 导出实现
│  ├─ config.rs                     # 读取/解析/缓存 wasi:config/store 中的 shortlink.* 配置
│  ├─ model.rs                      # LinkRecord / LinkTarget / LinkStatus / 页面视图模型
│  ├─ db.rs                         # 连接、幂等建表、行/列读取辅助
│  ├─ repository.rs                 # SQL 查询与事务操作
│  ├─ cache.rs                      # 进程内 LRU+TTL 解析缓存
│  ├─ service.rs                    # 创建/编辑/删除/搜索分页/解析/计数/URL 校验与参数合并
│  ├─ auth.rs                       # 管理员校验、HMAC-SHA256 会话 token、Cookie 解析
│  ├─ health.rs                     # tick 健康检查与封禁切换
│  ├─ web.rs                        # 路由、请求/表单/Cookie 解析、响应构建
│  ├─ pages/                        # 登录、首页、后台、404/503/错误页 HTML 渲染
│  └─ urlutil.rs                    # URL 校验归一化、查询合并、force-https、转义辅助
├─ sites/shortlink/
│  ├─ site.toml                     # 示例站点配置（占位凭据/域名）
│  └─ index.wasm                    # 构建产物，可直接由 tessera 加载
└─ tests/                           # 原生单元测试 + 真实 Wasm 运行时集成测试
```

- 组件 WIT world 导出 `wasi:http/incoming-handler@0.2.0` 与 `tessera:scheduler/handler@0.1.0`，导入 `tessera:database/database@0.1.0` 及所需 WASI 接口；用 `wit-bindgen` 生成绑定（自定义 world 需要将 `wasip2`/`wasmtime-wasi-http` 的 WASI WIT 依赖复制到 `wit/deps/`）。
- 集成测试把同级 `../website/crates/tessera-wasm`、`tessera-config`、`tessera-runtime` 作为 dev-dependency，加载构建出的 `sites/shortlink/index.wasm`，在真实 Wasmtime 运行时 + 临时 SQLite 文件 + 本地 HTTP 测试服务上运行。
- 测试脚本流程：先构建 `wasm32-wasip2` 并复制 `index.wasm`，再 `cargo test`；缺少 `index.wasm` 时集成测试给出明确构建提示。

---

## 3. 宿主增强一：通配符 Host 路由

### 3.1 配置格式与校验

- `[[domains]] host` 允许两种形态：精确域名（现状）或 `*.<base>`（单层最左侧通配）。
- 配置解析复用现有域名规范化逻辑并开启通配符许可：小写化、去尾点、只允许最左侧 `*.`、`base` 不得为空/含 `*`/为 IP、按现有 label 规则校验；`*.` 之外出现 `*` 报错。
- 同站点 `domains` 以规范化后的字符串（包含 `*.` 前缀）判重，`example.com` 与 `*.example.com` 可同时存在。
- `base_url` 主机校验：主机等于某个精确域，或被某个通配域单层匹配（`s.example.com` 被 `*.example.com` 匹配；`example.com` 不被 `*.example.com` 匹配），视为在 `domains` 中。
- 证书绑定逻辑不变：`domains` 中带 `certificate` 的通配域作为绑定域名进入 SAN（`domain_in_zone` 已剥离 `*.`）；泛域名证书签发/部署按现有 DNS-01 能力处理，不新增证书逻辑。

### 3.2 匹配与优先级

在 `tessera-host` 注册表中：

- 精确域：`hosts: HashMap<String, Arc<SiteSlot>>`（键为规范化 Host）。
- 通配域：`wildcards: HashMap<String, Arc<SiteSlot>>`（键为去掉 `*.` 的 base）。
- `resolve(host)`：
  1. `host` 非空且 `hosts` 精确命中 → 返回该站点；
  2. 否则对 `host` 按第一个 `.` 切分，若得到左 label 非空且 base 在 `wildcards` 中 → 返回该站点（即 `*.base` 只匹配 `<一个 label>.base`）；
  3. 否则返回 `default_slot`。
- `has_host(host)`：精确命中或通配命中都返回 `true`，避免通配子域请求每次触发目录重扫。
- 说明：`router.rs` 仍用现有 `normalize_host` 处理入站 Host（小写、去端口、去尾点、去非法值），不向入站 Host 开放 `*`；注册表仅对配置中的域名解析 `*.` 前缀。
- 精确域与其他站点的通配符共存且精确优先；`*.a.example.com` 与 `*.example.com` 对 `x.a.example.com` 不重叠（前者匹配 `x.a.example.com`，后者只匹配 `x.example.com`），无需最长前缀排序。

### 3.3 冲突规则与热重载

- 跨站点冲突：精确-精确重复、通配-通配重复均冲突；沿用现有“目录名排序先到先得/已加载站点优先”策略拒绝后加载站点并记录 `duplicate host`。精确域与通配符属于不同命名空间，允许共存。
- 需同步更新：初始扫描、`apply_slot`、`assign_with_precedence`、`conflict_reason`、`build_routing`、热重载/重扫路径。
- HTTPS 重定向 `resolve_https_base` 通过 `registry.resolve(host)` 取站点 `base_url`，通配子域自动生效。

### 3.4 测试

- `tessera-config`：接受 `*.example.com`；拒绝 `*foo.com`、`a.*.com`、`*.`、`*.127.0.0.1`；`base_url = https://s.example.com` 配 `*.example.com` 通过，配 `*.other.com` 报错；同站重复 `*.example.com` 报错；`example.com` + `*.example.com` 通过。
- `tessera-host`：精确优先于通配；单层匹配成功、多层（`a.b.example.com`）不匹配；根域不匹配 `*.example.com`；未命中回退 default；跨站通配重复拒绝（先到先得）；精确与其他站通配共存；热重载冲突/释放重绑定；`has_host` 对通配子域为 true；通配域 HTTPS 重定向使用站点 `base_url`。

---

## 4. 宿主增强二：Wasm 定时任务（tessera:scheduler）

### 4.1 WIT 接口

WIT 包 `tessera:scheduler@0.1.0`，接口 `handler`，唯一来源放在 `crates/tessera-wasm/wit/deps/tessera-scheduler/handler.wit`，短链项目与测试 fixture 复制同一份 WIT：

```wit
package tessera:scheduler@0.1.0;

interface handler {
  tick: func(now-ms: u64);
}
```

- 组件导出接口名为 `tessera:scheduler/handler@0.1.0`，导出函数 `tick`，签名 `(u64) -> ()`；`now-ms` 为 Unix 纪元毫秒时间戳。
- 无宿主 import；tick 为同步调用，不返回结果。
- 短链 guest 在 `tick` 内自行访问 `tessera:database`、`wasi:http/outgoing-handler`、`wasi:clocks` 等已完成能力。

### 4.2 配置

`site.toml` 的 `[wasm]` 新增可选字段：

```toml
[wasm]
schedule_interval = "60s"   # 可选；未配置 = 关闭定时调用
```

- `RawWasm` 增加 `schedule_interval: Option<String>`（仍 `deny_unknown_fields`）；解析结果 `tessera_config::WasmConfig` 增加 `schedule_interval: Option<Duration>`。
- 仅允许 Wasm 站点使用（现有 `[wasm]` 限制不变）。
- 取值范围 `100ms` 到 `1h`（含边界），使用现有 Go 风格时长解析；`0`、负数、缺单位、非法单位、越界均报 `wasm.schedule_interval` 配置错误。

### 4.3 导出校验

- 导出是**可选**的：组件未导出 `tessera:scheduler/handler@0.1.0` 时，现有站点照常加载和运行。
- 只要组件导出了该接口，就必须是接口实例并包含可调用的 `tick(u64) -> ()`；存在但签名错误/非函数时加载失败（`MissingExport`/`Load` 清晰错误）。
- 当 `schedule_interval = Some(_)` 时，导出变为必需：缺失时站点加载失败并提示需要导出 `tessera:scheduler/handler@0.1.0` 的 `tick(now-ms: u64)`。
- `check_wasm_component` 保留现有公开签名（始终校验存在时的 scheduler 导出签名）；新增带配置的校验入口供 `tessera check` 使用，配置了 `schedule_interval` 时同样要求导出存在。`spawn` 加载路径执行相同校验。

### 4.4 运行时调度语义

- 调度由 Wasm worker 线程自带的 current-thread Tokio runtime/事件循环负责，不依赖宿主 Tokio 句柄，不需要 `start_background`。
- worker 启动并完成组件校验后开始计时；首次 tick 在一个 `schedule_interval` 之后触发（不立即触发），之后按周期触发。
- worker 事件循环每轮先检查 tick 是否到期：到期则执行 tick，否则阻塞等待下一个请求或下一个到期时刻（`recv_timeout`）。因此 tick 到期后会在当前请求结束后的下一轮循环执行，不会因请求持续到来而饿死；若因长时间请求/超时错过多个周期，不补跑积压 tick，下一个周期从本次完成后重新计时（跳过错过周期）。
- tick 与 HTTP 请求在同一 worker 中**串行**执行，不并发访问组件/数据库；tick 执行期间新到 HTTP 请求排队等待，最长等待受 tick 的 `runtime_timeout` 约束。
- 每次 tick 调用前与请求一致：重置 fuel 为该预算、设置新的 epoch deadline（`Instant::now() + runtime_timeout`）、重置 stdio 捕获与取消令牌；调用导出 `tick(now_ms)`，`now_ms = SystemTime::now().duration_since(UNIX_EPOCH)` 毫秒（饱和转换）。
- 失败处理：tick timeout、trap、fuel 耗尽或实例化失败时记录含 `site`、错误类别的日志（不记录业务数据/凭据/响应体）；销毁当前实例，下次请求或 tick 前重新实例化并再次校验；不影响后续请求和其他站点。
- 组件实例重建后不会自动重跑 tick；下个周期继续。
- 关闭/热重载：worker 收到 `Shutdown` / 通道关闭后退出循环并停止计时；热重载的新 worker 使用新 `schedule_interval` 重新开始计时，旧 worker 按现有退休流程关闭。
- 未配置 `schedule_interval` 时没有定时调用（即使组件导出了 tick）。

### 4.5 测试与文档

- 新增测试 fixture guest（或扩展 fixture）导出 `tick`：
  - 配置 `schedule_interval = "100ms"` 后周期触发、参数 `now_ms` 合理递增；tick 修改实例内状态可由后续 HTTP 请求观察到。
  - 未配置 `schedule_interval` 时 tick 从不触发。
  - 配置了 `schedule_interval` 但组件不导出 scheduler → 加载失败；导出签名错误（如 `tick(u32)` 或不同接口版本）→ 校验失败。
  - tick 内 trap / 死循环超时：记录错误、实例被重建（后续 HTTP 请求正常、状态重置）、下一轮 tick 继续。
  - 配置关闭/热重载/`shutdown` 后不再触发 tick。
  - 现有 fixture 与全部现有测试不受影响。
- `README.md`：补充 `[[domains]]` 通配符示例与匹配/冲突规则、`[wasm] schedule_interval`、`tessera:scheduler/handler@0.1.0` WIT 与最小 guest 导出示例、`tessera check` 校验说明。

---

## 5. 短链站点设计（`shortlink` 项目）

### 5.1 配置

示例 `sites/shortlink/site.toml`（提交到短链项目，使用占位域名与凭据；生产部署替换并 `chmod 600`）：

```toml
id = "shortlink"
base_url = "https://go.example.com"
runtime_timeout = "20s"

[[domains]]
host = "go.example.com"

[[domains]]
host = "*.go.example.com"

[wasm]
schedule_interval = "60s"

[settings.shortlink]
base_url = "https://go.example.com"
redirect_prefix = "/s"
subdomain_base = "go.example.com"
admin_username = "admin"
admin_password = "change-me"
session_secret = "change-this-session-secret"
cache_capacity = 2048
cache_ttl_seconds = 600
health_check_interval_seconds = 60

[databases.main]
driver = "sqlite"
dsn = "file:data/shortlink.db?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(1)"
default = true
```

- guest 通过 `wasi:config/store` 读取扁平键 `shortlink.<key>`（嵌套表由宿主以 `.` 连接），首次使用时解析并缓存于实例内；实例重建后重新读取（热重载新配置生效）。
- 字段规则：
  - `base_url`：必填，合法 `http`/`https` URL，去尾 `/`；非 IP/localhost 的 `http` 生成短链时升级为 `https`（保留原 `forceHTTPS` 行为）。
  - `redirect_prefix`：默认 `/s`；必须以 `/` 开头（缺则补），去尾 `/`，禁止包含 `?`、`#`、`..`；规范化后为空回退 `/s`。
  - `subdomain_base`：可选；缺省取 `base_url` 主机名；小写、去尾点；为空、IP、localhost 或非法主机名时禁用二级域名解析与展示；配置 `*.go.example.com` 域时设为 `go.example.com`。
  - `admin_username`、`admin_password`、`session_secret`：必填非空字符串（不修剪密码）。
  - `cache_capacity`：默认 `2048`，必须为正整数；`cache_ttl_seconds`：默认 `600`，必须为正整数。
  - `health_check_interval_seconds`：默认 `60`，必须为正整数。
- 配置缺失/非法时：记录不含敏感值的错误日志，页面返回 500 配置错误页；不使用 panic/trap。健康检查依赖宿主 `schedule_interval`，未配置时功能仍可用，只是不会自动检查。
- 数据库使用默认连接（`open(None, Mode::Write)`）；未配置默认连接/打开失败返回 500 并记录错误类别。

### 5.2 路由与 HTTP 行为

所有宿主路由到本站点的 Host（`go.example.com` 与 `*.go.example.com`）进入 guest；guest 按请求 Host、路径、方法分发：

| 方法与路径 | 条件 | 行为 |
|---|---|---|
| `GET/HEAD /assets/site.css`、`/assets/admin.js`、`/assets/favicon.svg` | 任意 Host | 返回内嵌静态资源；正确 `Content-Type`；`Cache-Control: public, max-age=300`；HEAD 无 body |
| `GET/HEAD /` | Host 为基域（等于 `base_url` 主机，或等于 `subdomain_base` 且无子 label） | 返回公开首页（200 HTML） |
| `GET/HEAD /` | Host 为 `<code>.<subdomain_base>`（恰好一个前置 label 且符合短码正则） | 二级域名跳转：按短码解析（折叠大小写兜底）并 302/404/503 |
| `GET/HEAD /` | 其他（通配 host 但 label 不合短码规则） | 404 页面 |
| `GET/HEAD {prefix}/{code}` | 任意 Host | 路径跳转：短码非空且不含 `/`；精确大小写匹配；302/404/503；其他方法 405 |
| 其他路径 | 基域 | 404 |
| 其他路径 | 通配子域 | 404（`/assets/*`、`{prefix}/{code}`、`/admin/*` 由对应规则处理） |
| `GET /admin/login` | 任意 Host | 已登录 303 → `/admin/links`；否则 200 登录页 |
| `POST /admin/login` | 任意 Host | 校验表单 `username`/`password`；失败 200 登录页 + “账号或密码错误”；成功设置 Cookie + 303 → `/admin/links` |
| `POST /admin/logout` | 任意 Host | 清除 Cookie，303 → `/admin/login` |
| `GET /admin/links` | 未登录 303 → `/admin/login` | 列表页（搜索 `q`、分页 `page`、统计卡、`msg`/`err` 提示） |
| `POST /admin/links` | 未登录 303 → `/admin/login` | 创建（`original_code` 为空）或编辑；成功 303 回列表带 `msg`；校验失败 200 重新渲染列表并打开抽屉、保留输入与行内错误 |
| `POST /admin/links/delete` | 未登录 303 → `/admin/login` | 删除；303 回列表带 `msg` 或 `err`，保留 `q`/`page` |

路由细节：

- 路径匹配前对路径做百分号解码（非法编码 400/404）；前缀与 `/s` 之外均 404。`/s/`（空短码）、`/s/a/b`（含 `/`）、多余尾斜杠 404。
- 公开首页/后台/登录在基域与子域均可访问（与 Go 版本 `/admin/links` 不受 Host 影响一致）；路径跳转在任意已路由 Host 可用。
- Host 解析：取 `Host` 头（或请求 authority），小写、去端口、去尾点；IPv6/空 Host 视为非基域/非子域。
- 跳转解析：
  - 路径形式精确匹配 `code`（二进制排序，区分大小写）。
  - 子域形式先精确匹配，再按 `code_fold = lower(label)` 折叠匹配（兼容历史混合大小写短码）。
  - 解析失败/不存在 → 404 暗色 HTML 页（“短链不存在 / 该短链可能已被删除，或链接输入有误。”）。
  - 当前可用目标：从 `current_url_index` 起找第一个 `status = 'active'` 的目标；没有则 503 暗色 HTML 页（“短链暂无可用目标地址”）；全部封禁同样落到此分支。
- 查询参数合并：将请求 query 按 key 分组；目标 URL query 中与请求同名的 key 全部替换为请求的值，请求独有 key 追加，目标独有 key 保留；请求无 query 或目标解析失败则原样返回；fragment 保留。
- 成功跳转响应：`302 Found`，`Location: <merged target>`，`Cache-Control: no-store`，空 body；`HEAD` 同样返回状态与头。计数失败只记日志，不改变 302 响应。
- 访问计数：解析成功且存在可用目标时，同步执行 `UPDATE shortlinks SET hits = hits + 1, last_accessed_at = ? WHERE code = ?`，并回写缓存；使用 WASI 时钟 Unix 毫秒。
- 表单解析：`application/x-www-form-urlencoded`（`url::form_urlencoded`），保留重复 key（`url[]` → urls 列表）；Cookie 头解析为键值。请求体上限由宿主 1 MiB 保证。
- 响应统一加 `Content-Type`（HTML `text/html; charset=utf-8`、CSS、JS、SVG）与 `Content-Length`；HTML 页面加 `Cache-Control: no-store`（静态资源除外）。安全响应头：`X-Content-Type-Options: nosniff`、`Referrer-Policy: same-origin`；后台页可加基础 `Content-Security-Policy`（`default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self'`，允许必要的内联样式）。错误页统一暗色卡片风格。

### 5.3 认证与会话

- Cookie 名：`shortlink_admin`（不复用旧 `shortopenapi_admin`，避免旧域 Cookie 冲突）。
- 会话 token 与 Go 版本同构：`base64url_no_pad(username + "|" + expires_unix + "|" + hex(HMAC-SHA256(session_secret, username + "|" + expires_unix)))`，有效期 12 小时。
- Cookie 属性：`Path=/`、`HttpOnly`、`SameSite=Lax`、`Max-Age=43200`、`Expires`；当站点 `base_url` 为 `https` 或请求 `X-Forwarded-Proto: https` 时追加 `Secure`（本地 http 调试仍可登录）。
- 校验：用户名、密码、签名均常量时间比较；token base64url/字段数/过期时间/用户名/HMAC 任一不符即未登录；退出登录用 `Max-Age=0` + 过期 `Expires` 清除同名 Cookie。
- 表单 POST 仅依赖 `SameSite=Lax` Cookie 防护（与 Go 版本一致，不新增 CSRF token）；所有变更接口只接受 POST。

### 5.4 数据模型与 SQLite

时间统一为 Unix 毫秒（`INTEGER`）；现有连接资源跨请求复用，实例重建后重新 `open` 并幂等执行建表：

```sql
CREATE TABLE IF NOT EXISTS shortlinks (
  code TEXT PRIMARY KEY,
  code_fold TEXT NOT NULL UNIQUE,
  title TEXT NOT NULL DEFAULT '',
  current_url_index INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  last_accessed_at INTEGER,
  hits INTEGER NOT NULL DEFAULT 0,
  last_health_check_at INTEGER
);

CREATE TABLE IF NOT EXISTS shortlink_targets (
  code TEXT NOT NULL,
  position INTEGER NOT NULL,
  url TEXT NOT NULL,
  status TEXT NOT NULL CHECK (status IN ('active', 'banned', 'pending')),
  banned_at INTEGER,
  last_checked_at INTEGER,
  check_message TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (code, position),
  FOREIGN KEY (code) REFERENCES shortlinks(code) ON UPDATE CASCADE ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_shortlinks_last_health
  ON shortlinks(last_health_check_at);
```

- `code_fold = lower(code)`（ASCII 小写），由应用写入；唯一约束在数据库层兜底“仅大小写不同”冲突。
- 写操作均在事务内完成（`begin_transaction` → 语句 → `commit`；失败回滚）：
  - 创建：插入 `shortlinks`，按顺序插入 targets（全部 `active`，`current_url_index = 0`）。
  - 编辑：保留 `created_at`、`hits`、`last_accessed_at`；写入新 `code`/`code_fold`/`title`、`current_url_index = 0`、`updated_at = now`；删除旧 targets 后按新顺序重新插入全部 `active` 目标（不依赖数据库级联设置；改名时同步把 targets 指向新 code）。
  - 删除：先删 targets 再删 `shortlinks`；不存在返回“短链不存在”。
  - 计数：更新 `hits`/`last_accessed_at`，返回更新后记录。
  - 健康检查状态更新：重读-修改-提交（详见 5.6）。
- 列表查询：`keyword` trim 后为空取全部；否则 `WHERE lower(title) LIKE ? ESCAPE '\' OR lower(code) LIKE ? ESCAPE '\'`，模式为 `%` + 转义 `\`/`%`/`_` 后的小写关键字 + `%`；按 `code` 升序（与 bbolt 键序一致）每页 20 条；同时查询总数。页码解析失败或 `< 1` 取 1；大于总页数收敛到末页（总页数至少 1）并重查该页。
- 目标加载：按 `code` + `position` 升序；页面/健康检查统一组装为 `LinkRecord`。
- 统计聚合（全量，不受搜索词影响）：`total_links = COUNT(*)`；`total_hits = COALESCE(SUM(hits), 0)`；`all_banned`（异常/全封禁）= 不存在非 banned 目标的短链数；`normal = total_links - abnormal`。
- 值转换：`tessera:database` 返回 `Value::Integer/Text/Null` 等；封装列名读取辅助函数（缺失列/类型错误视为内部错误）。数据库错误只返回固定错误类别，不在页面/日志输出 SQL 或参数。

### 5.5 业务规则（与 Go 版本对齐）

- URL 归一化：读取 `url[]` 列表，逐项 trim，跳过空串；用 `url` crate 解析，要求 `scheme ∈ {http, https}` 且存在 host；任一项非法立即返回“短链目标地址必须是 http 或 https URL”；对归一化后的字符串去重并保持首次出现顺序；最终为空返回“至少需要一条有效的目标链接”。
- 短码：
  - 创建：trim 后为空则自动生成 6 位小写 `[0-9a-z]`（WASI 随机字节 `% 36`；最多重试 10 次，冲突/折叠冲突都重试；仍失败返回“生成唯一短链标识失败，请稍后重试”）。
  - 非空须匹配 `^[a-zA-Z0-9_-]{3,32}$`，否则“短链标识只能包含字母、数字、- 和 _，长度为 3-32”。
  - 精确已存在 → “短链标识已存在”；与其它记录仅大小写不同 → “短码与已有短码仅大小写不同：已有 \"<conflict>\"”。编辑允许改成自身仅大小写不同的写法。
  - 编辑时提交的空短码保持原码；`original_code` trim 后为空视为创建。
- 标题 trim，可为空（列表显示“未设置”）；创建/编辑后当前索引重置为 0、目标全部 active。
- 短链 URL 生成：
  - 路径形式：`{base_url（公网 http 升 https）}{prefix}/{code}`。
  - 二级域名形式：仅当 `subdomain_base` 启用且为公网主机时显示 `https://{code}.{subdomain_base}`（不带末尾 `/`）。
- 复制携带参数链接：短链 URL + 当前目标 URL 的 query 部分（如目标无 query 则纯短链），由前端 JS 计算并复制。
- 错误文案沿用 Go 版本（含上述校验错误、`短链不存在`、`短链暂无可用目标地址`、`短链已创建`、`短链已更新`、`短链已删除`、`账号或密码错误`）。

### 5.6 健康检查（tick 驱动）

宿主按 `schedule_interval` 调用 `tick(now_ms)`；guest 实现：

- 常量：`MAX_LINKS_PER_TICK = 4`；单次 HEAD 的 `connect_timeout = 3s`、`first_byte_timeout = 3s`；`User-Agent` 沿用 `Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.0`。
- 到期条件（按配置的最小检查间隔 `health_check_interval_seconds`，换算毫秒）：
  - `hits > 0`（已被访问过）；
  - 且 `last_health_check_at IS NULL`（首次访问后尚未检查）**或**（`last_accessed_at > last_health_check_at` 且 `now_ms - last_health_check_at >= 最小检查间隔`）。
  - 未被访问过的短链不检查；已检查后无新访问的短链不重复检查。
- 选取：按 `COALESCE(last_health_check_at, 0) ASC, last_accessed_at ASC` 取最多 4 条；每轮按顺序逐条处理。若 tick 无到期短链立即返回。
- 对单条短链：
  1. 组装记录及目标；从 `current_url_index` 开始定位当前目标；索引非法则跳过。
  2. 发 HEAD（`wasi:http/outgoing-handler`，不自动跟随重定向，读取/丢弃响应体后释放）：
     - 响应 `503` 且响应头 `x-wx-punish` 值为 `1` → `banned = true`，`message = "HTTP 503 X-Wx-Punish:1"`；
     - 其他 HTTP 响应 → `banned = false`，`message = "HTTP <status>"`；
     - 构建请求失败 → `banned = false`，`message = "构建请求失败: ..."`；发送/网络错误 → `banned = false`，`message = "请求异常: ..."`。
  3. 未封禁：事务更新该目标 `last_checked_at = now_ms`、`check_message = message`，并更新短链 `last_health_check_at = now_ms`；提交并更新缓存；结束该短链本轮检查（网络错误同样只记录说明，不封禁）。
  4. 封禁：在事务内重读记录并确认当前索引未变；标记当前目标 `status = 'banned'`、`banned_at = now_ms`、`last_checked_at = now_ms`、`check_message = message`、短链 `last_health_check_at = now_ms`；从 `active_index + 1` 起寻找第一个 `status != 'banned'` 的目标：找到则把 `current_url_index` 指向它；找不到保持原索引（全部封禁）。提交并更新缓存。
  5. 若发生切换：立即对新的当前目标重复第 2–4 步（同一 tick 内连续跳过被封禁目标，直到正常、网络错误或所有剩余目标均被封禁）；每一步独立提交，tick 中途超时也不丢已提交结果。
- tick 内配置/数据库错误：记录安全错误类别日志并返回，不影响宿主（下次 tick 重试）。所有时间使用传入 `now_ms`。
- 与原 Go 版本差异：检查在后台 tick 中执行，不阻塞跳转；其余判定（`503 + X-Wx-Punish:1` 封禁、网络错误不封禁、顺序切换）保持一致。

### 5.7 解析缓存

- 实例内 LRU+TTL 缓存，键为精确 `code`，值包含完整 `LinkRecord`（含 targets）与过期时间（WASI 单调时钟/当前毫秒 + `cache_ttl_seconds * 1000`）。
- 读取：命中且未过期返回；过期移除并回源 SQLite，回源成功后写入缓存。
- 写入/失效：创建/编辑/删除/计数/健康检查状态变更后同步更新或移除对应键；改名时删除旧码键并写入新码键；容量超出时淘汰最久未使用项（LRU）。
- 缓存不跨实例/worker 共享；实例重建自动清空，SQLite 为唯一数据源。

### 5.8 页面与视觉（布局 A + 风格 C · 暗夜极光）

**主题 token**：`--bg:#0b1120`、`--sidebar:#0f172a`、`--surface:#111a2e`、`--surface-2:#0e1729`、`--border:#1e2b45`、`--text:#e2e8f0`、`--muted:#7c8aa3`、`--accent-gradient:linear-gradient(135deg,#8b5cf6,#06b6d4)`、`--accent:#a78bfa`、`--success:#34d399`、`--warn:#fbbf24`、`--danger:#f87171`；短码 chip 用半透明紫底/浅紫字，卡片圆角 14–16px，细描边，聚焦环使用紫青渐变；字体使用系统字体栈（无外部字体/CDN）。

**后台 `/admin/links`**：

- 左侧固定侧栏（240px）：渐变图标 `↗` + “Shortly 短链”；导航仅保留真实存在的“短链管理”（当前激活态高亮）；底部显示已登录用户名与“退出登录”按钮（POST 表单）。侧栏不放置没有页面的“数据概览/系统设置”等死链接；可放只读小字（如健康检查说明）。≤ 960px 时收成顶部栏。
- 主区头部：标题“短链管理”+ 副标题（`路径：{base_url}{prefix}/<code>` 与 `二级域名：<code>.{subdomain_base}`，无二级域名时只显示路径）；右侧搜索表单（`q` 输入框，占位“搜索标题或短码...”，保留/清除）和渐变主按钮“＋ 新建短链”。
- 统计卡 4 个：全部短链、总访问量（大数可缩写显示，完整值 title/aria）、正常链接、异常 / 全封禁，图标/数值用绿/红强调。
- 列表卡：
  - 列：短链（短码 chip、标题或“未设置”、路径短链与二级域名链接文本）、当前目标（状态徽标：正常/待检查/已封禁 + 截断 URL + `N 个目标`）、访问量、操作。
  - 全部封禁的行当前目标显示“全部目标已封禁”与红色徽标。
  - 操作：复制短链、复制二级域名（存在时）、复制携带参数链接、详情、编辑、删除（点击弹确认对话框，确认后提交 POST 删除表单，带 `code`/`page`/`q`）。按钮/图标有文字或 aria-label 提示。
  - 行数据（标题、URL、目标 JSON、当前目标查询串等）通过 `data-*` 属性或 `<script type="application/json">` 安全传递，由 `admin.js` 事件委托读取；不使用内联 `onclick` 拼接 HTML。
- 新建/编辑右侧抽屉（480px，移动端全屏，`role="dialog" aria-modal="true"`，Esc / 点击遮罩 / 关闭按钮关闭，打开时焦点移入）：
  - 标题“创建短链”/“编辑短链”，副说明；表单字段：标题（可选）、目标地址列表（每行 URL 输入 + 删除按钮；提供“＋ 添加目标链接”，每行支持上移/下移调整顺序，至少保留 1 行）、短链标识（可选，占位 `自动生成`，提示 `3-32 位字母、数字、-、_`）。
  - 实时预览当前将生成的短链 URL（路径 + 二级域名，随短码输入变化；留空显示自动生成提示）。
  - 提交按钮“创建短链”/“保存修改”。服务端校验失败时：页面重新渲染并自动打开抽屉，恢复提交的 `original_code`、标题、所有 URL 行、短码、`page`/`q` 及行内错误提示（修复原版报错后丢失内容的问题）。编辑时隐藏字段 `original_code` 保留原短码。
- 详情抽屉：短码、标题、创建/更新/最后访问时间、访问量；目标列表按顺序显示：序号、当前启用标记、状态徽标、URL、`check_message`、最后检查时间、封禁时间。
- 分页：显示“共 N 条，第 x/y 页”，上一页/下一页及页码；保留 `q`；单页时保留简单统计；页码越界由服务端收敛。
- 空状态：无记录显示引导 + “新建短链”；搜索无结果显示“没有匹配的短链”+“清除搜索”。
- 提示条：查询参数 `msg` / `err` 在顶部显示成功/错误 banner（带关闭按钮/自动淡出可选）；不直接信任且始终转义输出。
- 时间显示：服务端渲染 `<time data-ts="<unix_ms>">YYYY-MM-DD HH:MM:SS UTC</time>`（UTC 回退）；`admin.js` 加载后将所有 `time[data-ts]` 及详情抽屉内时间按浏览器本地时区格式化。

**其他页面**：

- `/admin/login`：深色极光背景 + 居中玻璃卡片（品牌、标题“后台登录”、账号/密码输入、错误提示、渐变登录按钮），原生表单 `POST /admin/login`，无 JS 可用。
- `/` 公开首页：深色品牌 hero，标题“短链服务”、简短说明、功能标签（路径短链、二级域名、多目标自动切换、访问统计）、CTA“进入管理后台”指向 `/admin/login` 或 `/admin/links`（未登录会跳登录）。
- 404 页面：“短链不存在”暗色卡片；503 页面：“短链暂无可用目标地址”暗色卡片；500/405 错误页同主题；均返回对应 HTTP 状态码。
- `/assets/site.css` 与 `/assets/admin.js` 由 guest 内嵌提供：`admin.js` 负责抽屉开关与焦点/Esc、目标行增删与排序、实时预览、复制（`navigator.clipboard` + `execCommand` 回退 + “已复制”反馈）、删除确认对话框、时间本地化、提示条关闭；无 JS 时基础表单 GET/POST 与登录仍可工作（抽屉需 JS）。
- 移动端（≤ 768px）：侧栏折叠为顶部栏；统计卡 2×2；表格在窄屏转为卡片列表或横向滚动；抽屉全屏；按钮触控尺寸 ≥ 40px。
- 所有输出经 HTML 转义（文本、属性、URL）；生成 `href` 仅使用通过校验的 http/https 短链/目标 URL 或站内路径。

### 5.9 安全与日志

- 不记录密码、Cookie、session token、session_secret、表单原文、数据库行内容到 stdout/stderr（宿主会捕获 stdio 到日志）；仅记录错误类别（如 `config error: ...`、`db error`、`health check error`）。
- 目标 URL 仅允许 `http`/`https` 且必须带 host，避免 `javascript:` 等注入；重定向 Location 仅来自已存目标 URL + 查询合并。
- 所有页面输出 HTML 转义；JSON 嵌入脚本时转义 `<`、`>`、`&` 及行分隔符。
- 后台 Cookie 设置 `HttpOnly`/`SameSite=Lax`/HTTPS 下 `Secure`；账号密码与签名常量时间比较。
- 配置文件包含管理员密码与 session secret，README 强调生产文件权限 `600`、勿提交真实凭据；仓库内 `site.toml` 只放占位值。

### 5.10 与 Go 版本的差异说明

1. 二级域名基域由配置 `subdomain_base` 指定（可任意深度，如 `go.example.com`），不再假设“恰好三段主机”；宿主通配域 `*.go.example.com` 配合使用。
2. 健康检查由 `tick` 后台执行（不阻塞跳转），只检查最近有访问的短链；不依赖跳转请求内异步 goroutine。
3. 访问计数同步写 SQLite（原为异步 goroutine），保证跳转后计数一致。
4. 搜索同时匹配标题与短码（原版仅标题），对应新界面搜索框提示。
5. 校验失败保留表单输入与抽屉状态；时间按浏览器本地时区显示；后台视觉与交互全面重设计。
6. 新 SQLite 库开始，不做旧 bbolt 数据导入；`LinkStatusPending` 在数据模型/页面保留兼容展示，新目标创建均为 `active`。

---

## 6. 验收清单（功能对齐）

- [ ] URL 校验/去重/保序/至少一条；短码正则、自动 6 位小写、精确与大小写冲突拒绝、编辑只改大小写允许。
- [ ] 创建/编辑（重置当前索引为 0、全部目标 active）、删除、标题 trim、计数递增与最后访问时间。
- [ ] `/s/<code>` 精确大小写跳转、302、查询参数合并、404/503、方法限制、`Cache-Control: no-store`。
- [ ] `<code>.<subdomain_base>/` 跳转、混合大小写历史短码折叠匹配、非根路径 404、非短码 label 404。
- [ ] 后台登录（错误文案、Cookie 属性、12h 过期、HMAC 校验、登出清 Cookie）、未登录 303。
- [ ] 列表搜索（标题/短码、大小写不敏感、LIKE 转义）、分页 20 条/页、越界收敛、统计卡聚合。
- [ ] 后台创建/编辑抽屉、目标增删与上移/下移、实时预览、校验失败保留输入并自动重开抽屉。
- [ ] 复制短链/二级域名/携带参数链接、详情抽屉、删除确认。
- [ ] 健康检查 tick：到期选择、HEAD 语义、`503 + X-Wx-Punish:1` 封禁切换、连续跳过封禁目标、网络错误不封禁、全封禁 503、tick 超时/异常恢复。
- [ ] 缓存命中/失效/改名/过期/容量淘汰。
- [ ] 视觉：布局 A（侧栏 + 统计卡 + 列表卡 + 右侧抽屉）、风格 C 暗夜极光、登录/首页/404/503 主题统一、移动端适配、无死链导航。
- [ ] 宿主：通配符 Host 路由与调度 tick 的全部配置/路由/运行时测试通过并更新 README。

---

## 7. 测试与验证计划

### 7.1 本仓库（`website`）

- `tessera-config` 单元/配置测试：通配符域合法/非法/重复、`base_url` 被通配覆盖/不覆盖、`schedule_interval` 合法/非法/越界、JS 站点出现 `[wasm]` 仍报错。
- `tessera-host` 测试：精确 > 单层通配 > default；单层/多层/根域边界；通配重复冲突与先到先得；精确与通配共存；热重载冲突、释放后重绑定；`has_host` 命中通配；通配域名 HTTPS 重定向。
- `tessera-wasm` 测试：新 fixture（可导出 tick）覆盖周期触发、未配置不触发、缺导出/签名错误拒绝、tick trap/超时后实例重建与继续调度、关闭/热重载停止；`check_wasm_component` 对 scheduler 导出的校验；现有全部测试保持通过。
- `cargo test --workspace --all-targets`（或仓库既定测试命令）与 `cargo build --locked`。

### 7.2 短链项目（`shortlink`）

- 原生单元测试（`cargo test`，不依赖 Wasm 运行时）：URL 校验/归一化/去重/查询合并/force-https、短码正则与生成、搜索 LIKE 转义、页码/分页计算、认证 token 签发/校验/过期/篡改、常量时间比较辅助、HTML 转义、时间格式化、健康检查到期条件与切换状态机（纯逻辑）、目标排序/去重。
- 真实 Wasm 集成测试（dev-dependencies 引用同级 `tessera-wasm`/`tessera-config`/`tessera-runtime`，加载 `sites/shortlink/index.wasm`，临时 SQLite 文件，`WasmConfig { wasm: WasmConfig { schedule_interval: Some(..), .. }, databases: ... }`）：
  - 首页、静态资源、登录错误/成功（Cookie 属性、Secure 条件）、未登录跳转、登出。
  - 创建短链（自动码/自定义码/非法 URL/非法码/重复/大小写冲突）、列表搜索分页、统计卡数据、编辑（改名、只改大小写、重置目标）、删除。
  - `/s/<code>` 302 与查询参数合并、大小写敏感、404、503、HEAD/405。
  - 模拟二级域名 Host 访问 `/` 跳转与大小写折叠、非根路径 404、label 不合法 404。
  - 多目标健康检查：本地 HTTP 测试服务对当前目标返回 `503 + X-Wx-Punish: 1`，等待 tick 触发后自动 banned 并切换到下一目标；连续封禁跳过；网络错误不封禁；全部封禁后跳转 503。
  - tick 超时/异常后实例重建、请求仍正常；关闭后不再 tick。
- 端到端冒烟：使用本仓库构建的 `tessera` 可执行文件 `check --site sites/shortlink` 及 `--sites-dir sites --data-dir <临时目录> --listen 127.0.0.1:<port>` 启动，通过真实 HTTP 请求（带 Host 头）验证首页、登录、创建、跳转；验证 `*.go.example.com` Host 路由到站点。
- 构建产物：`sites/shortlink/index.wasm` 由脚本刷新并保留在站点目录中，可直接运行。

### 7.3 质量门槛

- 本仓库现有测试与新增测试全部通过；无 clippy/编译警告回归（至少不新增）。
- 短链项目单元/集成测试全部通过；`index.wasm` 可用 `tessera check --site` 校验。
- README（本仓库与短链项目）与实现一致。

---

## 8. 文档与交付

- 本仓库 `README.md` 更新：
  - `[[domains]]` 通配符格式、单层匹配规则、优先级、冲突与证书说明。
  - `[wasm]` 配置块加入 `schedule_interval`；新增“Wasm 定时任务（`tessera:scheduler`）”小节（WIT、导出校验、调度/超时/失败语义、示例）。
- 短链项目 `README.md`：
  - 前置工具（Rust `wasm32-wasip2` target、wit-bindgen 依赖）、构建脚本用法、测试命令。
  - `site.toml` 字段说明与示例、`settings` 必填/默认值、管理员凭据安全提示。
  - 部署说明：复制 `sites/shortlink` 到 Tessera 站点目录；`[databases.main]` SQLite 文件路径与备份（连同 `-wal`/`-shm` 或停机备份）；泛解析 DNS 与泛域名证书（DNS-01）；`runtime_timeout` 与 `schedule_interval` 调整建议。
  - 与 Go 版本的差异与未迁移范围（旧 bbolt 数据、ISBN/DNS/图片/小说接口）。
