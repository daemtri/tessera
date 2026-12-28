# JS 内置模块（http / hash / crypto / jwt / url）设计

**状态：** 设计已确认
**日期：** 2026-12-29
**前置设计：** `2026-12-28-rust-rewrite-phase1-core-host-design.md`
**范围：** 阶段 2 的内置 CommonJS 模块与 HTTP 异步事件循环；完整 `app.db` 留待下一任务

---

## 1. 目标与非目标

### 1.1 目标

- 为站点 JS 提供 5 个内置 CommonJS 模块：`http`、`hash`、`crypto`、`jwt`、`url`。
- 重新设计 API：保留 5 个模块名，采用分命名空间、options 对象、显式编码与稳定 HTTP 错误码，不要求和旧 Go 版 API 兼容。
- 把每个 JS 站点的单 worker 改造成可挂起多操作的单线程事件循环：等待 HTTP 时不阻塞同一站点的其他请求与定时器。
- HTTP 出站请求绑定操作截止时间与取消语义，支持重定向、gzip、请求/响应大小限制、TLS 自定义 CA/SNI/mTLS 和并发上限。
- 所有工具在内存中完成，不暴露文件系统、进程、环境变量或原始 socket；日志和错误不泄漏密钥、PEM、token、请求/响应体与敏感 Header。

### 1.2 非目标

- 不实现完整 `app.db`、MySQL/PostgreSQL 驱动、连接池、链式查询或事务；当前 SQLite/Turso 最小 CRUD 保持同步实现不变。
- 不改变现有相对 `require`、`app.proxy`、静态文件、模板、Wasm、自动 SSL 与热重载失败保留旧 runtime 的语义。
- 不提供流式 hash 对象、Buffer、`fs`、`process`、`setTimeout`/`setInterval`，也不提供 Web `fetch`/Web Crypto 兼容接口。
- 不限制出站 HTTP 目标地址（与反向代理和 Wasm 网络能力一致，允许回环与内网）；站点代码属于受信配置。

---

## 2. 模块加载与通用约定

### 2.1 内置模块解析

- `require(spec)` 仍只在加载阶段可用。
- 优先级：先匹配 bare 内置名 `http`、`hash`、`crypto`、`jwt`、`url`；未命中时再走现有相对路径 `./` / `../` 逻辑；其他 bare 名报错。
- 每个 runtime 单独缓存内置模块，`require("crypto") === require("crypto")`；模块对象及其子命名空间对象冻结。
- 未知内置名或内部加载失败导致站点加载失败（与现有 `require` 错误一致）。
- 同步模块 `hash` / `crypto` / `jwt` / `url` 在加载阶段与请求/定时任务执行期间均可调用。
- `http` 模块可在加载阶段 `require` 得到对象，但请求方法只有存在当前活动操作（请求处理器、`notFound`、定时任务回调）时才能调用；加载阶段或操作已结束时调用同步抛 `Error`。

### 2.2 编码

- 支持的编码名：`utf8`、`hex`、`base64`、`base64url`。
- 编码名忽略大小写与首尾空白；`utf-8` 等价 `utf8`；其他值同步抛 `TypeError`。
- `utf8` 输入把 JS 字符串编码为 UTF-8；`utf8` 输出要求字节是合法 UTF-8，否则抛 `Error`（HTTP `responseType: "text"` 例外，使用 U+FFFD 替换解码）。
- `hex` 输入要求偶数长度十六进制，忽略大小写，不接受空白或非法字符。
- `base64` 输入严格标准 Base64（要求正确 `=` 填充），不接受空白或非法字符；输出带填充。
- `base64url` 输出无填充；输入接受无填充或正确带填充，使用 `-`/`_` 字母表，不接受空白或非法字符。
- 所有同步工具单次输入与输出均限制在 16 MiB 内，超限抛 `Error`。

### 2.3 选项与错误约定

- 选项参数省略、`undefined` 或 `null` 时使用默认值；提供时必须是普通对象（非数组），否则抛 `TypeError`。
- 选项对象出现未知字段、字段类型错误、非有限数字或范围非法时同步抛 `TypeError`。
- 算法/数据/密钥校验失败抛 `Error`；`TypeError` 用于调用形态错误。
- 错误信息只包含字段名、选项名或安全原因，不回显 key、PEM、token、密码、请求体、响应体、Header 值或 URL 查询串。

---

## 3. `hash` 模块

算法名忽略大小写与首尾空白：`md5`、`sha1`、`sha256`、`sha384`、`sha512`；其他值抛 `TypeError`。

- `hash.digest(algorithm, data, options?)`
  - `data` 必须是字符串。
  - `options: { inputEncoding = "utf8", outputEncoding = "hex" }`。
  - 返回编码后的摘要字符串。
- `hash.hmac(algorithm, key, data, options?)`
  - `key`、`data` 必须是字符串。
  - `options: { keyEncoding = "utf8", inputEncoding = "utf8", outputEncoding = "hex" }`。
  - 返回编码后的 MAC 字符串。
- 不提供流式 `update`/`digest` 对象。

---

## 4. `crypto` 模块

### 4.1 编码、随机与比较

- `crypto.encode(data, options)`
  - `data` 字符串；`options: { inputEncoding = "utf8", outputEncoding }`，`outputEncoding` 必填。
  - 返回目标编码字符串。
- `crypto.decode(data, options)`
  - `data` 字符串；`options: { inputEncoding, outputEncoding = "utf8" }`，`inputEncoding` 必填。
  - 返回目标编码字符串。
- `crypto.randomBytes(length, options?)`
  - `length` 必须为 1..1048576 的整数。
  - `options: { encoding = "hex" }`，只允许 `hex`、`base64`、`base64url`。
  - 使用操作系统随机源，返回编码后的随机字节字符串。
- `crypto.randomUUID()`：返回小写 v4 UUID。
- `crypto.timingSafeEqual(a, b, options?)`
  - `a`、`b` 为字符串；`options: { encoding = "utf8" }`。
  - 解码后长度不同返回 `false`；长度相同使用恒定时间比较返回布尔值。

### 4.2 AES

- `crypto.aes.cbc.encrypt(options)`
  - 必填字符串 `key`、`iv`、`data`。
  - 可选：`keyEncoding = "utf8"`、`ivEncoding = "utf8"`、`dataEncoding = "utf8"`、`outputEncoding = "base64"`、`padding = true`。
  - key 长度必须为 16/24/32 字节，iv 必须 16 字节；`padding: true` 使用 PKCS#7，`false` 时 `data` 必须非空且长度为 16 的倍数。
  - 返回编码后的密文字符串。
- `crypto.aes.cbc.decrypt(options)`
  - 必填字符串 `key`、`iv`、`data`。
  - 可选：`keyEncoding = "utf8"`、`ivEncoding = "utf8"`、`dataEncoding = "base64"`、`outputEncoding = "utf8"`、`padding = true`。
  - 密文长度必须非空且为 16 的倍数；padding 非法或校验失败抛通用 `Error`。
- `crypto.aes.gcm.encrypt(options)`
  - 必填 `key`、`data`，可选 `aad`（默认空字符串）。
  - 可选：`keyEncoding = "utf8"`、`dataEncoding = "utf8"`、`aadEncoding = "utf8"`、`outputEncoding = "base64"`。
  - key 长度必须为 16/24/32 字节；每次使用操作系统随机源生成 12 字节 nonce；tag 固定 16 字节。
  - 返回 `{ nonce, ciphertext, tag }`，三个字段均按 `outputEncoding` 编码。
- `crypto.aes.gcm.decrypt(options)`
  - 必填 `key`、`nonce`、`ciphertext`、`tag`，可选 `aad`。
  - 可选：`keyEncoding = "utf8"`、`nonceEncoding = "base64"`、`ciphertextEncoding = "base64"`、`tagEncoding = "base64"`、`aadEncoding = "utf8"`、`outputEncoding = "utf8"`。
  - nonce 必须 12 字节、tag 必须 16 字节；认证失败抛通用 `Error`，不区分原因。
- 不提供自定义 nonce 长度选项。

### 4.3 RSA

算法忽略大小写与首尾空白：`RSA-SHA256`（默认）、`RSA-SHA384`、`RSA-SHA512`；使用 PKCS#1 v1.5，不提供 SHA-1。

- `crypto.rsa.sign(options)`
  - 必填 `privateKeyPem`、`data`。
  - 可选：`algorithm = "RSA-SHA256"`、`dataEncoding = "utf8"`、`outputEncoding = "base64"`。
  - 私钥支持 PKCS#1（`RSA PRIVATE KEY`）或 PKCS#8（`PRIVATE KEY`），不支持加密私钥。
  - 返回编码后的签名字符串。
- `crypto.rsa.verify(options)`
  - 必填 `publicKeyPem`、`data`、`signature`。
  - 可选：`algorithm = "RSA-SHA256"`、`dataEncoding = "utf8"`、`signatureEncoding = "base64"`。
  - 公钥支持 PKCS#1、PKIX SPKI 或 X.509 证书内 RSA 公钥。
  - 签名不匹配或结构非法返回 `false`；密钥/配置/编码错误抛错。

### 4.4 ECDSA

算法忽略大小写与首尾空白：`ES256`（P-256/SHA-256，默认）、`ES384`（P-384/SHA-384）、`ES512`（P-521/SHA-512）。

- `crypto.ecdsa.sign(options)`
  - 必填 `privateKeyPem`、`data`。
  - 可选：`algorithm = "ES256"`、`format = "ieee"`（固定长度 `r||s`，P-256/P-384/P-521 分别为 64/96/132 字节）或 `"der"`、`dataEncoding = "utf8"`、`outputEncoding = "base64"`。
  - 私钥支持 SEC1（`EC PRIVATE KEY`）或 PKCS#8（`PRIVATE KEY`），曲线必须与算法匹配。
  - 返回编码后的签名字符串。
- `crypto.ecdsa.verify(options)`
  - 必填 `publicKeyPem`、`data`、`signature`。
  - 可选：`algorithm = "ES256"`、`format = "ieee"` 或 `"der"`、`dataEncoding = "utf8"`、`signatureEncoding = "base64"`。
  - 公钥支持 PKIX SPKI 或 X.509 证书内 EC 公钥；曲线必须匹配。
  - 签名格式或长度不匹配、验签失败返回 `false`；密钥/配置/编码错误抛错。

---

## 5. `jwt` 模块

算法集合：HS256/HS384/HS512、RS256/RS384/RS512、ES256/ES384/ES512。选项中的算法名忽略大小写与首尾空白；token header 中的 `alg` 必须与规范大写名称完全一致。始终拒绝 `none`。

### 5.1 `jwt.sign(payload, key, options?)`

- `payload` 顶层必须是普通对象（非 `null`、非数组）；按 `JSON.stringify` 语义序列化，序列化失败或结果非对象抛 `TypeError`。
- `key` 必须是字符串。
- 选项：
  - `algorithm = "HS256"`，必须是支持算法。
  - `keyEncoding = "utf8"`，仅 HS 可用；RS/ES 显式传入 `keyEncoding` 抛 `TypeError`。
  - `expiresIn`、`notBefore`：非负整数秒，或由 `<非负整数><s|m|h|d>` 组成的一个或多个片段（如 `"1h30m"`）；`expiresIn` 计算结果必须大于 0，`notBefore` 可等于 0。
  - `issuer`（字符串）、`subject`（字符串）、`audience`（字符串或字符串数组）。
  - `header`：普通对象，作为额外 JWT header 字段。
- 取当前 Unix 秒 `now`：
  - 若 payload 未提供 `iat`，写入 `iat = now`（payload 已有 `iat` 保留）。
  - 提供 `expiresIn` 时写入 `exp = now + expiresIn`；提供 `notBefore` 时写入 `nbf = now + notBefore`；`issuer`/`subject`/`audience` 分别覆盖 `iss`/`sub`/`aud`。
  - header 默认 `typ: "JWT"`，合并 `options.header` 后强制写入 `alg` 为最终算法。
- HS 密钥不得为空且不得包含 `-----BEGIN `；HMAC 使用 key 编码后的字节。
- RS/ES 密钥解析复用 `crypto.rsa` / `crypto.ecdsa` 的 PEM 规则；ES 签名使用固定长度 `r||s`。
- header、payload 各自 JSON 序列化后按无填充 base64url 编码，返回 `header.payload.signature`。

### 5.2 `jwt.verify(token, key, options?)`

- `token`、`key` 必须是字符串。
- token 必须是恰好 3 段非空 compact 格式；各段必须是无填充 base64url（拒绝 `=` 填充与空白）；header、payload 解码后必须是 JSON 对象。
- 选项：
  - `algorithms`：字符串或字符串数组，默认 `["HS256"]`；每项必须是支持算法，非法抛 `TypeError`。
  - `keyEncoding = "utf8"`，仅 HS 可用；RS/ES 显式传入抛 `TypeError`。
  - `clockToleranceSeconds`：非负有限整数，默认 0。
  - `issuer`：字符串；`audience`：字符串或字符串数组。
- 校验顺序：
  1. header `alg` 必须是支持算法且精确等于规范大写名称，并在 `algorithms` 允许列表中；拒绝 `none` 与不在列表的算法。
  2. 按算法验证签名：HS 使用恒定时间比较，HS 密钥规则与 `sign` 相同；RS/ES 公钥解析复用 `crypto` 规则；签名不合法抛 `JWT signature invalid`。
  3. 若 payload 含 `exp`，必须是有限数字；当 `now >= exp + tolerance` 抛过期错误。
  4. 若 payload 含 `nbf`，必须是有限数字；当 `now + tolerance < nbf` 抛未生效错误。
  5. 提供 `issuer` 时 payload `iss` 必须为相同字符串；提供 `audience` 时 payload `aud`（字符串或字符串数组）必须与期望字符串或数组存在交集。
- 成功返回 payload 普通对象；失败抛 `Error`，消息只含安全摘要（格式无效、算法不允许、签名无效、已过期、尚未生效、issuer/audience 不匹配等），不回显 token 或 key。

### 5.3 `jwt.decode(token, options?)`

- 校验 token 为 3 段非空、各段为无填充 base64url、header/payload 为 JSON 对象，但不验证签名、算法白名单或时间/声明。
- `options: { complete = false }`。
- 默认返回 payload 对象；`complete: true` 返回 `{ header, payload, signature }`，其中 `signature` 为 token 原始第三段字符串。
- 格式非法抛安全摘要 `Error`。

---

## 6. `url` 模块

### 6.1 `url.parse(input)`

- `input` 必须是字符串，去掉首尾空白后按绝对 URL 解析；非法 URL 抛 `Error`。
- 返回对象：
  - `protocol`：带 `:` 的 scheme，如 `"https:"`。
  - `hostname`：小写主机名；IPv6 不带方括号；无主机为空串。
  - `port`：显式非默认端口字符串；无或默认端口为 `""`。
  - `host`：`hostname` 加 `:port`（有端口时）；IPv6 加方括号；无主机为空串。
  - `pathname`：URL 序列化路径（百分号编码形式）。
  - `search`：带前导 `?` 的查询串，无查询为 `""`。
  - `query`：按 `decodeQuery` 规则解码的对象（重复 key 为数组）；非法百分号编码抛错。
  - `hash`：带前导 `#` 的 fragment 序列化形式，无 fragment 为 `""`。

### 6.2 `url.format(parts)`

- `parts` 必须是对象；`protocol` 必填字符串，末尾 `:` 统一规范化为一个冒号。
- 主机：优先使用非空字符串 `host`；否则使用 `hostname`（必填字符串）加可选 `port`（字符串或非负整数），IPv6 自动补方括号。
- `pathname` 可选，省略、空字符串或 `"/"` 均按 `/` 处理；其他值必须以 `/` 开头。
- 查询：提供 `query` 时按 `encodeQuery` 编码并优先于 `search`；否则使用 `search` 字符串（省略 `?` 时自动补上）。
- `hash` 可选字符串（省略 `#` 时自动补上，空字符串表示无 fragment）。
- 以 URL 规则序列化并校验结果；无法组成合法 URL 抛 `Error`。

### 6.3 查询与百分号编码

- `url.encodeQuery(value)`
  - `value` 必须是普通对象；键按字典序稳定输出；使用 `application/x-www-form-urlencoded`（空格编码为 `+`），返回不带 `?` 的字符串。
  - 值支持字符串、有限数字、布尔、标量数组；`null`/`undefined` 忽略；空数组忽略；嵌套对象、函数、symbol、bigint、非有限数字抛 `TypeError`。
  - 数组按原顺序重复同一 key。
- `url.decodeQuery(input)`
  - `input` 必须是字符串；去掉可选前导 `?`；`+` 解码为空格；`&` 分隔；空输入返回 `{}`；重复 key 返回字符串数组，否则字符串。
  - 非法百分号编码抛 `Error`；不执行 `+` 以外额外转义。
- `url.percentEncode(value)`
  - `value` 必须是字符串；只保留 RFC3986 unreserved 字符 `A-Z a-z 0-9 - . _ ~`；其余按 UTF-8 字节编码为大写 `%XX`（空格 `%20`，`*` 编码为 `%2A`）。

---

## 7. `http` 模块

### 7.1 API 与调用语义

- `http.request(url, options?)`：默认方法 `GET`，可由 `options.method` 覆盖。
- `http.get/head/post/put/patch/delete(url, options?)`：方法由函数名固定；若同时提供 `options.method` 抛 `TypeError`。
- 仅在有当前活动操作时可调用；否则同步抛 `Error`。
- 参数/选项校验、请求体大小检查、TLS PEM 解析在返回 Promise 前同步完成，失败同步抛 `TypeError` 或 `Error`。
- 运行期失败 reject `Error`，`error.code` 为稳定错误码；成功 resolve 响应对象。
- URL 必须是绝对 `http://` 或 `https://` 地址；去掉首尾空白；拒绝含用户名或密码（userinfo）的 URL。

### 7.2 选项

未知选项字段抛 `TypeError`。

- `method`：合法 HTTP token（由客户端校验），规范化为大写。
- `headers`：普通对象；值为字符串或字符串数组，`null`/`undefined` 忽略。
  - 拒绝非法头名/头值（含 CR/LF/NUL 或 HTTP 不允许字符）。
  - 拒绝由客户端管理的头：`host`、`content-length`、`transfer-encoding`、`connection`、`upgrade`、`keep-alive`、`proxy-connection`、`te`、`trailer` 及任意 `proxy-*`。
- `query`：普通对象；值与 `encodeQuery` 相同的标量/数组规则；`null`/`undefined` 忽略。
  - 指定 key 覆盖 URL 原有同 key 参数（先移除原有该 key 全部值，再按标量或数组追加）；其他原参数保持原顺序；指定 key 按字典序追加。
- `body`：字符串按原始 UTF-8 发送；普通对象/数组按 `JSON.stringify` 语义序列化并在未显式设置 `Content-Type` 时补 `application/json`（序列化失败抛 `TypeError`）；`null`/`undefined` 表示无请求体；其他类型抛 `TypeError`。
  - 请求体序列化后字节数超过 `maxRequestBytes` 时同步抛 `Error`。
- `timeoutMs`：正整数；实际超时取 `min(timeoutMs, 当前操作剩余时限)`；未提供时仅受操作截止时间约束。
- `followRedirects`：布尔，默认 `true`。
- `maxRedirects`：非负整数，默认 `5`。
- `maxRequestBytes`、`maxResponseBytes`：正整数，默认 4 MiB，硬上限 16 MiB；超上限抛 `TypeError`。
- `decompress`：布尔，默认 `true`（仅处理 gzip）。
- `responseType`：`"text"`（默认）或 `"base64"`。
- `tls`：仅允许用于 `https://` URL，否则抛 `TypeError`。对象字段：
  - `insecureSkipVerify = false`（布尔）。
  - `serverName`：可选字符串，非空合法 DNS/IP，覆盖 TLS SNI 与证书主机名校验。
  - `caPem`：可选字符串，追加到系统根证书的受信 CA（可包含多张 PEM 证书）。
  - `clientCertPem`、`clientKeyPem`：可选字符串，必须成对提供，支持 mTLS 客户端证书与私钥。
  - 未知字段抛 `TypeError`；PEM 无法解析或证书/私钥不匹配同步抛 `Error`，错误不回显 PEM。

### 7.3 响应对象

resolve 对象 `{ status, ok, url, headers, body, bytes }`：

- `status`：HTTP 状态码数字。
- `ok`：`200 <= status <= 299`。
- `url`：重定向后的最终 URL 字符串。
- `headers`：普通对象；key 小写；重复响应头按出现顺序以 `, ` 连接。
- `body`：按 `responseType` 输出；`"text"` 使用 UTF-8 替换解码（非法字节转 U+FFFD），`"base64"` 使用标准带填充 Base64 编码解压后正文。
- `bytes`：解压后原始正文字节数。
- 非 2xx 响应也 resolve，由站点代码按 `status` 判断。

### 7.4 重定向

- `followRedirects: false` 时直接返回 3xx 响应。
- 支持 301、302、303、307、308：
  - 301/302/303 且当前方法非 HEAD：下一跳改为 `GET`，丢弃请求体及 `Content-Length`/`Content-Type`。
  - 307/308：保持方法与请求体。
  - 其他 3xx：不自动跟随，直接返回响应。
- `Location` 相对地址基于当前 URL 解析；只允许跳转到 `http://` 或 `https://`；非法/缺失 Location 或超过 `maxRedirects` reject `HTTP_REDIRECT`。
- 跨 origin（scheme、host、port 任一不同）时删除 `Authorization`、`Cookie`、`Proxy-Authorization` 请求头。
- 重定向每一跳重新应用 TLS 选项（`tls.serverName` 仅作用于其目标主机；跨主机场景由站点显式配置是否接受）。

### 7.5 gzip、限制与错误

- `decompress: true` 且请求头未设置 `Accept-Encoding` 时添加 `gzip`；响应 `Content-Encoding` 为 gzip（忽略大小写）时流式解压，解压后正文同样受 `maxResponseBytes` 限制；空 gzip 正文按空正文处理；解压失败 reject `HTTP_PROTOCOL`。
- `decompress: false` 时不自动添加 `Accept-Encoding`，也不解压响应。
- 响应正文流式读取，累计超过 `maxResponseBytes` 立即中止并 reject `HTTP_TOO_LARGE`。
- 每站点最多 64 个在途 HTTP 请求；满额时新调用 reject `HTTP_BUSY`，不排队；请求完成/失败/取消后释放名额。
- 错误码：
  - `HTTP_TIMEOUT`：`timeoutMs` 到期（操作总时限到期由事件循环返回 504）。
  - `HTTP_CANCELLED`：请求因操作取消/关闭被中止（迟到结果不再回调 JS）。
  - `HTTP_NETWORK`：DNS、连接、读写等网络错误。
  - `HTTP_TLS`：TLS 握手、证书或主机名校验失败。
  - `HTTP_REDIRECT`：重定向次数超限或 Location 非法。
  - `HTTP_TOO_LARGE`：响应超过 `maxResponseBytes`。
  - `HTTP_PROTOCOL`：非法 HTTP 响应、协议错误或 gzip 解压失败。
  - `HTTP_BUSY`：站点在途 HTTP 达到 64 上限。
- 错误消息为安全摘要，不含 URL 查询串、userinfo、headers、body、token 或密钥。

---

## 8. 事件循环与运行时改造

### 8.1 单线程多操作事件循环

- 每个 JS 站点仍只有一个 worker 线程和一个 Boa `Context`，JS 执行始终串行；改造为单线程事件循环。
- 每个 HTTP 请求（包括 `notFound` 与静态回退流程）和每次定时任务回调创建独立操作：
  - 操作 id 单调递增不复用；记录类型、route、path、是否 API、上下文 JSON、截止时间（开始时间 + `runtime_timeout`）、响应回复通道及取消令牌。
  - JS prelude 移除单一全局 `generation`/`__tessera_outcome`/`__tessera_timer_outcome`，改为按操作 id 保存结果；读取后清理，避免并发操作互相覆盖。
  - 请求处理拆成可恢复状态机：初始分派 → 静态回退/`notFound` → 等待 Promise 结果 → 完成响应。
- 处理器或定时任务返回 Promise 后操作进入等待状态，worker 继续处理新请求、其他操作完成事件与定时任务；空闲时阻塞在事件通道上，超时时间为最近定时器到期或最早操作截止时间，不再使用 1ms 轮询。
- 保留 Boa `SimpleJobExecutor` 与 `run_jobs` 排空微任务；不把 HTTP 包装成 Boa `NativeAsyncJob`，避免 `run_jobs` 阻塞等待 I/O。
- 每次同步 JS 执行继续使用现有运行时限制和 `DeadlineGuard`；操作超过截止时间后：
  - HTTP 请求返回既有 504 语义；
  - 定时任务记录超时日志；
  - 取消该操作全部在途 HTTP 任务并丢弃迟到完成事件；
  - 后续事件不会写入已结束操作。
- 同一站点任意时刻最多一个定时任务回调在等待或执行；等待 HTTP 期间不阻塞普通请求；该回调完成/超时后按完成时刻计算并安排下一次执行，保持串行不重叠与现有调度语义。
- 现有 `app.db` 同步 `block_on` 路径本轮保持不变；事件循环的宿主异步任务接口预留后续数据库异步化接入点。

### 8.2 HTTP 异步桥接

- 进程内惰性初始化共享 Tokio 运行时（多线程），HTTP 出站任务提交到该运行时。
- 每个操作持有取消令牌；HTTP 任务同时受操作取消令牌、操作截止时间与单次 `timeoutMs` 约束，取消时中止连接/读取。
- JS 侧 `http` 调用创建 pending Promise，按请求 id 保存 resolve/reject；Rust 侧启动任务并返回请求 id。任务完成/失败/超时通过事件通道回传 `(op_id, request_id, result)`。
- worker 收到完成事件后，确认操作仍活动，在 JS 上下文调用对应 resolve/reject，随后排空微任务并推进操作；已结束/已取消操作的完成事件直接丢弃。
- 每次只处理一个完成事件并排空 Promise 任务，再处理下一个事件；执行 JS 回调时记录当前操作，`http` 调用绑定到该操作；无当前操作时抛错。
- 事件通道统一接收：宿主请求、HTTP 完成事件、关闭指令。worker 主循环按事件与最近到期时间推进。
- 热重载成功时新请求立即使用新 runtime；旧 runtime 按现有 host 语义只为在途请求保留，在途 HTTP 可优雅完成，最后引用释放后 worker 停止并取消剩余悬空任务/定时器；热重载失败保留旧 runtime。
- 显式 `shutdown`（宿主关闭）时：worker 立即取消全部在途 HTTP 任务与操作、停止定时器并退出；不执行任何旧 JS 回调；未完成宿主请求按现有不可用语义结束。所有 `JsHandle` 引用释放（发送端断开）且无在途操作时 worker 也退出。

### 8.3 HTTP 客户端实现

- 使用 `hyper` / `hyper-rustls` / `hyper-util` 构造出站客户端，TLS 配置复用与反向代理一致的校验规则（rustls、TLS 1.2+、自定义根证书、SNI 覆盖、mTLS）。
- 自行实现重定向循环、Header 过滤、gzip 解压和大小限制，确保与本文语义一致；不依赖客户端库的自动重定向或自动解压。
- 使用流式请求/响应体，避免在超限时继续缓冲。

---

## 9. 安全、日志与隐私

- 日志与错误不记录请求/响应体、查询串、userinfo、Authorization/Cookie、完整 headers、TLS 私钥/PEM、JWT token、HMAC/AES 密钥、明文数据。
- HTTP 失败被站点捕获时不额外记录日志；未捕获错误由现有处理器错误路径记录安全摘要（站点、路由、安全错误消息/错误码）。
- 同步工具错误只含字段/算法/安全原因；密钥解析、JWT 验签、AES 解密错误不回显输入内容。
- TLS 默认校验证书与主机名；`insecureSkipVerify` 仅显式开启；Header 注入（CR/LF/NUL）拒绝；URL userinfo 拒绝；跨 origin 重定向剥离敏感头。
- 资源上限：同步工具输入/输出 16 MiB；HTTP 请求/响应默认 4 MiB、硬上限 16 MiB；每站点 64 个在途 HTTP；`randomBytes` 单次最多 1 MiB；`runtime_timeout` 约束每个操作总时长。
- 模块不提供文件系统、进程、环境变量、原始 TCP/UDP socket 或动态 `import()`；仅提供 HTTP(S) 出站能力。

---

## 10. 测试与验收

- **模块加载**：5 个内置模块可加载、按 runtime 缓存、对象冻结；未知 bare 名报错；相对模块加载/缓存/越界拒绝回归；加载阶段调用 `http` 方法报错；其他模块加载阶段可调用。
- **`hash` / `crypto` / `jwt` / `url` 单元与集成测试**：
  - 摘要/HMAC 标准向量与各编码往返；非法编码、未知字段、错误类型、超限输入。
  - `randomBytes`/`randomUUID` 格式与范围；`timingSafeEqual` 相等/不等/长度不同。
  - AES-CBC/GCM 往返、无 padding、错误密钥/IV/nonce/tag/篡改失败；RSA/ECDSA 各算法签验、DER/IEEE 格式、曲线不匹配、错误签名返回 false、PEM 私钥/证书/公钥解析。
  - JWT 各 HS/RS/ES 算法签验、过期/`nbf`/容差/`iss`/`aud`、默认算法白名单、算法混淆/`none`/额外 header、`decode`；错误与日志不泄露 token/key。
  - URL parse/format 往返、重复查询参数、编码/解码、非法百分号编码、`percentEncode` RFC3986 向量。
- **`http` 测试**（本地测试服务器）：
  - GET/HEAD/POST/PUT/PATCH/DELETE、JSON body 自动 Content-Type、query 覆盖与编码、多值请求/响应头、非 2xx resolve、`responseType: "base64"` 与 `bytes`。
  - gzip 解压、空 gzip、超 `maxResponseBytes`（解压后）中止、`decompress: false`、请求体超限同步报错。
  - 重定向：301/302/303 转 GET、307/308 保留方法与 body、相对 Location、跨 origin 删除 Authorization/Cookie、`followRedirects: false`、超过 `maxRedirects`。
  - `timeoutMs` reject `HTTP_TIMEOUT` 且站点可捕获；操作总超时返回 504 并取消连接；响应体读取中途超时。
  - TLS：自签默认失败、自定义 CA 成功、SNI `serverName`、mTLS 成功/缺证书失败、无效 PEM 同步报错且不泄露内容。
  - 并发上限 64 触发 `HTTP_BUSY`，完成/失败后释放；错误日志不含敏感内容。
- **事件循环与生命周期测试**：
  - 同一站点两个并发请求：第一个等待慢 HTTP 时，第二个请求可完成；慢请求随后正常返回。
  - 等待 HTTP 期间定时任务仍触发；定时任务等待 HTTP 时普通请求可完成；同一站点定时任务不重叠。
  - 单请求超时返回 504、定时任务超时记录日志并继续后续调度；取消后迟到响应不产生回调/响应。
  - 热重载成功时新请求切到新 runtime、旧在途 HTTP 优雅完成；热重载失败保留旧 runtime；`shutdown` 立即取消在途 HTTP，旧回调不污染后续请求/新 runtime。
  - 现有请求/静态/模板/定时任务/错误响应与大小限制回归通过。
- **质量门槛**：`cargo test --workspace`、`cargo check --workspace --all-targets` 通过；README 补充 5 个模块的 API、示例、限制与安全说明，删除“尚未提供内置模块”描述（保留完整 `app.db` 后续任务说明）。
