# Tessera Rust 重写（阶段 3：反向代理 `app.proxy`）设计

**状态：** 已确认
**日期：** 2026-12-28
**前置设计：** `2026-12-28-rust-rewrite-phase1-core-host-design.md`
**原功能规范：** `2026-12-28-js-reverse-proxy-design.md`

## 1. 背景与目标

阶段 1 已完成 Rust 宿主与双运行时，但 JS 站点的 `app.proxy(pattern, config)` 尚未实现。本阶段在 Rust 单二进制内恢复旧 Go 版本的完整反向代理能力：

- 在 `index.js`/模块加载阶段通过 `app.proxy(pattern, config)` 注册纯配置代理规则；
- 请求命中代理后由宿主直接转发，不进入 JS 引擎、不消耗 JS 运行时超时、不执行 JS 路由/静态/notFound；
- 支持多上游负载均衡、健康检查、路径/查询/Header/Host 改写、超时、重试、TLS/mTLS、WebSocket/SSE/流式转发、压缩协调、请求体限制与自定义错误响应；
- 代理配置属于站点 runtime 的一部分，随 JS/site 热重载原子替换；热重载失败保留旧 runtime 与旧代理；
- 保持与阶段 1/4 相同的约束：单一纯 Rust 二进制、不使用环境变量读取配置或凭据、日志不泄露密钥/请求体/认证头。

### 非目标

- 不提供按请求执行 JS 的代理中间件或动态上游选择；需要动态逻辑应注册普通 JS 路由。
- 不实现缓存、限流、WAF、访问日志落盘、DNS 解析器配置或上游响应内容改写。
- 仅为 JS 站点提供 `app.proxy`；Wasm 站点不提供此 API。
- 不新增 `site.toml` 配置项，不修改现有配置格式。

## 2. 架构与模块边界

新增独立 workspace crate `tessera-proxy`，提供编译后的代理路由表与转发引擎；宿主只负责在正确的时点调用它。

```text
crates/tessera-proxy/src/
├── lib.rs        # 公共入口：ProxyTable、ProxyTableBuilder、ProxyRoute、ProxyError
├── config.rs     # JSON 配置解析、默认值、严格校验、编译静态配置
├── table.rs      # 路由表、路径解码/安全校验、匹配优先级
├── balance.rs    # 上游状态、主备选择、四种负载均衡、inflight 计数
├── health.rs     # 健康检查后台任务、阈值状态机、启停
├── forward.rs    # 请求重写、Header/查询规则、转发、超时、重试、请求体限制
├── upgrade.rs    # Upgrade 检测、上游 HTTP/1.1 直连握手、双向隧道
├── tls.rs        # rustls 客户端配置、CA/SNI/mTLS/insecure 校验器
└── error.rs      # errorResponse 构造、错误摘要与脱敏日志
```

依赖方向：

- `tessera-proxy` 依赖 Hyper 1、hyper-util、hyper-rustls、rustls（ring provider）、rustls-pemfile、regex、url、rand、tokio、axum（仅复用 `Body`/`Response` 类型）、http、bytes、http-body-util、serde_json、tracing、thiserror 等纯 Rust crate。
- **不引入 reqwest**：普通请求使用 hyper-util legacy 连接池（HTTPS 上游通过 ALPN 支持 HTTP/1.1 与 HTTP/2），Upgrade 使用独立 HTTP/1.1 直连握手与 Hyper upgrade 隧道。
- `tessera-runtime` 依赖 `tessera-proxy` 以扩展 `SiteRuntime` 契约。
- `tessera-js` 依赖 `tessera-proxy`，在加载阶段将 `app.proxy` 配置编译为 `ProxyTable`。
- `tessera-host` 依赖 `tessera-proxy`，在读取请求体/调用 JS 之前执行代理匹配与转发。

### 2.1 `SiteRuntime` 扩展

```rust
pub trait SiteRuntime: Send + Sync {
    async fn handle(&self, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError>;
    fn shutdown(&self);

    fn proxy_table(&self) -> Option<Arc<ProxyTable>> {
        None
    }
    fn start_background(&self, _handle: &tokio::runtime::Handle) {}
    fn stop_background(&self) {}
}
```

- `tessera-js` 的 `JsHandle` 覆盖 `proxy_table()` 返回加载阶段构建的 `Arc<ProxyTable>`。
- Wasm 运行时沿用默认空实现。
- `start_background` 幂等启动健康检查；`stop_background` 幂等停止健康检查，不取消在途代理请求。

### 2.2 `tessera-proxy` 公共接口

```rust
pub struct ProxyTableBuilder { /* site_id, routes, patterns */ }

impl ProxyTableBuilder {
    pub fn new(site_id: impl Into<String>) -> Self;
    pub fn register(
        &mut self,
        pattern: &str,
        config: serde_json::Value,
    ) -> Result<(), ProxyError>;
    pub fn finish(self) -> Arc<ProxyTable>;
}

impl ProxyTable {
    /// 使用已百分号解码/安全校验后的路径匹配；命中返回可跨 await 持有的路由。
    pub fn match_request(
        &self,
        method: &http::Method,
        raw_path: &str,
    ) -> Option<Arc<ProxyRoute>>;

    pub fn start_health(&self, handle: &tokio::runtime::Handle);
    pub fn stop_health(&self);
}

impl ProxyRoute {
    pub async fn handle(
        self: Arc<Self>,
        req: axum::extract::Request,
        peer_ip: Option<std::net::IpAddr>,
    ) -> axum::response::Response;
}
```

- `ProxyTableBuilder::register` 完成全部配置校验与静态编译（URL、正则、Header、TLS PEM、TLS 客户端配置等），重复 pattern 直接报错。
- 路由 `Arc` 跨请求持有；代理响应的流式 body 持有 `Arc<ProxyRoute>` 与上游 inflight 守卫，确保旧路由资源在旧请求结束后才释放。

## 3. 宿主集成

### 3.1 请求处理顺序

宿主处理顺序调整为：

1. 请求 ID/基础中间件；
2. `/api/healthz` 保留处理；
3. HTTP→HTTPS 重定向；
4. 未知 Host 触发重扫并解析站点；
5. 站点已关闭/无可用 runtime 的错误处理；
6. **代理匹配**（若 runtime 提供 `ProxyTable` 且命中）：直接交给 `ProxyRoute::handle`，不再读取 JS 1 MiB 请求体、不调用 `SiteRuntime::handle`；
7. 原有 JS/Wasm 请求体读取与 runtime 处理。

- 代理匹配在 `uri.path()`（原始编码路径）上进行，由 `tessera-proxy` 负责解码与安全校验；含非法编码、反斜杠、NUL 或 `..` 路径段时返回不匹配，按原有流程继续处理（不泄露到 JS/静态，但也不转发到上游）。
- 代理请求不受 JS `runtime_timeout`、JS 请求体 1 MiB 限制、JS 响应体 16 MiB 限制约束；使用代理自身超时与 `maxBodyBytes`。
- 响应仍经过宿主外层中间件：`CompressionLayer` 负责 gzip 协商；`request_middleware` 补充安全响应头与 `X-Request-ID`。
- 代理返回的 101 Upgrade 响应由 Hyper upgrade 机制完成连接升级，外层中间件不得缓冲其响应体。

### 3.2 客户端 IP 与 `X-Forwarded-*`

- `Host::serve` 改为使用 `into_make_service_with_connect_info::<SocketAddr>()` 暴露对端地址；`Host::router()` 供测试通过 `oneshot` 使用时允许没有 `ConnectInfo`。
- 代理请求上下文携带可选 peer IP：存在时追加到已有 `X-Forwarded-For`；不存在时仅保留已有头。
- `X-Forwarded-Proto`：取已有请求头首 token；无则 `http`。
- `X-Forwarded-Host`：保留客户端原始 `Host`（含端口）；不存在时使用 URI authority。

### 3.3 生命周期与热重载

- `SiteRegistry` 保存 Tokio runtime `Handle`（`build_host` 在 Tokio 上下文中时立即捕获；`Host::serve` 启动时确保已附加）。创建/重载 runtime 成功后调用 `start_background(&handle)`；加载失败不启动。
- **热重载成功**：
  - 原子替换站点 runtime，新请求立即使用新 `ProxyTable`；
  - 旧 runtime 立即 `stop_background()`，取消并停止旧健康检查任务；
  - 旧在途代理请求（含 SSE/WebSocket）继续持有旧 `Arc<ProxyRoute>` 并优雅完成；
  - 旧 runtime 仍在最后一个旧请求/引用释放后停止 worker/timer 并释放资源。
- **热重载失败**：保留旧 runtime、旧代理表与旧健康检查；失败指纹日志语义沿用现有 registry。
- **站点移除/宿主关闭**：立即停止健康检查；宿主 `serve` 在现有 5 秒 drain 窗口内等待在途请求完成，超时强制退出。

## 4. JS 注册 API 与配置校验

```js
app.proxy("/api", {
  match: "prefix",              // exact | prefix | regex，默认 prefix
  methods: ["GET", "POST"],     // 可选；缺省匹配所有标准方法
  upstreams: [
    "http://127.0.0.1:9001",
    { url: "http://127.0.0.1:9002/base", weight: 2, backup: false }
  ],
  loadBalancer: "weightedRoundRobin",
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

### 4.1 JS 层与原生注册

- `app.proxy` 仅在加载阶段（`Phase::Loading`）可调用；运行期（请求处理器、定时任务、notFound）调用抛错，错误信息包含“加载阶段”。
- `pattern` 必须为字符串；配置必须为普通对象（非 null/数组）。
- Boa 原生函数递归转换配置值为纯 JSON 数据：
  - 允许 `null`、布尔、字符串、有限数字、数组、普通对象；
  - 拒绝函数、symbol、bigint、undefined、非有限数字；
  - 深度超过 64 或节点超过 10000、循环引用均报错；
  - 支持 `app.settings` 深度冻结对象（只读读取，不修改）；
  - 保留未知字段，由 `tessera-proxy` 严格校验并报错。
- 每次注册立即调用 `ProxyTableBuilder::register` 完成校验与静态编译；失败经 JS 异常返回，使站点加载/重载失败。
- 同一站点重复注册相同 `pattern` 报错（即使 `match` 不同）。
- 配置校验错误不得回显 TLS 私钥/PEM 明文；TLS 相关错误只使用通用摘要。

### 4.2 配置字段与约束

- `pattern`：去首尾空白后必须以 `/` 开头，不含 `?`、`#`、NUL。
- `match`：`exact | prefix | regex`，默认 `prefix`；`regex` 在加载时编译，无效正则加载失败。
- `methods`：非空数组；元素去空白转大写，仅允许标准方法 `GET/HEAD/POST/PUT/PATCH/DELETE/OPTIONS`，不得重复。
- `upstreams`：必需非空数组；元素为 URL 字符串或 `{url, weight?, backup?}`；`url` 仅允许 `http://`/`https://`，必须有 host，不允许用户信息、查询串或锚点；可带基础路径；`weight` 正整数默认 1；`backup` 布尔默认 false。
- `loadBalancer`：`roundRobin | weightedRoundRobin | leastConn | random`，默认 `weightedRoundRobin`。
- `healthCheck`：可选对象；提供对象时 `enabled` 默认为 true，显式 false 禁用。启用时：
  - `path` 默认 `/`，必须以 `/` 开头；
  - `intervalMs` 默认 5000，>= 100；
  - `timeoutMs` 默认 2000，>= 50；
  - `unhealthyAfter` 默认 3，>= 1；
  - `healthyAfter` 默认 2，>= 1；
  - `expectedStatus` 缺省表示 200–299，若提供必须为非空整数数组，每项 100–599。
  - 所有毫秒数不得超出平台可表示的 Duration 上限。
- `rewrite`：可选对象；允许 `stripPrefix`（若提供必须 `/` 开头）、`addPrefix`（空串或 `/` 开头）、`pathRegex`/`replacement`（必须同时提供且同时合法）、`query`（仅 `set/add/remove`；`set/add` 值为字符串或字符串数组；参数名非空且不含 CR/LF）。
- `preserveHost`: 布尔默认 false；`host`: 字符串，不含 CR/LF。
- `headers`：仅 `request`/`response`，各仅 `set/add/remove`；Header 名必须为合法 token；`set/add` 值字符串或字符串数组；值不得包含 CR/LF；`set/add` 禁止 hop-by-hop Header（`remove` 允许）。
- `timeouts`：`connectMs`、`responseMs`、`idleMs` 均为正整数，默认 5000/30000/60000。
- `retry`：
  - `attempts` 1–10，默认 1（总尝试次数，含首次）；
  - `methods` 默认 `GET/HEAD/OPTIONS`，元素须为标准方法（空数组合法，表示不重试）；
  - `statuses` 默认 `[502, 503, 504]`，元素须为 100–599 整数（可为空）；
  - `backoffMs` 非负整数默认 0，上限为最大毫秒数 / 10。
- `tls`：仅 `insecureSkipVerify`（默认 false）、`serverName`、`caPem`、`clientCertPem`、`clientKeyPem`。
  - `clientCertPem` 与 `clientKeyPem` 必须同时提供或同时为空；
  - `caPem` 若非空必须能解析出至少一个证书；
  - 客户端证书链/私钥必须可解析且匹配；
  - `serverName` 非空时须能解析为合法的 DNS 名或 IP 地址；
  - PEM 在加载时解析校验，失败导致加载失败。
- `websocket`：布尔默认 true。
- `streaming.flushIntervalMs`：整数 >= -1，默认 -1；正数不得超过最大毫秒数。
- `compression.gzip`：布尔默认 false。
- `maxBodyBytes`：正整数，默认 `10 * 1024 * 1024`。
- `errorResponse`：对象；`status` 默认 502 且范围 400–599；`body` 默认 `"Bad Gateway"`；`headers` 值为字符串或字符串数组，校验合法 Header 名/值（不允许 CR/LF）且禁止 hop-by-hop Header。未显式提供 `Content-Type` 时默认 `text/plain; charset=utf-8`。
- 所有对象均严格拒绝未知字段；类型不匹配（包括本应字符串/数字/布尔却为 null）均报错。

## 5. 匹配、路径与查询改写

### 5.1 路径解码与安全

- 请求路径为空时视为 `/`。
- 匹配前先对原始 `uri.path()` 做严格百分号解码为 UTF-8；非法百分号编码、非 UTF-8、包含 `\` 或 NUL、或任一解码后路径段为 `..` 时，跳过代理匹配（返回不匹配）。
- 匹配使用解码后的路径，重写后再编码成合法 URI 路径，行为对齐旧 Go `URL.Path` 语义。
- 保留原始查询串，按规则处理后在构造上游 URI 时正确编码。

### 5.2 匹配优先级

- 先按方法过滤：`methods` 提供时仅匹配其中方法；缺省时仅匹配标准方法；不自动做 GET→HEAD 回退。
- 路径匹配规则：
  - `exact`：完全等于 `pattern`；
  - `prefix`：`pattern == "/"` 匹配所有路径；以 `/` 结尾的按字符串前缀匹配；否则匹配 `path == pattern` 或 `path.starts_with(pattern + "/")`（按路径边界，`/api` 不匹配 `/api2`）；
  - `regex`：正则匹配解码后路径。
- 选择顺序：`exact` 优先；其次最长 `prefix`；最后按注册顺序第一个匹配的 `regex`。
- 代理匹配优先于 JS 路由、静态目录、`app.notFound`；宿主 `/api/healthz` 与 HTTPS 重定向仍先于代理。

### 5.3 路径与查询改写顺序

- 路径改写依次执行：
  1. `stripPrefix`：空或 `/` 不变；若配置前缀且与路径按边界匹配（前缀以 `/` 结尾时按前缀匹配，否则匹配相等或 `prefix + "/"`），删除前缀；删除后为空补 `/`；删除后不以 `/` 开头时补 `/`（如旧前缀末尾行为）；
  2. `pathRegex` + `replacement`：对当前路径做正则替换（同时配置时）；
  3. `addPrefix`：非空时与当前路径拼接；
  4. 拼接所选上游 URL 的基础路径；
  5. 保证结果以 `/` 开头，重新编码为上游 URI 路径。
- 查询改写顺序：`remove` 删除指定参数；`set` 覆盖/新增（删除原值后按数组顺序加入）；`add` 追加；保留原查询中未操作参数。
- 查询参数值支持字符串或字符串数组；序列化时保持 Go `url.Values` 等价的参数语义。

## 6. 请求/响应 Header 与 Host

- 请求 Header 处理顺序：
  1. 移除 hop-by-hop 头：`Connection`、`Keep-Alive`、`Proxy-*`、`TE`、`Trailer`、`Transfer-Encoding`、`Upgrade`，以及 `Connection` 头中列出的 Header 名；Upgrade 请求单独保留升级所需的最小头（`Connection: Upgrade` 与 `Upgrade`）；
  2. 自动更新 `X-Forwarded-For`、`X-Forwarded-Proto`、`X-Forwarded-Host`；
  3. 应用 `headers.request.remove` → `set` → `add`（保留多值）；
  4. 设置上游 `Host`：`preserveHost=true` 用客户端原始 Host；否则 `host` 非空用其值；否则使用上游 `host[:port]`。Header 规则中的 `Host` 不覆盖此专用逻辑；
  5. 若 `compression.gzip=false` 删除 `Accept-Encoding`；true 时透传原值。
- 响应 Header 处理：
  1. 移除 hop-by-hop 头与 `Proxy-*`、`Connection` 列出的头；
  2. 应用 `headers.response.remove` → `set` → `add`（保留多值）；
  3. 保持上游 `Content-Length`/`Content-Encoding` 等头，除非被显式规则改写。
- Header 名为大小写不敏感；规则值是字符串或字符串数组，按顺序写入。
- 响应状态码与响应体透传；不自动修改 HTML/JSON 内容。

## 7. 上游、负载均衡与健康检查

### 7.1 上游状态

- 每个上游保存：解析后的 URL/基础路径、权重、backup 标记、健康状态（初始 true）、连续失败/成功计数、在途请求计数。
- 选择时先过滤已尝试上游与不健康上游：
  - 有健康主上游时只在主上游中选择；
  - 全部主上游不可用时在健康 backup 中选择；
  - 都没有则返回无可用上游错误；
  - 若重试时所有上游因已尝试被排除，则清空排除集合重新选择（允许复用上游）。
- 选择后立即递增 inflight；响应 body 完成/被丢弃、错误、Upgrade 隧道结束或任务失败时通过 RAII 守卫递减。

### 7.2 负载均衡算法

- `roundRobin`：候选健康上游按列表顺序轮询。
- `weightedRoundRobin`（默认）：对候选集合执行平滑加权轮询：每个候选当前权重 += 自身权重，选最大者，再减去总权重；非候选上游的当前权重保留。
- `leastConn`：选择 inflight 最少的健康候选；并列时从轮询起点顺序选择。
- `random`：按权重随机选择候选。
- 并发安全：轮询计数用原子/短锁；加权状态用互斥锁；随机源需可跨线程使用。

### 7.3 健康检查

- 启用时每个上游独立后台任务；启动后立即执行首轮探测，之后每隔 `intervalMs` 探测一次。
- 探测请求：GET `upstream URL 基础路径 + healthCheck.path`（无查询串），使用该路由的 TLS 配置与连接超时；不跟随重定向；每次探测受 `timeoutMs` 总超时约束；读取并丢弃最多 4 KiB 响应体后关闭。
- 判定：预期状态匹配，且读取无错误，视为成功；否则失败（连接错误、超时、状态不符）。
- 状态机：
  - 成功：失败计数清零，成功计数 +1；达到 `healthyAfter` 且原不健康则标记健康并记录 INFO；
  - 失败：成功计数清零，失败计数 +1；达到 `unhealthyAfter` 且原健康则标记不健康并记录 WARN；
  - 初始乐观视为健康，探测阈值计数从 0 开始。
- 日志仅含 site、pattern、上游 URL、健康/失败摘要，不含响应体/Header/密钥。
- 启停：`ProxyTable::start_health` 幂等；`stop_health` 取消并终止所有探测任务（可用 `CancellationToken` + `JoinHandle::abort`）；旧路由在热重载替换后停止，新路由独立启动。

## 8. 超时、重试与请求体限制

### 8.1 超时

- `connectMs`：TCP 连接建立 + TLS 握手超时；应用到普通连接池 connector 与 Upgrade 直连。
- `responseMs`：从派发请求（含请求体发送）到收到上游响应头的总等待超时；超时按传输错误处理并可参与重试。
- `idleMs`：
  - 连接池空闲连接超时；
  - 普通响应体逐帧读取空闲超时：两帧之间等待超过 `idleMs` 则终止 body 流并取消上游连接；
  - 不适用于 Upgrade 隧道（避免断开空闲 WebSocket/长连接）。
- 客户端断开/请求 future 被丢弃时必须取消上游请求：普通连接池的请求 future/响应 body 随 drop 释放；Upgrade 隧道任务任一方向结束即关闭两侧连接。
- 正常返回 `errorResponse` 的失败日志仅在非客户端主动取消时记录 WARN。

### 8.2 重试

- 实际尝试次数：`attempts = min(配置 attempts, 1 若方法不在 retry.methods)`。
- 是否缓冲请求体：`retry.attempts > 1` 且方法在 `retry.methods` 且存在请求体时，先读取完整请求体到内存（上限 `maxBodyBytes`，超过返回 413）；后续每次尝试使用缓冲副本；非重试场景流式转发、不持久缓冲。
- 重试条件：
  - 传输错误、连接超时、响应头超时（非 413/非客户端取消）；
  - 响应状态码属于 `retry.statuses` 且非 101 Switching Protocols；
  - 尚有剩余尝试次数；客户端未取消。
- 每次重试前等待线性退避 `backoffMs * attempt`（第 1 次重试等待 `backoffMs * 1`），等待期间响应客户端取消。
- 可重试状态响应在重试前丢弃响应体并释放 inflight/连接；最终尝试的状态响应原样返回（即使属于 retry.statuses）。
- 最终传输失败：若有可用上游则返回 `errorResponse`，并记录最后一次错误摘要；无可用上游返回 `errorResponse`（日志不记上游 URL 或记空）。

### 8.3 请求体限制与 413

- `Content-Length > maxBodyBytes` 时在发往上游前立即返回 413 JSON：
  `{"ok":false,"error":"请求内容过大"}`，`Content-Type: application/json; charset=utf-8`。
- 非缓冲流式请求体包装为限长流：读取超过 `maxBodyBytes` 时产生特定 TooLarge 错误；转发层捕获并映射为上述 413（即使上游尚未返回响应）；客户端断开/上游失败时正确结束 body。
- 重试缓冲请求体读取失败：若非 TooLarge，返回 400 JSON（`"请求内容读取失败"`）或等价错误；超过上限返回 413。
- 响应体没有代理层大小限制，始终流式输出，不整体收集到内存。

## 9. TLS / mTLS

- 使用 `rustls` 0.23 + ring provider；默认根证书使用 webpki roots（与现有 reqwest 配置一致）。
- 每个代理路由构建独立 TLS 客户端配置：
  - 默认校验证书链与主机名；
  - `caPem` 非空：仅使用提供的证书作为该路由根证书集合（对齐旧实现一致语义）；无有效证书报错；
  - `insecureSkipVerify=true`：自定义 `ServerCertVerifier` 跳过链/主机名校验，但仍完成 TLS 握手签名验证；
  - `serverName` 非空：作为 SNI 与证书校验名覆盖上游 URL 主机名；
  - `clientCertPem` + `clientKeyPem`：配置 mTLS 客户端证书链与私钥。
- 普通连接池 TLS 配置启用 ALPN `h2` + `http/1.1`，由 hyper-util 按协商结果选择 HTTP/2 或 HTTP/1.1（明文 http 走 HTTP/1.1）。
- Upgrade 直连单独使用仅 `http/1.1` ALPN 的 TLS 配置；TLS 握手错误摘要不得包含私钥/PEM。
- 所有 TLS 配置/敏感字段的 `Debug` 输出脱敏（`<redacted>`）。

## 10. WebSocket / Upgrade、流式与压缩

### 10.1 Upgrade 转发

- 判定 Upgrade 请求：请求含非空 `Upgrade` 头（按旧语义）。若路由 `websocket=false`，直接返回 426（正文可含 `Upgrade Not Supported`）。
- 允许时：
  - 先像普通请求一样做路径/查询/Header/Host 重写与上游选择，但使用该路由的 HTTP/1.1 直连握手（TCP/TLS 连接，不占用普通连接池，不套用 HTTP/2）；
  - 上游响应 101 时：将上游 101 的状态与 Header（经响应头规则/hop-by-hop 处理后）返回给客户端，取出客户端 `hyper::upgrade::on` 与上游 `hyper::upgrade::on`，spawn 任务等待两侧升级完成并 `copy_bidirectional` 双向透传；保留 `Connection: Upgrade`/`Upgrade` 头；
  - 隧道结束/任一方向出错/任务取消时关闭两侧并释放 inflight 守卫；升级失败（如 101 后握手失败）关闭上游连接并释放守卫，必要时返回 `errorResponse`；
  - 上游非 101 响应按普通响应体流式返回；
  - 重定向状态不受自动跟随影响。
- 101 响应不经过 gzip 压缩或普通响应体缓冲；客户端断开时隧道任务终止并关闭上游。

### 10.2 响应流式与 flush

- 普通响应将上游 `Incoming` 转为 Axum 流式 body 输出；不聚合大响应；`streaming.flushIntervalMs` 语义：
  - `-1`（默认）：每个上游数据帧立即向下游 flush；
  - `>0`：按该毫秒间隔合并/刷新数据（正数实现可用定时器+缓冲，缓冲需在有界后尽快 flush，不整体聚合）；
  - `0`：不启动额外周期定时器，数据帧到达即透传（不自行缓冲聚合）。
- 响应体逐帧读取应用 `idleMs` 超时；超时后终止 body 流并取消上游。

### 10.3 压缩协调

- 宿主外层已有 `CompressionLayer::new().gzip(true)`，顺序为请求中间件 → compression → fallback handler。
- 代理 `compression.gzip=false`：发往上游前删除 `Accept-Encoding`，上游返回未压缩内容，由宿主外层按客户端 `Accept-Encoding` 压缩；若响应本身带 `Content-Encoding`（例如上游仍返回编码内容或规则手动设置），外层不得二次压缩。
- `compression.gzip=true`：透传客户端 `Accept-Encoding`（如 `gzip`），保留上游 `Content-Encoding` 与压缩体，外层识别已编码跳过二次压缩；若上游未压缩，外层仍可压缩。
- 代理不得自行添加 `Accept-Encoding`；Hyper client 默认不注入该头。
- gzip 压缩下的流式响应（如 SSE/分块）外层压缩不得整体缓冲首块（避免首块延迟）。

## 11. 错误响应与日志

- 代理错误统一生成 `errorResponse`：
  - 默认状态 502，正文 `Bad Gateway`，默认 `Content-Type: text/plain; charset=utf-8`；
  - 可配置状态码 400–599、正文、额外 Header（已校验不含 hop-by-hop/CRLF）；
  - 若配置 Header 含 `Content-Type` 则覆盖默认；不设置 `Content-Length` 由框架生成或保留配置。
- 无可用上游、普通传输错误、响应头超时最终失败、Upgrade 不支持（426 特例）、请求体超限（413 JSON）、重试耗尽返回最后响应等行为按章节 8/10 执行。
- 客户端主动断开且宿主要求取消时不写响应、不记 WARN 噪音日志。
- 日志字段固定为：站点 id、pattern、上游 URL（不含用户信息，配置禁止 query/fragment）、请求方法、请求路径（不含 query 串）、错误摘要（超时/上游请求失败等），绝不记录请求/响应体、Authorization/Cookie、查询参数值、完整 Header、TLS 私钥或 PEM。
- 配置错误消息可包含字段路径和原因，但不能包含敏感值；TLS 错误仅通用描述。

## 12. 测试与交付

### 12.1 `tessera-proxy` 测试

- 配置：默认值、字段类型/未知字段/范围校验表、重复 pattern（由 JS/Builder 层测）、非法 URL/正则/Header/查询/TLS PEM/mTLS 配对、Debug 脱敏。
- 匹配：exact/prefix（边界）/regex、methods、优先级、解码路径、非法路径（`..`、`%2e%2e`、反斜杠、NUL）不转发。
- 转发：路径 strip/regex/add/上游基础路径、查询 remove/set/add、请求/响应 Header remove/set/add、Host/preserveHost、X-Forwarded-*、hop-by-hop 头移除、状态码/body 透传、多值 Header。
- 负载均衡/健康检查：四种算法、主备切换、无可用上游、连续失败/恢复阈值、首轮探测、预期状态码、启停。
- 超时/重试/限制：连接/响应头/空闲超时、传输错误/状态码重试、POST 默认不重试、重试请求体重放、退避、重试耗尽返回最后响应、Content-Length 与流式超限 413、客户端取消传播上游。
- TLS/协议：自签默认拒绝、`insecureSkipVerify`、自定义 CA、`serverName` 不匹配失败、mTLS、gzip false/true 协调与避免双重压缩、SSE 立即/周期 flush、大响应流式、WebSocket/Upgrade 双向透传与禁用 426。
- 日志：错误日志包含站点/pattern/路径，不包含查询串、Authorization/Cookie、请求体等敏感内容。

### 12.2 `tessera-host` 端到端测试

- 代理优先于 JS 路由、静态文件、`app.notFound`；`/api/healthz` 仍由宿主返回；HTTP→HTTPS 重定向仍优先。
- 直转证明：上游可用时 JS 路由/notFound 计数器保持 0；JS 处理器耗时/阻塞/超时不拖累代理请求；代理不受 JS 1 MiB 请求体/16 MiB 响应体限制。
- `app.proxy` 仅加载阶段可调用、重复 pattern 报错、非法配置（含函数值、循环对象、PEM 错误）加载失败并保留旧 runtime（热重载场景）。
- 热重载：新规则立即生效；旧健康检查停止；旧在途请求/流式连接优雅完成；失败重载保留旧代理；客户端断开取消上游。
- 客户端 IP：经 `Host::serve` 真实连接时 `X-Forwarded-For` 追加对端 IP；`Host::router()` 无 ConnectInfo 时行为稳定。
- 既有全量测试不回归。

### 12.3 文档与交付

- 更新根 `README.md`：补充 `app.proxy` 用法/配置语义/默认值/热重载/限制/安全说明；移除“当前阶段尚未实现反向代理”等过时描述。
- 保持现有 CLI、`config.toml`、`site.toml` 格式不变；不新增环境变量配置；版本号不因本阶段单独变更。
- 验收命令：`cargo test --workspace` 全量通过；审查 `cargo check --workspace` 无警告；可选 `cargo clippy --workspace --all-targets` 无新增告警。
- 本阶段不自动部署到生产；生产切换留待后续阶段安排。
