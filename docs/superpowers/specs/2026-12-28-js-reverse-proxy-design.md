# JS 注册 Go 直转反向代理设计（v1.10.0）

日期：2026-12-28

## 1. 目标

为站点 JS 增加 `app.proxy(pattern, config)` 纯配置反向代理注册能力：

- 在 `index.js`/模块加载阶段注册，配置为普通 JS 对象（不支持函数/每请求回调）；
- 请求命中代理规则后**直接在 Go 层转发**，不进入 goja、不消耗 JS 运行时超时、不执行任何 JS 代码；
- 提供生产级代理配置能力：多上游负载均衡、健康检查、路径/查询/头/Host 改写、超时、重试、TLS/mTLS、WebSocket/SSE/流式转发、压缩控制、请求体限制与自定义错误响应；
- 代理配置属于站点 runtime 的一部分，随 JS/site.json 热重载原子替换，旧代理健康检查协程停止。

非目标：

- 不提供按请求执行 JS 的中间件/动态上游选择；需要动态逻辑应注册普通 JS 路由；
- 不实现缓存、限流、WAF、访问日志落盘或 DNS 解析器配置；
- 不自动修改上游返回的 HTML/JSON 内容。

## 2. JS 注册 API

```js
app.proxy("/api", {
  match: "prefix",              // "exact" | "prefix" | "regex"，默认 "prefix"
  methods: ["GET", "POST"],     // 可选；缺省匹配所有标准 HTTP 方法
  upstreams: [
    "http://127.0.0.1:9001",
    { url: "http://127.0.0.1:9002/base", weight: 2, backup: false }
  ],
  loadBalancer: "weightedRoundRobin", // roundRobin | weightedRoundRobin | leastConn | random
  healthCheck: {
    enabled: true,
    path: "/health",
    intervalMs: 5000,
    timeoutMs: 1000,
    unhealthyAfter: 3,
    healthyAfter: 2,
    expectedStatus: [200]
  },
  rewrite: {
    stripPrefix: "/api",
    pathRegex: "^/v1/(.*)$",
    replacement: "/$1",
    addPrefix: "",
    query: { set: {}, add: {}, remove: ["debug"] }
  },
  preserveHost: false,
  host: "backend.internal",
  headers: {
    request: { set: {}, add: {}, remove: [] },
    response: { set: {}, add: {}, remove: [] }
  },
  timeouts: { connectMs: 5000, responseMs: 30000, idleMs: 60000 },
  retry: { attempts: 1, methods: ["GET", "HEAD", "OPTIONS"], statuses: [502, 503, 504], backoffMs: 0 },
  tls: {
    insecureSkipVerify: false,
    serverName: "",
    caPem: "",
    clientCertPem: "",
    clientKeyPem: ""
  },
  websocket: true,
  streaming: { flushIntervalMs: -1 },
  compression: { gzip: false },
  maxBodyBytes: 10 * 1024 * 1024,
  errorResponse: { status: 502, body: "Bad Gateway", headers: {} }
});
```

约束：

- `app.proxy` 只能在站点加载阶段调用；运行期调用抛错；`pattern` 必须以 `/` 开头、不含 `?`/`#`/NUL；`match` 为 `exact` 时精确匹配 `r.URL.Path`，`prefix` 时按路径边界匹配（`/api` 匹配 `/api`、`/api/...`，不匹配 `/api2`），`regex` 使用 Go RE2 语法匹配 `r.URL.Path`。
- 同一站点重复注册相同 `pattern` 报错；配置未知字段、非法值、函数/不可序列化值报错并导致站点加载失败（保留旧 runtime）。
- 配置可作为普通对象包含 `app.settings` 中的值（如上游、token、TLS PEM）。
- 路由优先级：先按 `methods` 过滤（缺省全部标准方法 `GET/HEAD/POST/PUT/PATCH/DELETE/OPTIONS`），再按 `exact > 最长 prefix > regex 注册顺序` 选择；代理匹配优先于 JS 路由、静态目录、`app.notFound`；宿主保留的 `/api/healthz` 仍优先于代理。
- 代理请求不创建 goja runtimeOperation，不使用 JS 2 秒/`runtime_timeout` 限制；Go 侧使用独立请求 context 与代理 timeouts；客户端断开时取消上游请求。

## 3. 代理配置语义

### 3.1 上游与负载均衡

- `upstreams` 非空数组；元素可为 URL 字符串或 `{ url, weight?, backup? }`；`url` 必须为 `http://` 或 `https://`（可含基础路径，转发时与改写后的路径拼接）；`weight` 默认 1、正整数；`backup` 默认 false。
- 健康检查启用时优先从健康的主上游选择；全部主上游不健康时使用健康的 backup 上游；没有可用上游时返回 `errorResponse`（默认 502）。未启用健康检查时所有上游视为健康。
- 算法：
  - `roundRobin`：健康上游轮询；
  - `weightedRoundRobin`（默认）：按权重平滑轮询；
  - `leastConn`：选择当前在途请求数最少的健康上游（并列时轮询）；
  - `random`：按权重随机。
- 同一请求重试时优先选择其他健康上游（若存在）。

### 3.2 健康检查

- `healthCheck` 可选；省略或 `enabled=false` 禁用；启用时 `path` 默认 `/`，`intervalMs` 默认 5000（>=100），`timeoutMs` 默认 2000（>=50），`unhealthyAfter` 默认 3，`healthyAfter` 默认 2，`expectedStatus` 默认 200–299（可配置 100–599 状态码数组）。
- 每个上游独立后台探测：向 `upstream URL + path` 发 GET，超时/连接错误/状态不符计失败；连续失败达 `unhealthyAfter` 标记不健康；连续成功达 `healthyAfter` 标记健康；启动时乐观视为健康并立即执行首轮探测。
- 健康检查随 runtime 启动、随 Stop/热重载停止（旧协程退出）；探测日志只记站点/规则/上游/错误摘要，不打印响应体/头/密钥。

### 3.3 路径、查询与请求头改写

- 改写顺序：路径 `stripPrefix`（若配置且边界匹配则删除，剩余为空补 `/`）→ `pathRegex`/`replacement`（Go 正则替换，仅当两者同时配置）→ `addPrefix` → 拼接上游 URL 基础路径；结果必须为合法 URL path。
- 查询参数：`remove` 列表删除；`set` 表覆盖/新增；`add` 表追加（值为字符串或字符串数组）；保留原查询中未操作参数。
- 请求头：按 `headers.request.remove` 删除、`set` 覆盖、`add` 追加；`host` 覆盖上游 `Host`；`preserveHost=true` 时保留客户端 `Host`；自动维护 `X-Forwarded-For`/`X-Forwarded-Proto`/`X-Forwarded-Host`；移除 hop-by-hop 头（`Connection`、`Keep-Alive`、`Proxy-*`、`TE`、`Trailer`、`Transfer-Encoding`、`Upgrade` 按升级协议规则处理）。
- 响应头：按 `headers.response.remove/set/add` 处理；不转发 hop-by-hop 头。
- Header 值支持字符串或字符串数组；名字需为合法 token，CR/LF 拒绝。

### 3.4 超时、重试与请求体

- `timeouts.connectMs` 默认 5000（连接超时）；`responseMs` 默认 30000（等待上游响应头超时）；`idleMs` 默认 60000（空闲连接/流式读空闲超时）；必须为正整数。
- `retry.attempts` 总尝试次数（含首次，1–10，默认 1）；`retry.methods` 默认 `GET/HEAD/OPTIONS`；`retry.statuses` 默认 `[502,503,504]`；`retry.backoffMs` 默认 0（>=0，按线性 `backoffMs * attempt` 等待，遵守请求 context 取消）。
- 仅当方法在 `retry.methods` 且满足 transport/timeout 错误或配置状态码时重试；启用重试时请求体先缓冲（受 `maxBodyBytes` 限制）以便重发；超过 `maxBodyBytes` 返回 413（JSON `{"ok":false,"error":"请求内容过大"}`）；最终失败返回最后一次上游响应或 `errorResponse`。非重试方法/单次尝试不额外持久缓冲请求体。
- `maxBodyBytes` 默认 10 MiB；Content-Length 或读取流超过上限返回 413；Client 断开/上游失败后正确关闭 body/释放连接。

### 3.5 TLS、WebSocket、流式与压缩

- `tls` 应用于所有 https 上游：`insecureSkipVerify` 默认 false；`serverName` 可选 SNI/证书校验名；`caPem` 替换/追加根证书；`clientCertPem`/`clientKeyPem` 必须成对提供用于 mTLS；PEM 在加载时解析校验，非法配置加载失败。
- `websocket` 默认 true：允许 HTTP Upgrade（WebSocket）双向流式转发，升级连接不套用普通 HTTP 响应体缓冲；`false` 时拒绝 Upgrade 请求（426 或 errorResponse）。
- `streaming.flushIntervalMs` 默认 `-1` 表示立即刷新（适合 SSE）；`0` 表示不周期刷新；正数按间隔刷新；响应体流式复制，不在内存中聚合大响应（`maxResponseBytes` 不设限制/不缓冲）。
- `compression.gzip` 默认 false：false 时不为上游主动协商 gzip（删除客户端 `Accept-Encoding`，由站点外层 gzip 中间件处理客户端压缩）；true 时允许透传/协商上游 `gzip` 并保留 `Content-Encoding`，避免外层重复压缩（外层 gzip 中间件识别已编码响应）。

### 3.6 错误与日志

- 无可用上游、transport 错误、响应超时等返回 `errorResponse`（`status` 默认 502，`body` 默认 `"Bad Gateway"`，`headers` 可选覆盖默认 `Content-Type: text/plain; charset=utf-8`）；不再落入 JS notFound/静态 404。
- 日志记录站点、pattern、上游 URL、方法/路径与错误摘要；不记录请求/响应体、Authorization/Cookie、TLS 私钥或完整请求头。

## 4. 运行时集成

- `runtimeInstance` 保存编译后的代理路由表与健康检查管理器；加载阶段 `app.proxy` 生成配置，`loadScript` 成功后启动健康检查，若代理配置校验失败则整个站点加载失败（与现有注册错误语义一致）。
- `siteRuntime.Load` 原子替换 active runtime；旧 runtime `stop()` 取消旧健康检查与在途代理请求（如有），新请求使用新代理表；热重载失败保留旧 runtime 及旧代理。
- `runtimeInstance.ServeHTTP`（Go 方法）在调用任何 goja 路由/静态/notFound 之前执行代理匹配并直接转发；代理路径不获取/不占用 `currentOp`、不参与 JS 事件循环；不改变静态资源安全边界/`/api/healthz` 宿主处理。
- `app.proxy` 在运行期（处理器/定时任务/notFound）调用抛错。

## 5. 测试与交付

- 注册/匹配：exact/prefix（路径边界）/regex、methods 过滤、优先级 exact>最长 prefix>regex 顺序、代理优先于 JS 路由/静态/notFound、`/api/healthz` 仍宿主处理、重复 pattern/非法配置/函数值/非法 URL/header/regex/TLS PEM 加载失败、运行期调用报错。
- 转发：路径 strip/regex/add/upstream base path、query remove/set/add、请求/响应头 set/add/remove、Host/preserveHost、X-Forwarded-*、hop-by-hop 头、状态码/body 透传、无可用上游/超时/错误响应。
- 负载均衡/健康检查：轮询/加权/leastConn/random 选择、主备切换、连续失败/恢复阈值、首轮探测、重试切上游与 backoff、重试缓冲请求体、重启/热重载停止旧健康检查协程。
- 超时/重试/限制：连接/响应头/空闲超时、超时错误、GET/HEAD 重试、POST 默认不重试、配置状态码重试、超过 maxBodyBytes 返回 413。
- 流式/协议：gzip 上传/响应协商与避免双重压缩、SSE 立即/周期刷新、大响应流式不聚合、WebSocket Upgrade 双向转发、TLS 校验失败/自定义 CA/跳过校验/mTLS、跨请求取消。
- 证明直转：上游可用时 JS 路由/notFound/处理器完全不被执行（计数器为 0）；设置极短/阻塞的 JS 操作不影响代理请求；代理请求在 JS 处理器超时下仍按代理自身超时完成。
- 回归与交付：`go test ./... -count=1`、`go vet ./...`、`CGO_ENABLED=0 go build ./...`、`build.ps1 -Version 1.10.0`、本地/线上冒烟与 ECS 部署验证、README 与最终审查。
