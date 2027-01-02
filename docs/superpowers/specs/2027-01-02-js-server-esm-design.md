# 服务端站点 JS 支持 ESM 设计

日期：2027-01-02
状态：已实现

## 目标

让站点 `index.js` 与 `lib/**/*.js` 在保持 CommonJS 兼容的同时支持原生 ES Module：

- 按文件语法自动识别 ESM 与 CommonJS（同站点、同目录可混用）。
- ESM 入口支持相对 `import`、内置模块默认/命名导入、`import.meta`、顶层 `await`、循环依赖。
- ESM 可导入 CommonJS（默认导出 = `module.exports`）；CommonJS `require` ESM 明确报错。
- 既有 CommonJS 行为、加载阶段限制、超时与热重载语义保持不变。

## 实现

- 新增 `crates/tessera-js/src/esm.rs`
  - `classify_source`：先按现有 CommonJS 函数包装解析；失败再按 `boa_engine::Module` 解析，成功即 ESM。
  - `ServerEsmLoader`（`ModuleLoader`）：解析相对路径（`<path>.js` / `<path>/index.js`，仅 `.js`，拒绝越界/符号链接逃逸），按文件模式返回 ESM `Module` 或 CJS 包装模块（通过 `globalThis.__tessera_make_require` 复用现有 CommonJS 缓存与加载逻辑，`export default module.exports`）。
  - 内置模块 ESM 包装：`http` / `hash` / `crypto` / `jwt` / `url` / `sites`，`export default` 为冻结模块对象，`export { ... }` 提供命名导出（含 `http` 的 `delete`）。
  - `SiteModuleLoader`：统一承载可选前端模块图（相对引用路径交 `FrontendLoader`，绝对路径交 `ServerEsmLoader`）。
- `context.rs`：`JsEngine::load` 装配 `SiteModuleLoader`；入口按 `classify_source` 分流 CJS（原 `run_entry`）或 ESM（`load_link_evaluate` + `run_jobs_until(deadline)` + promise 状态检查）；ESM 入口模块塞入 server loader 缓存以支持自引用/循环。加载预算覆盖 ESM 求值。
- `module.rs`：CommonJS `require` 解析目标后检测目标是否为 ESM，若是报 `require cannot load ES module: <spec> (use import instead)`。
- `context.rs` prelude：抽出 `loadBuiltinModule`，`require` 与 ESM 内置包装共享缓存/冻结；暴露内部 `__tessera_esm_builtin` 供 ESM 包装求值（加载完成后清理）。
- `check.rs`：`tessera check` 按 CJS/ESM 双轨语法校验；ESM 入口进一步 `load` + `link` 校验导入路径、内置命名导出与缺失导出。

## 约束

- ESM 文件不提供 `require` / `module.exports`；CommonJS 文件不提供静态 `import`/`export`。
- CommonJS 导入 ESM 仅支持默认导出，不做 CJS 命名导出静态分析。
- 顶层 `await` 受加载阶段预算与现有活动操作限制（不能等待需要请求上下文的 `http`/`app.db`）。
- 动态 `import()` 不在本次范围内。
