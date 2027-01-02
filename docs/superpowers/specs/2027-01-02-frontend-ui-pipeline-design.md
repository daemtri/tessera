# 前端声明式 UI 处理管线设计（独立于模板引擎）

日期：2027-01-02
状态：已实现

## 目标

在站点目录内提供一套与 MiniJinja 模板引擎**完全独立**的声明式前端页面方案：

- 纯 JS 声明式 API：`html` Proxy 标签工厂，无 JSX/模板语法转换（合法 JS 直接运行）。
- 基于 Signal 的响应式与 `model` / `bind(signal)` 双向绑定。
- 同时支持 CSR、SPA 客户端路由、同构 SSR + 水合。
- 站点加载/热重载/`tessera check` 时自动完成模块校验、版本化资源生成与 SSR 装配；不依赖 Node.js。
- 服务端处理器通过单一入口 `ctx.page(props?, options?)` 输出页面 HTML 壳与首屏（或 CSR 空壳），前端资源由宿主在 `/_tessera/frontend/<version>/...` 提供。

## 站点源布局

```text
sites/<id>/
├── index.js                  # 现有服务端 JS（可调用 ctx.page）
└── frontend/                 # 可选；存在即启用前端管线
    ├── index.js              # 必需；原生 ESM，默认导出根组件函数
    ├── index.css             # 可选；全局样式，自动注入 <link>
    └── **/*.js               # 原生 ESM 模块
```

- 相对导入必须写 `.js` 后缀；裸导入仅支持内置 `"tessera"`；越界/符号链接/非法导入导致站点加载失败。
- 浏览器以原生 ESM + import map 加载同一份源码；Boa 以原生 Module Loader 加载同一份源码做 SSR。
- `version` = SHA-256(runtime + boot + 全部前端模块 + style) 前 16 位十六进制；URL 带版本。
- `frontend/` 纳入站点文件白名单、admin 快照/工作区、静态目录禁用列表、watcher 触发目录与 `tessera check`。

## 运行时 `"tessera"`（内置单文件 ESM）

- `html`：标签构建器 Proxy。`html.div(props?, render?)`；`html(Component, props?, render?)`；`html.fragment(props?, render?)`；`html.text(value)`。
  - props：`class`/`style`、`onXxx` 事件、布尔/普通属性、`model`；Signal/Computed 自动解包并追踪。
  - 子节点：`render` 为普通闭包时，在闭包内调用的标签/组件/`link` 自动追加到当前父收集器（闭包内构建调用返回 `undefined`；根调用返回 VNode）；`render` 也可为单个字符串/数字/Signal/VNode。闭包支持原生 `if/else/for/switch`，不再支持多子节点参数或 VNode 数组拼装；单个元素最多接受 `(props, render)`。
  - `html.text(value)` 追加动态子值（文本、Signal、VNode）。
  - 组件 children：`html(Component, props, () => { ... })` 收集为 `props.children`。
- Signal：`signal(initial)`（`.set`/`.update`/`.peek`）、`computed(fn)`、`effect(fn)`、`batch(fn)`、`untrack(fn)`、`flushSync(fn?)`。
- Hooks：`useSignal(initial)`（SSR 序列化、水合恢复）、`useMemo(fn, deps?)`、`useEffect(fn, deps?)`（仅客户端、清理函数）。
- 双向绑定：`html.input({ model })`（文本/checkbox/radio）、`html.textarea({ model })`、`html.select({ model })`；`bind(signal, extraProps?)`；组件 `props.model` 透传 Signal。
- 路由：`router(routes, sharedProps?)`（`:param`、`*` 通配、对象/数组路由表）、`link(to, props?, render?)`（闭包/单文本子节点，自动带 basePath）、`navigate(to, { replace? })`；自动拦截同源站内 `<a>` 点击与 `popstate`。
- 入口：`createRoot(target)`（`render`/`hydrate`/`unmount`）、`mount`、`hydrate`、`start(App)`。

## 渲染与水合

- SSR：组件/片段边界注释 `<!--t-->...<!--/t-->`；文本/属性 HTML 转义；SSR 不执行 effect/useEffect、不建立订阅；Hook 状态按组件前序记录。
- 客户端：`hydrate` 复用服务端 DOM、恢复 Hook 状态、绑定事件/受控输入；结构不匹配时清理并回退整树客户端挂载。
- 更新：VDOM diff；keyed 列表复用节点并做最小移动；属性/样式/class（数组/对象）/事件/受控输入更新。
- 数据注入：`<script id="__tessera_data__" type="application/json">` 包含 `mode`、`props`、`state`、`basePath`；JSON 中 `<`/`>`/`&`/U+2028/U+2029 转义。

## 服务端入口与 HTML 壳

- `ctx.page(props?, options?)`：`props` 普通对象；`options` 仅允许 `{ ssr?, status?, title?, lang?, favicon? }`，`ssr` 默认 `true`、`status` 200–599、`title` 默认取 `props.title`、`lang` 默认 `zh-CN`、`favicon` 可选并输出 `<link rel="icon">`。
- SSR 时调用前端运行时的 `renderToString`（在同一 Boa runtime 中执行并有 load/request 超时约束）；CSR 时返回空 `#app` 与 `mode:"csr"`。
- HTML 壳包含标题/语言、可选 `index.css`、import map（`"tessera" -> baseURL/_tessera/frontend/<version>/runtime.js`）、首屏标记、数据脚本与 `boot.js` 模块脚本；资源地址使用 `baseURL` 绝对地址（路径挂载站点适用）。
- 后端处理器未启用前端、参数非法、组件抛错/渲染超时均按现有请求错误语义返回 500/504 并记录日志。

## 资源路由

- `GET/HEAD /_tessera/frontend/<version>/runtime.js|boot.js|style.css|src/<相对路径>`
- 响应 `Content-Type` 按 JS/CSS；`Cache-Control: public, max-age=31536000, immutable`；`Content-Length`；HEAD 无 body。
- 非 GET/HEAD 返回 405 `Allow: GET, HEAD`；版本/路径不匹配返回 404；请求在 JS 路由/超时机制前由宿主直接响应。

## 兼容约束

- 不改变模板/`ctx.render`、既有路由/静态/代理/数据库/Wasm 行为。
- 无 Node.js 依赖；错误信息不含源码/敏感信息；SSR/水合默认转义防 XSS。
