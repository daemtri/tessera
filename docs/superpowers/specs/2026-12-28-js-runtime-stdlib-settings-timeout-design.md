# JS 运行时工具库、站点设置与可配超时设计（v1.10.0）

日期：2026-12-28

## 1. 目标

在保持 CommonJS 模块体系、不引入 Node/esbuild 的前提下，为站点 JS 增加：

1. `site.toml` 的 `[site.settings]` 自定义配置，通过 `app.settings` 只读传给 JS；
2. `site.toml` 的 `[site] runtime_timeout` 可配站点处理器/定时任务总超时（默认 2 秒）；
3. 内置 CommonJS 模块 `http`、`hash`、`crypto`、`jwt`、`url`，用于外部接口请求、签名、加密与 JWT；
4. 外部 HTTP 请求与现有 async/DB 操作共享操作上下文、超时与取消语义，保证 Stop/热重载安全。

## 2. 站点配置扩展

```toml
[site]
runtime_timeout = "10s"     # 可选；正时长，默认 2s（允许 10ms–10m）

[site.settings]
apiBase = "https://api.example.com"
apiKey = "runtime-configurable-key"
nested = { timeoutMs = 3000 }
list = ["a", "b"]
```

规则：

- `[site]` 允许字段增加 `runtime_timeout`；解析 Go duration（如 `500ms`、`2s`、`1m`），范围 `10ms`–`10m`；省略默认 2 秒；非法值生成器报错。
- `[site.settings]` 为任意嵌套 TOML 表（字符串、整数/浮点、布尔、数组、子表）；生成器转为 JSON 兼容值写入 `site.json` 的 `settings` 字段，并在 `site.json` 不包含任何自动环境变量展开（配置值原样传递）。
- 运行时把 `settings` 深度冻结后暴露为 `app.settings`（加载阶段、处理器、notFound、定时任务均可读）；写入/修改被忽略或抛错（严格模式下抛错）；不暴露 `process.env` 或完整环境变量。
- `site.json` 增加可选 `runtime_timeout_ms` 与 `settings`；运行时 registry 重扫/watcher 在 `runtime_timeout_ms` 或 `settings` 变化时重建站点 runtime；启动加载与热重载均使用新值。

## 3. 内置 CommonJS 模块

`require` 解析规则：

- 允许 bare 内置名：`"http"`、`"hash"`、`"crypto"`、`"jwt"`、`"url"`；优先于相对路径校验；每个 runtime 内缓存（同一次加载中 `require("http") === require("http")`）。
- 其他 bare 名称仍报错；相对 `./`/`../` 模块加载语义、扩展名补全、目录 `index.js`、文件越界/符号链接防护与缓存保持不变。
- 内置模块只读，不提供 `fs`/`process`/`child_process`/原始 TCP/UDP socket/环境变量枚举。
- 同步工具 `hash`/`crypto`/`jwt`/`url` 在加载阶段与处理器/定时任务中均可用；`http` 的请求方法只能在处理器、notFound 或定时任务中调用（需要当前操作上下文），加载阶段调用抛错。

### 3.1 `http`

Promise 异步客户端，绑定当前处理器/定时任务的操作 context：

```js
const http = require("http");
const res = await http.request("https://api.example.com/v1/items", {
  method: "POST",
  headers: { "X-API-Key": app.settings.apiKey },
  query: { page: 1, q: "a b" },
  body: { name: "demo" },        // 对象/数组自动 JSON 序列化并设置 Content-Type
  timeoutMs: 5000,               // 可选；不超过剩余操作超时
  followRedirects: true,         // 默认 true
  maxRedirects: 5,               // 默认 5
  maxRequestBytes: 4 * 1024 * 1024,
  maxResponseBytes: 4 * 1024 * 1024,
  decompress: true,              // 默认 true（gzip）
  responseEncoding: "utf8",      // "utf8"（默认）| "base64"
  tls: { insecureSkipVerify: false, serverName: "", caPem: "", clientCertPem: "", clientKeyPem: "" }
});
// res: { status, ok, url, headers, body, bytes }
```

- 提供 `http.request(url, options)` 及便捷方法 `http.get/head/post/put/patch/delete(url, options)`（`options` 同上；`post/put/patch/delete` 可在 options 中提供 `body`）；`url` 只接受 `http://`/`https://`。
- 返回 Promise resolve 响应对象：`status`（数字）、`ok`（2xx）、`url`（最终 URL）、`headers`（小写键、重复值以 `, ` 连接）、`body`（字符串，按 `responseEncoding` 解码）、`bytes`（解码前字节数）。
- `headers`/`query` 中 undefined/null 值忽略；`body` 为 string 时原样发送，为对象/数组时 JSON 序列化并仅在未显式设置 `Content-Type` 时补 `application/json`；非 2xx 不 reject（由 JS 根据 `status` 判断），仅网络错误、超时、超过大小限制、重定向上限、TLS/协议错误、取消等 reject 为 JS `Error`。
- 重定向：301/302/303 将非 HEAD 转为 GET 并清空 body；307/308 保持方法与 body；跨 origin 重定向删除 `Authorization`/`Cookie` 请求头；超过 `maxRedirects` 报错。
- 超时/取消：`timeoutMs` 可设更短，但不能超过剩余操作超时；整个请求（含重定向与读取响应）绑定操作 `context.Context`；处理器超时、Stop、热重载或定时任务取消时中止请求并忽略迟到响应；`deadline` 优先于 `timeoutMs`。
- 限制：请求体、响应体分别受 `maxRequestBytes`/`maxResponseBytes`（默认 4 MiB，必须为正整数）限制；超过则 reject；响应解压后同样计入限制；只允许 http/https；默认校验 TLS 证书，可用 `tls` 选项覆盖（PEM 字符串可来自 `app.settings`）。
- 日志只记录站点/路由与安全错误摘要，不记录 request/response body、Authorization/Cookie 或密钥；`http` 请求不阻塞其他站点请求/同一站点事件循环。

### 3.2 `hash`

- 算法（大小写不敏感）：`md5`、`sha1`、`sha256`、`sha384`、`sha512`。
- 编码：`utf8`（默认）、`hex`、`base64`、`base64url`。
- API：
  - `hash.createHash(algorithm)` 返回 `{ update(data, inputEncoding?), digest(outputEncoding?) }`；`digest` 默认输出 `hex`，只允许调用一次。
  - `hash.createHmac(algorithm, key, keyEncoding?)` 返回 `{ update(data, inputEncoding?), digest(outputEncoding?) }`。
  - 便捷函数：`hash.md5(data, outputEncoding?)`、`sha1`、`sha256`、`sha384`、`sha512`；`hash.hmac(algorithm, key, data, options?)`（`options: {keyEncoding, dataEncoding, outputEncoding}`）。

### 3.3 `crypto`

- 随机/编码：`randomBytes(length, encoding?)`（默认 `hex`）、`randomUUID()`、`timingSafeEqual(a, b, encoding?)`（字符串比较，长度不同返回 false）、`base64Encode/base64Decode/base64urlEncode/base64urlDecode/hexEncode/hexDecode`（可选输入/输出编码，默认 utf8/hex 规则明确）。
- AES-CBC（PKCS#7 padding）：
  - `aesCbcEncrypt({ key, iv, data, keyEncoding, ivEncoding, dataEncoding, outputEncoding, padding })`，默认 `utf8` 输入、`base64` 输出、padding=true；
  - `aesCbcDecrypt({ key, iv, data, ... })` 返回解密后的字符串；密钥/IV 长度非法、padding 错误 reject/throw。
- AES-GCM：
  - `aesGcmEncrypt({ key, data, aad, keyEncoding, dataEncoding, aadEncoding, nonceLength, outputEncoding })` 返回 `{ nonce, ciphertext, tag }`（编码后可安全传输）；
  - `aesGcmDecrypt({ key, nonce, ciphertext, tag, aad, ... })` 校验 tag 失败抛错；默认 12 字节 nonce、16 字节 tag。
- RSA：`rsaSign({ algorithm: "RSA-SHA256"|"RSA-SHA384"|"RSA-SHA512"|"RSA-SHA1", privateKeyPem, data, dataEncoding, outputEncoding })` 返回签名；`rsaVerify({ algorithm, publicKeyPem, data, signature, dataEncoding, signatureEncoding })` 返回布尔；PEM 解析失败/算法不支持抛错。
- ECDSA：`ecdsaSign({ algorithm: "ES256"|"ES384"|"ES512", privateKeyPem, data, dataEncoding, outputEncoding, format })` 与 `ecdsaVerify(...)`；默认 `format: "ieee"`（JWT 所需固定长度 r||s），可选 `"der"`；P-256/P-384/P-521 对应。
- 所有处理均在内存中完成，不读写文件；密钥/PEM 不记录日志。

### 3.4 `jwt`

- `jwt.sign(payload, key, options?)`：`options.algorithm` 支持 `HS256`/`HS384`/`HS512`、`RS256`/`RS384`/`RS512`、`ES256`/`ES384`/`ES512`（默认 `HS256`）；支持 `expiresIn`（秒或 `"1h"` 等 duration 字符串）、`notBefore`、`issuer`、`audience`、`subject`、`header`、`keyEncoding`；自动添加 `iat`（若未提供）；返回 compact JWT。
- `jwt.verify(token, key, options?)`：校验签名、header `alg`（拒绝 `none`、拒绝算法混淆，必须匹配 `options.algorithms` 或默认允许列表）、`exp`/`nbf`（允许 `clockToleranceSeconds`）、`iss`/`aud`；返回 payload 对象（普通 JS 值）；失败抛出 JS `Error`（原因安全摘要）。
- `jwt.decode(token, { complete?: boolean })`：不验签，返回 payload 或 `{ header, payload, signature }`；格式非法抛错。
- JWT 签名编码使用 base64url（无 padding）；ES 签名使用 IEEE P1363 格式；RSA/ECDSA 密钥为 PEM。

### 3.5 `url`

- `url.parse(input)`：返回 `{ protocol, hostname, port, host, pathname, search, query, hash }`；`url.format(obj)` 输出 URL。
- `url.encodeQuery(value)` / `url.decodeQuery(input)`：支持字符串/对象/数组（重复 key 按数组）；`url.percentEncode(value)`：RFC3986 百分号编码（空格 `%20`，保留 `~`，编码 `*`）。
- 不提供网络/DNS 解析能力。

## 4. 超时与运行时集成

- `runtimeConfig.Timeout` 由站点 `runtime_timeout_ms` 覆盖（缺省 2 秒）；处理器、notFound、定时任务、`app.db`、`http`、所有 await 共用该总超时。
- 站点加载/重载时 `site.json` 的 `settings` 与 `runtime_timeout_ms` 注入 runtime；热重载（JS/模板/site.json 变化）或 registry 重扫配置变化时重建新 runtime，旧 runtime 的在途 HTTP 请求随旧操作 context 取消；失败保留旧配置。
- `http` 请求不额外使用全局后台 goroutine 长时间运行；响应/取消路径与现有 DB Promise 一样忽略迟到结果、不污染新请求。
- 不改变默认 2 秒下现有站点行为；馨抚站点不配置 `runtime_timeout` 时仍为 2 秒。

## 5. 测试与交付

- 配置/生成器：`runtime_timeout` 解析/范围/默认/非法；`settings` 标量/数组/嵌套表/JSON 输出/大小；`site.json` 字段与不泄露问题；registry/watcher 对 timeout/settings 变化重建。
- 工具库：hash/HMAC 标准向量与编码；AES-CBC/GCM 往返与篡改/错误密钥；RSA/ECDSA 签名验签；JWT 各算法签发/验签/过期/nbf/aud/iss/alg none/算法混淆；url 解析/查询/percentEncode。
- `http`：httptest 服务器覆盖 GET/POST/JSON body/query/headers/多值头/状态码/响应编码、gzip 解压、重定向（含跨 origin 删敏感头、307/308）、超时、操作总超时、超过请求/响应大小、取消/Stop/热重载、TLS 校验与自定义 CA、日志不含请求内容/密钥、加载阶段调用报错。
- `app.settings`：深度冻结只读、嵌套对象、加载与处理器可见、重载更新、不支持 `process.env`。
- 构建/文档/部署：版本 `1.10.0`，README 更新工具库 API/设置/超时示例与测试记录；本地冒烟、ECS 部署验证（healthz/页面/404/静态安全/联系表单 SQLite/证书状态不变）与最终审查。
