# 反向代理 Basic Auth 支持设计

**状态：** 已确认
**日期：** 2026-12-28
**前置设计：** `2026-12-28-rust-rewrite-phase3-reverse-proxy-design.md`

## 1. 目标

为 `app.proxy(pattern, config)` 增加可选的 HTTP Basic Auth 访问控制：

- 每个代理路由独立配置 `basicAuth`，支持多个用户名/密码；
- 在代理转发前完成认证，未认证请求不得访问上游、读取请求体或建立 Upgrade；
- 支持从 `app.settings` 冻结对象读取凭据；
- 保持纯配置加载期校验、热重载原子替换、日志不泄露凭据；
- 认证通过后默认不把代理凭据转发给上游，允许通过现有 Header 规则显式覆盖。

### 非目标

- 不支持 htpasswd/bcrypt/argon2 等哈希密码配置或密码修改接口。
- 不增加登录页、Cookie/Session、Bearer/JWT 认证或多因素认证。
- 不使用环境变量读取凭据。
- 不改变未配置 `basicAuth` 的代理路由行为，不改变健康检查探针行为。

## 2. 配置 API

```js
app.proxy("/admin", {
  upstreams: ["http://127.0.0.1:9001"],
  basicAuth: {
    realm: "Admin Area",          // 可选；默认 "Restricted"
    users: {                      // 必需；至少一个用户
      alice: "s3cret",
      bob: "another-password"
    }
  }
});
```

### 2.1 字段与校验

- `basicAuth` 为可选对象，只允许 `realm`、`users` 字段；未知字段报错。
- `users` 必需且为非空对象；每个键为用户名、值为密码，均必须为非空字符串。
- 用户名不得包含 `:`、CR、LF、NUL 或 ASCII 控制字符（`0x00..=0x1F`、`0x7F`）。
- 密码不得包含 CR、LF、NUL，允许包含 `:` 与其他 UTF-8 字符。
- `realm` 可选，默认 `"Restricted"`；提供时必须非空且仅含可安全用于 HTTP quoted-string 的 ASCII 字符，拒绝 `"`、`\`、CR/LF、NUL 及其他控制字符。
- `basicAuth` 省略表示该路由不启用 Basic Auth；若显式提供（包括 `undefined`、`null` 或其他非对象值）则按纯配置校验规则报错，必须严格通过上述校验。
- 配置可来自 `site.toml`/`app.settings` 中的普通对象；加载阶段编译校验，非法配置导致站点加载失败（热重载失败保留旧代理）。

## 3. 认证与转发行为

### 3.1 执行时机

- 请求经代理表匹配后，在 `ProxyRoute::handle` 的最开始执行认证检查。
- 认证在 WebSocket/Upgrade 判断、请求体检查、读取请求体、上游选择和建立上游连接之前完成；未认证的 Upgrade 请求不会收到 426 或 101，而是 `401`。
- 健康检查探针由内部直接发起，不经过客户端认证。
- 不同代理路由的 `basicAuth` 互相独立；未配置的路由保持原行为。

### 3.2 Authorization 解析与校验

- 读取 `Authorization` 请求头：方案名大小写不敏感地要求为 `Basic`，凭据部分为一个标准 Base64 token（允许首尾空白）。
- 严格 Base64 解码（`base64` 标准引擎），解码结果必须是合法 UTF-8。
- 按第一个 `:` 分割为用户名与密码；缺少 `:`、用户名为空、密码为空、Base64 非法或非 UTF-8 均认证失败。
- 在配置的 `users` 中查找用户名，并以恒定时间比较密码字节；未知用户同样执行一次比较，避免明显的用户枚举时序差异。
- 缺失/畸形/不匹配统一返回相同响应，不区分原因、不记录凭据。

### 3.3 401 响应

- 状态码 `401 Unauthorized`。
- `WWW-Authenticate: Basic realm="<realm>"`（realm 已在配置阶段验证可直接引用）。
- `Cache-Control: no-store`。
- 正文 `Unauthorized`，`Content-Type: text/plain; charset=utf-8`。

### 3.4 Header 处理

- 当路由启用了 `basicAuth` 且认证成功时，代理默认在转发前移除客户端传入的 `Authorization` 请求头，避免把代理凭据泄露给上游。
- 移除发生在现有 `headers.request` 规则应用之前，因此配置显式 `set`/`add` `Authorization` 时仍可覆盖为上游所需值。
- 未配置 `basicAuth` 的路由保持原有透传行为（包括原有 Header 规则）。
- 401 响应不经过上游，不执行上游 Header 规则。

## 4. 模块与代码边界

- `crates/tessera-proxy/src/config.rs`：
  - 新增 `BasicAuthConfig { realm: String, users: Vec<(String, String)> }`（或等价结构）；
  - `ProxyConfig` 新增 `basic_auth: Option<BasicAuthConfig>`；
  - 解析并校验 `basicAuth`，实现 `verify(username, password)` 恒定时间比较；
  - 保持配置错误消息不回显密码。
- `crates/tessera-proxy/src/auth.rs`（新模块）或等价职责：
  - 解析 `Authorization: Basic ...`、Base64 解码与校验；
  - 提供 `authorize(&ProxyConfig, &HeaderMap) -> bool` 与 challenge 响应所需信息。
- `crates/tessera-proxy/src/error.rs`：新增 `unauthorized(challenge: &HeaderValue)` 构造 401 响应。
- `crates/tessera-proxy/src/route.rs`：`ProxyRoute::handle` 第一段执行认证；未通过立即返回 401。
- `crates/tessera-proxy/src/headers.rs`：`build_request_headers` 在 `cfg.basic_auth.is_some()` 时、应用 `headers.request` 规则前移除 `Authorization`。
- 依赖：使用已有 workspace `base64`（用于 Basic 解码），密码恒定时间比较用小型 crate（如 `subtle`）或本地恒定时间实现，不引入重量级密码哈希库。

## 5. 热重载与日志

- `basicAuth` 属于 `ProxyConfig`，随代理表原子替换：
  - 新请求立即使用新用户列表/realm；
  - 旧在途已认证请求继续完成；
  - 重载失败保留旧 `basicAuth`；
  - 移除 `basicAuth` 后新请求不再要求认证。
- 日志不记录 `Authorization` 头、用户名列表、密码或认证失败的具体原因；401 不写 WARN 避免噪声。

## 6. 测试与交付

### 6.1 单元/集成测试

- 配置校验：合法单/多用户、默认 realm、自定义 realm、`app.settings` 冻结配置、未知字段、空 users、空用户名/密码、用户名含 `:`、控制字符/CRLF/NUL、非法 realm、错误不回显密码。
- 认证行为：
  - 多用户任意一个成功认证；错误密码、未知用户、缺失/畸形 Authorization、非 Basic 方案、非法 Base64、非 UTF-8、缺少冒号均返回 401 且带正确 `WWW-Authenticate`、`Cache-Control: no-store`、正文与 Content-Type；
  - 密码包含 `:` 时仍可认证成功；
  - 未认证请求不访问上游、不读取/不消费代理请求体（含超过 `maxBodyBytes` 的请求仍优先 401）、不建立 Upgrade；
  - 认证通过后普通 HTTP 与 WebSocket Upgrade 均正常，`websocket: false` 认证通过后返回 426；
  - 默认剥离转发给上游的 `Authorization`，且 `headers.request.set/add` 可显式覆盖；
  - 未配置 `basicAuth` 时 Authorization 仍正常透传；
  - `security`：日志不包含密码/Authorization；健康检查不受 basicAuth 影响。
- 热重载：凭据变更后新请求使用新凭据、旧凭据失效；非法重载保留旧凭据。
- 全量 `cargo test --workspace` 与 `cargo check --workspace --all-targets` 通过。

### 6.2 文档

- 更新 `README.md` 的 `app.proxy` 示例/说明，补充 `basicAuth` 配置、默认 realm、401 响应、Authorization 默认剥离与安全提示（生产应经 HTTPS/ALB）。
- 不改变版本号、既有配置格式或生产部署；完成测试后提交并合并 `main`。
