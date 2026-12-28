//! Boa context setup, JS prelude, request dispatch, and runtime limits.

use boa_engine::{
    Context, EngineError, JsError, JsNativeError, JsNativeErrorKind, JsResult, JsValue, Script,
    Source, context::ContextBuilder, job::SimpleJobExecutor, js_string,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tessera_proxy::{ProxyTable, ProxyTableBuilder};
use tessera_runtime::{
    RuntimeError, RuntimeRequest, RuntimeResponse, StaticError, StaticFiles, StaticMount,
};
use tessera_template::{RenderBase, TemplateSet};
use time::OffsetDateTime;

use crate::JsConfig;
use crate::JsError as LoadError;
use crate::module::{self, HostState, Phase};
use crate::response::{self, Outcome, ResponseKind, truncate_chars};
use crate::timer::CronSchedule;

const PRELUDE_JS: &str = r###"
(function (global, nativeLog, nativeResolve, nativeDbExec, nativeDbCreate, nativeDbDelete, nativeProxy, nativeLoadBuiltin) {
  var ROUTE_METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
  var routes = {};
  for (var ri = 0; ri < ROUTE_METHODS.length; ri++) {
    routes[ROUTE_METHODS[ri]] = Object.create(null);
  }
  var anyRoutes = Object.create(null);
  var notFoundHandler = null;
  var staticMounts = [];
  var timers = [];
  var timerGeneration = 0;
  var loading = true;
  var generation = 0;
  var responseTag = Symbol("tessera.response");
  var moduleCache = Object.create(null);
  var builtinCache = Object.create(null);
  var app = null;

  function hasOwn(obj, key) {
    return Object.prototype.hasOwnProperty.call(obj, key);
  }

  function deepFreeze(value) {
    if (value !== null && typeof value === "object") {
      var keys = Object.keys(value);
      for (var i = 0; i < keys.length; i++) {
        deepFreeze(value[keys[i]]);
      }
      Object.freeze(value);
    }
    return value;
  }

  function defineReadOnly(obj, key, value) {
    Object.defineProperty(obj, key, {
      value: value,
      writable: false,
      enumerable: true,
      configurable: false
    });
  }

  function errorSummary(err) {
    try {
      if (err !== null && (typeof err === "object" || typeof err === "function")) {
        var name = typeof err.name === "string" ? err.name : "Error";
        var message = typeof err.message === "string" ? err.message : "";
        var text = message ? name + ": " + message : name;
        return text.length > 512 ? text.slice(0, 512) + "..." : text;
      }
      var str = String(err);
      return str.length > 512 ? str.slice(0, 512) + "..." : str;
    } catch (ignored) {
      return "unprintable error";
    }
  }

  function formatConsoleArg(value) {
    if (typeof value === "string") {
      return value;
    }
    if (value === undefined) {
      return "undefined";
    }
    if (value === null) {
      return "null";
    }
    if (typeof value === "number" || typeof value === "boolean" || typeof value === "bigint") {
      return String(value);
    }
    if (typeof value === "symbol") {
      return String(value);
    }
    if (typeof value === "function") {
      return "[Function]";
    }
    try {
      var serialized = JSON.stringify(value);
      return serialized === undefined ? "[object]" : serialized;
    } catch (ignored) {
      return "[object]";
    }
  }

  function consoleWrite(level, args) {
    var parts = [];
    for (var i = 0; i < args.length; i++) {
      parts.push(formatConsoleArg(args[i]));
    }
    var message = parts.join(" ");
    if (message.length > 512) {
      message = message.slice(0, 512) + "...";
    }
    nativeLog(level, message);
  }

  function makeConsole() {
    return {
      log: function () { consoleWrite("log", arguments); },
      info: function () { consoleWrite("info", arguments); },
      warn: function () { consoleWrite("warn", arguments); },
      error: function () { consoleWrite("error", arguments); }
    };
  }

  function validateRoutePath(path) {
    if (typeof path !== "string" || path.length === 0 || path.charAt(0) !== "/") {
      throw new Error("route path must start with /");
    }
    if (path.indexOf("?") !== -1 || path.indexOf("#") !== -1 || path.indexOf("\\") !== -1 ||
        path.indexOf("\0") !== -1 || path.indexOf("..") !== -1) {
      throw new Error("invalid route path");
    }
    if (path === "/api/healthz") {
      throw new Error("reserved route path");
    }
  }

  function registerRoute(method, path, handler) {
    if (!loading) {
      throw new Error("routes must be registered during load");
    }
    validateRoutePath(path);
    if (typeof handler !== "function") {
      throw new TypeError("route handler must be a function");
    }
    var table = method === "ANY" ? anyRoutes : routes[method];
    if (hasOwn(table, path)) {
      throw new Error("duplicate route: " + method + " " + path);
    }
    table[path] = handler;
  }

  function makeRequire(baseDir) {
    return function (spec) {
      if (!loading) {
        throw new Error("require is only available during load");
      }
      if (typeof spec !== "string" || spec.length === 0) {
        throw new TypeError("require path must be a non-empty string");
      }
      if (spec.indexOf("./") !== 0 && spec.indexOf("../") !== 0) {
        if (hasOwn(builtinCache, spec)) {
          return builtinCache[spec];
        }
        var builtin = nativeLoadBuiltin(spec);
        if (builtin === null || (typeof builtin !== "object" && typeof builtin !== "function")) {
          throw new Error("invalid builtin module");
        }
        deepFreeze(builtin);
        builtinCache[spec] = builtin;
        return builtin;
      }
      if (spec.indexOf("\\") !== -1 || spec.indexOf("\0") !== -1 ||
          spec.indexOf("?") !== -1 || spec.indexOf("#") !== -1) {
        throw new Error("invalid require path");
      }
      var info = JSON.parse(nativeResolve(baseDir, spec));
      var key = info.path;
      if (hasOwn(moduleCache, key)) {
        return moduleCache[key].exports;
      }
      var module = { exports: {} };
      moduleCache[key] = module;
      try {
        var fn = new Function(
          "module", "exports", "require", "__filename", "__dirname",
          info.source + "\n//# sourceURL=" + info.path
        );
        var localRequire = makeRequire(info.dir);
        fn.call(module.exports, module, module.exports, localRequire, info.path, info.dir);
      } catch (err) {
        delete moduleCache[key];
        throw err;
      }
      return module.exports;
    };
  }

  function checkStatus(status) {
    if (typeof status !== "number" || !Number.isInteger(status) || status < 200 || status > 599) {
      throw new Error("invalid response status");
    }
    return status;
  }

  function normalizeHeaders(headers) {
    if (headers === undefined || headers === null) {
      return [];
    }
    if (typeof headers !== "object" || Array.isArray(headers)) {
      throw new Error("invalid response headers");
    }
    var names = Object.keys(headers);
    var pairs = [];
    for (var i = 0; i < names.length; i++) {
      var name = names[i];
      var value = headers[name];
      if (typeof value !== "string") {
        throw new Error("invalid response header value");
      }
      pairs.push([name, value]);
    }
    return pairs;
  }

  function makeMarker(tag, kind, status, value, headers) {
    var marker = { kind: kind, status: status, value: value, headers: headers };
    marker[tag] = true;
    return marker;
  }

  function attachContext(ctx) {
    ctx.json = function (status, value, headers) {
      return makeMarker(responseTag, "json", status, value, headers);
    };
    ctx.text = function (status, text, headers) {
      return makeMarker(responseTag, "text", status, text, headers);
    };
    ctx.render = function (template, data, status) {
      if (typeof template !== "string" || template.length === 0) {
        throw new TypeError("template name must be a non-empty string");
      }
      var finalStatus = (status === undefined || status === null) ? 200 : checkStatus(status);
      var payload = data;
      if (payload === undefined || payload === null) {
        payload = {};
      }
      if (typeof payload !== "object" || Array.isArray(payload)) {
        throw new TypeError("render data must be an object");
      }
      var serialized;
      try {
        serialized = JSON.stringify(payload);
      } catch (ignored) {
        throw new Error("failed to serialize render data");
      }
      if (serialized === undefined) {
        throw new Error("failed to serialize render data");
      }
      return makeMarker(
        responseTag, "render", finalStatus,
        { template: template, data: serialized },
        null
      );
    };
  }

  function dbPromise(run) {
    return new Promise(function (resolve, reject) {
      try {
        resolve(run());
      } catch (err) {
        reject(err);
      }
    });
  }

  function makeDbBuilder(table, clauses, args) {
    return {
      where: function (clause) {
        if (typeof clause !== "string") {
          throw new TypeError("where clause must be a string");
        }
        if (clause.replace(/^\s+|\s+$/g, "").length === 0) {
          throw new Error("where clause must not be empty");
        }
        var nextClauses = clauses.slice();
        nextClauses.push(clause);
        var nextArgs = args.slice();
        for (var i = 1; i < arguments.length; i++) {
          nextArgs.push(arguments[i]);
        }
        return makeDbBuilder(table, nextClauses, nextArgs);
      },
      create: function (rows) {
        return dbPromise(function () {
          return nativeDbCreate(table, rows);
        });
      },
      delete: function () {
        return dbPromise(function () {
          return nativeDbDelete(table, clauses, args);
        });
      }
    };
  }

  function buildSuccess(value) {
    if (value === undefined || value === null) {
      return { ok: true, kind: "empty", status: 204, headers: [], body: "" };
    }
    if (typeof value === "object" && value[responseTag] === true) {
      var kind = value.kind;
      var status = checkStatus(value.status);
      var headers = normalizeHeaders(value.headers);
      if (kind === "json") {
        var serialized;
        try {
          serialized = JSON.stringify(value.value);
        } catch (ignored) {
          throw new Error("failed to serialize response");
        }
        if (serialized === undefined) {
          throw new Error("response value is not serializable");
        }
        return { ok: true, kind: "json", status: status, headers: headers, body: serialized };
      }
      if (kind === "text") {
        var textValue = value.value;
        if (textValue === undefined || textValue === null) {
          textValue = "";
        }
        return {
          ok: true,
          kind: "text",
          status: status,
          headers: headers,
          body: String(textValue)
        };
      }
      if (kind === "render") {
        var renderValue = value.value;
        if (renderValue === null || typeof renderValue !== "object" ||
            typeof renderValue.template !== "string" || typeof renderValue.data !== "string") {
          throw new Error("invalid render response");
        }
        return {
          ok: true,
          kind: "render",
          status: status,
          headers: headers,
          template: renderValue.template,
          data: renderValue.data
        };
      }
      throw new Error("invalid response kind");
    }
    var valueType = typeof value;
    if (valueType === "function" || valueType === "symbol" || valueType === "bigint") {
      throw new Error("invalid response value");
    }
    var serializedValue;
    try {
      serializedValue = JSON.stringify(value);
    } catch (ignored) {
      throw new Error("failed to serialize response");
    }
    if (serializedValue === undefined) {
      throw new Error("invalid response value");
    }
    return { ok: true, kind: "json", status: 200, headers: [], body: serializedValue };
  }

  function finishError(gen, err) {
    if (gen !== generation) {
      return;
    }
    global.__tessera_outcome = JSON.stringify({ ok: false, error: errorSummary(err) });
  }

  function finishSuccess(gen, value) {
    if (gen !== generation) {
      return;
    }
    var outcome;
    try {
      outcome = buildSuccess(value);
    } catch (err) {
      finishError(gen, err);
      return;
    }
    if (gen === generation) {
      global.__tessera_outcome = JSON.stringify(outcome);
    }
  }

  function handleResult(gen, result) {
    var then;
    if (result !== null && (typeof result === "object" || typeof result === "function")) {
      try {
        then = result.then;
      } catch (err) {
        finishError(gen, err);
        return "done";
      }
    }
    if (typeof then === "function") {
      try {
        Promise.resolve(result).then(
          function (value) { finishSuccess(gen, value); },
          function (err) { finishError(gen, err); }
        );
      } catch (err) {
        finishError(gen, err);
        return "done";
      }
      return "pending";
    }
    finishSuccess(gen, result);
    return "done";
  }

  function findRoute(method, path) {
    var table = hasOwn(routes, method) ? routes[method] : null;
    if (table !== null && hasOwn(table, path)) {
      return { type: "handler", handler: table[path] };
    }
    if (hasOwn(anyRoutes, path)) {
      return { type: "handler", handler: anyRoutes[path] };
    }
    var allowed = [];
    for (var i = 0; i < ROUTE_METHODS.length; i++) {
      var candidate = ROUTE_METHODS[i];
      if (hasOwn(routes[candidate], path)) {
        allowed.push(candidate);
      }
    }
    if (allowed.length > 0) {
      return { type: "method-not-allowed", allow: allowed.join(", ") };
    }
    if (path === "/api" || path.indexOf("/api/") === 0) {
      return { type: "api-not-found" };
    }
    return { type: "not-found" };
  }

  function finishTimerError(gen, err) {
    if (gen !== timerGeneration) {
      return;
    }
    global.__tessera_timer_outcome = JSON.stringify({ ok: false, error: errorSummary(err) });
  }

  function finishTimerSuccess(gen) {
    if (gen !== timerGeneration) {
      return;
    }
    global.__tessera_timer_outcome = JSON.stringify({ ok: true });
  }

  function handleTimerResult(gen, result) {
    var then;
    if (result !== null && (typeof result === "object" || typeof result === "function")) {
      try {
        then = result.then;
      } catch (err) {
        finishTimerError(gen, err);
        return "done";
      }
    }
    if (typeof then === "function") {
      try {
        Promise.resolve(result).then(
          function () { finishTimerSuccess(gen); },
          function (err) { finishTimerError(gen, err); }
        );
      } catch (err) {
        finishTimerError(gen, err);
        return "done";
      }
      return "pending";
    }
    finishTimerSuccess(gen);
    return "done";
  }

  function runTimer(index) {
    timerGeneration += 1;
    var gen = timerGeneration;
    global.__tessera_timer_outcome = null;
    var timer = timers[index];
    if (timer === undefined) {
      finishTimerError(gen, new Error("timer not found"));
      return "done";
    }
    var result;
    try {
      result = timer.handler();
    } catch (err) {
      finishTimerError(gen, err);
      return "done";
    }
    return handleTimerResult(gen, result);
  }

  function dispatch(method, path, ctxJson) {
    generation += 1;
    var gen = generation;
    global.__tessera_outcome = null;

    var ctx;
    try {
      ctx = JSON.parse(ctxJson);
      attachContext(ctx);
    } catch (err) {
      finishError(gen, err);
      return "done";
    }

    try {
      var route = findRoute(String(method).toUpperCase(), path);
      if (route.type === "handler") {
        var result;
        try {
          result = route.handler(ctx);
        } catch (err) {
          finishError(gen, err);
          return "done";
        }
        return handleResult(gen, result);
      }
      if (route.type === "method-not-allowed") {
        finishSuccess(gen, makeMarker(
          responseTag, "json", 405,
          { ok: false, error: "方法不允许" },
          { "Allow": route.allow }
        ));
        return "done";
      }
      if (route.type === "api-not-found") {
        finishSuccess(gen, makeMarker(
          responseTag, "json", 404,
          { ok: false, error: "接口不存在" },
          null
        ));
        return "done";
      }
      if (route.type === "not-found") {
        return "fallback";
      }
      finishError(gen, new Error("invalid route state"));
      return "done";
    } catch (err) {
      finishError(gen, err);
      return "done";
    }
  }

  function dispatchNotFound(ctxJson) {
    generation += 1;
    var gen = generation;
    global.__tessera_outcome = null;
    var ctx;
    try {
      ctx = JSON.parse(ctxJson);
      attachContext(ctx);
    } catch (err) {
      finishError(gen, err);
      return "done";
    }
    try {
      var method = String(ctx.method || "").toUpperCase();
      if ((method === "GET" || method === "HEAD") && notFoundHandler !== null) {
        var result;
        try {
          result = notFoundHandler(ctx);
        } catch (err) {
          finishError(gen, err);
          return "done";
        }
        return handleResult(gen, result);
      }
      return "static404";
    } catch (err) {
      finishError(gen, err);
      return "done";
    }
  }

  function proxyValueTypeError(path) {
    return new Error(path + " 包含不支持的值类型（仅支持纯配置值，不支持函数等）");
  }

  function validateProxyConfigValue(value, path, depth, state) {
    if (depth > 64) {
      throw new Error(path + " 嵌套过深或包含循环引用");
    }
    state.nodes += 1;
    if (state.nodes > 10000) {
      throw new Error(path + " 配置项过多");
    }
    if (value === null) {
      return;
    }
    var valueType = typeof value;
    if (valueType === "string" || valueType === "boolean") {
      return;
    }
    if (valueType === "number") {
      if (!Number.isFinite(value)) {
        throw proxyValueTypeError(path);
      }
      return;
    }
    if (valueType !== "object") {
      throw proxyValueTypeError(path);
    }
    if (state.stack.indexOf(value) !== -1) {
      throw new Error(path + " 嵌套过深或包含循环引用");
    }
    state.stack.push(value);
    try {
      if (Array.isArray(value)) {
        for (var i = 0; i < value.length; i++) {
          validateProxyConfigValue(value[i], path + "[" + i + "]", depth + 1, state);
        }
      } else {
        var keys = Object.keys(value);
        for (var k = 0; k < keys.length; k++) {
          var key = keys[k];
          validateProxyConfigValue(value[key], path + "." + key, depth + 1, state);
        }
      }
    } finally {
      state.stack.pop();
    }
  }

  function boot(configJson) {
    var config = JSON.parse(configJson);
    app = {};
    defineReadOnly(app, "baseURL", config.baseURL);
    defineReadOnly(app, "assetVersion", config.assetVersion);
    var settings = config.settings;
    if (settings === null || settings === undefined || typeof settings !== "object") {
      settings = {};
    }
    defineReadOnly(app, "settings", deepFreeze(settings));

    if (config.hasDatabase === true) {
      defineReadOnly(app, "db", {
        exec: function (sql) {
          var args = [];
          for (var di = 1; di < arguments.length; di++) {
            args.push(arguments[di]);
          }
          return dbPromise(function () {
            return nativeDbExec(sql, args);
          });
        },
        table: function (name) {
          return makeDbBuilder(name, [], []);
        }
      });
    }

    for (var i = 0; i < ROUTE_METHODS.length; i++) {
      (function (method) {
        app[method.toLowerCase()] = function (path, handler) {
          registerRoute(method, path, handler);
        };
      })(ROUTE_METHODS[i]);
    }
    app.any = function (path, handler) {
      registerRoute("ANY", path, handler);
    };
    app.notFound = function (handler) {
      if (!loading) {
        throw new Error("notFound handler must be registered during load");
      }
      if (typeof handler !== "function") {
        throw new TypeError("notFound handler must be a function");
      }
      if (notFoundHandler !== null) {
        throw new Error("duplicate notFound handler");
      }
      notFoundHandler = handler;
    };
    app.static = function (prefix, dir) {
      if (!loading) {
        throw new Error("static mounts must be registered during load");
      }
      if (typeof prefix !== "string" || typeof dir !== "string") {
        throw new TypeError("app.static requires string prefix and dir");
      }
      staticMounts.push({ prefix: prefix, dir: dir });
    };
    app.every = function (ms, handler) {
      if (!loading) {
        throw new Error("timers must be registered during load");
      }
      if (typeof ms !== "number" || !Number.isFinite(ms) || !Number.isInteger(ms) || ms < 1) {
        throw new TypeError("every interval must be an integer >= 1");
      }
      if (typeof handler !== "function") {
        throw new TypeError("timer handler must be a function");
      }
      timers.push({ info: { kind: "every", ms: ms }, handler: handler });
    };
    app.cron = function (expr, handler) {
      if (!loading) {
        throw new Error("timers must be registered during load");
      }
      if (typeof expr !== "string") {
        throw new TypeError("cron expression must be a string");
      }
      if (typeof handler !== "function") {
        throw new TypeError("timer handler must be a function");
      }
      timers.push({ info: { kind: "cron", expr: expr }, handler: handler });
    };
    app.proxy = function (pattern, config) {
      if (!loading) {
        throw new Error("代理规则必须在加载阶段注册");
      }
      if (typeof pattern !== "string") {
        throw new TypeError("app.proxy 需要 pattern 与配置对象");
      }
      if (config === null || typeof config !== "object" || Array.isArray(config)) {
        throw new TypeError("app.proxy 配置必须是对象");
      }
      validateProxyConfigValue(config, "app.proxy 配置", 0, { nodes: 0, stack: [] });
      var raw;
      try {
        raw = JSON.stringify(config);
      } catch (err) {
        throw new Error("app.proxy 配置序列化失败");
      }
      if (typeof raw !== "string") {
        throw new Error("app.proxy 配置序列化失败");
      }
      nativeProxy(pattern, raw);
    };

    global.app = app;
    global.console = makeConsole();
    global.__tessera_dispatch = dispatch;
    global.__tessera_dispatch_not_found = dispatchNotFound;
    global.__tessera_make_require = makeRequire;
    global.__tessera_static_mounts = function () {
      return JSON.stringify(staticMounts);
    };
    global.__tessera_timers_info = function () {
      var list = [];
      for (var ti = 0; ti < timers.length; ti++) {
        list.push(timers[ti].info);
      }
      return JSON.stringify(list);
    };
    global.__tessera_run_timer = runTimer;
    global.__tessera_finish_load = function () {
      loading = false;
      global.__tessera_loading = false;
    };
    global.__tessera_loading = true;
    global.__tessera_outcome = null;
    try {
      delete global.__tessera_boot;
    } catch (ignored) {}
  }

  global.__tessera_boot = boot;
})(globalThis, __tessera_native_log, __tessera_native_resolve_module,
   __tessera_native_db_exec, __tessera_native_db_create, __tessera_native_db_delete,
   __tessera_native_proxy, __tessera_load_builtin);
delete globalThis.__tessera_native_log;
delete globalThis.__tessera_native_resolve_module;
delete globalThis.__tessera_native_db_exec;
delete globalThis.__tessera_native_db_create;
delete globalThis.__tessera_native_db_delete;
delete globalThis.__tessera_native_proxy;
delete globalThis.__tessera_load_builtin;
"###;

#[derive(Debug, Clone)]
enum TimerSchedule {
    Every(Duration),
    Cron(CronSchedule),
}

struct Timer {
    js_index: usize,
    schedule: TimerSchedule,
    next_due: Instant,
}

pub(crate) struct JsEngine {
    context: Context,
    executor: Rc<SimpleJobExecutor>,
    config: JsConfig,
    templates: TemplateSet,
    static_files: Option<StaticFiles>,
    timers: Vec<Timer>,
    proxy_builder: Rc<RefCell<Option<ProxyTableBuilder>>>,
}

enum JobRunOutcome {
    Completed,
    TimedOut,
}

struct DeadlineGuard {
    timed_out: Arc<AtomicBool>,
    reset_stop: Option<Box<dyn Fn()>>,
    cancel: Option<mpsc::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

impl DeadlineGuard {
    fn new<F>(set_stop: F, deadline: Instant) -> Self
    where
        F: Fn(bool) + Clone + Send + 'static,
    {
        let timed_out = Arc::new(AtomicBool::new(false));
        let now = Instant::now();
        if now >= deadline {
            timed_out.store(true, Ordering::SeqCst);
            set_stop(true);
            let reset = set_stop.clone();
            return Self {
                timed_out,
                reset_stop: Some(Box::new(move || reset(false))),
                cancel: None,
                handle: None,
            };
        }

        let remaining = deadline.saturating_duration_since(now);
        let (cancel_tx, cancel_rx) = mpsc::channel::<()>();
        let timed_out_thread = timed_out.clone();
        let set_stop_thread = set_stop.clone();
        let handle = std::thread::Builder::new()
            .name("tessera-js-deadline".to_string())
            .spawn(move || {
                if let Err(RecvTimeoutError::Timeout) = cancel_rx.recv_timeout(remaining) {
                    timed_out_thread.store(true, Ordering::SeqCst);
                    set_stop_thread(true);
                }
            })
            .ok();
        Self {
            timed_out,
            reset_stop: Some(Box::new(move || set_stop(false))),
            cancel: Some(cancel_tx),
            handle,
        }
    }

    fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::SeqCst)
    }

    fn finish(&mut self) -> bool {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if let Some(reset) = self.reset_stop.take() {
            reset();
        }
        self.timed_out.load(Ordering::SeqCst)
    }
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn deadline_reached(now: Instant, deadline: Instant) -> bool {
    now >= deadline
}

fn deadline_passed(deadline: Instant) -> bool {
    deadline_reached(Instant::now(), deadline)
}

fn load_timeout_error(site_id: &str) -> LoadError {
    tracing::error!(site = %site_id, "js load timed out");
    LoadError::Runtime("load timed out".to_string())
}

impl JsEngine {
    pub(crate) fn load(config: JsConfig) -> Result<Self, LoadError> {
        let (root, entry_path, source) = module::load_entry(&config.site_dir)?;
        let template_deadline = Instant::now() + config.runtime_timeout;
        let templates = TemplateSet::load(&config.site_dir)
            .map_err(|err| LoadError::Load(format!("failed to load templates: {err}")))?;
        if deadline_passed(template_deadline) {
            return Err(load_timeout_error(&config.site_id));
        }
        let executor = Rc::new(SimpleJobExecutor::new());
        let context = ContextBuilder::new()
            .job_executor(executor.clone())
            .build()
            .map_err(|err| {
                LoadError::Load(format!("failed to create js context: {}", error_text(&err)))
            })?;
        let proxy_builder = Rc::new(RefCell::new(Some(ProxyTableBuilder::new(
            config.site_id.clone(),
        ))));
        let mut engine = Self {
            context,
            executor,
            config,
            templates,
            static_files: None,
            timers: Vec::new(),
            proxy_builder,
        };
        engine.configure_limits();

        module::install_natives(&mut engine.context).map_err(|err| {
            LoadError::Load(format!(
                "failed to install host functions: {}",
                error_text(&err)
            ))
        })?;
        let _ = engine.context.insert_data(HostState::new(
            engine.config.site_id.clone(),
            root.clone(),
            Phase::Loading,
            engine.config.database.clone(),
            engine.proxy_builder.clone(),
        ));
        engine.eval_prelude()?;
        engine.boot(&root, &entry_path)?;
        // Site load budget covers entry evaluation, registration collection and
        // the final post-load job drain (host prelude/boot are fixed overhead).
        let deadline = Instant::now() + engine.config.runtime_timeout;
        engine.run_entry(&source, &entry_path, &root, deadline)?;
        engine.static_files = match engine.collect_static_mounts() {
            Ok(files) => files,
            Err(err) => {
                if deadline_passed(deadline) {
                    return Err(load_timeout_error(&engine.config.site_id));
                }
                return Err(err);
            }
        };
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&engine.config.site_id));
        }
        engine.timers = match engine.collect_timers() {
            Ok(timers) => timers,
            Err(err) => {
                if deadline_passed(deadline) {
                    return Err(load_timeout_error(&engine.config.site_id));
                }
                return Err(err);
            }
        };
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&engine.config.site_id));
        }

        if let Some(state) = engine.context.get_data::<HostState>() {
            state.phase.set(Phase::Ready);
            state.route.borrow_mut().clear();
        }
        if let Err(err) = engine.eval_raw("__tessera_finish_load()") {
            if deadline_passed(deadline) {
                return Err(load_timeout_error(&engine.config.site_id));
            }
            return Err(engine.classify_load_error(&err));
        }
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&engine.config.site_id));
        }
        Ok(engine)
    }

    pub(crate) fn take_proxy_table(&mut self) -> Arc<ProxyTable> {
        let builder = self
            .proxy_builder
            .borrow_mut()
            .take()
            .expect("proxy builder is available after load");
        builder.finish()
    }

    fn eval_prelude(&mut self) -> Result<(), LoadError> {
        self.eval_raw(PRELUDE_JS)
            .map(|_| ())
            .map_err(|err| self.classify_load_error(&err))
    }

    fn boot(&mut self, root: &Path, entry_path: &Path) -> Result<(), LoadError> {
        let root_dir = module::path_to_string(root).map_err(LoadError::Load)?;
        let root_path = module::path_to_string(entry_path).map_err(LoadError::Load)?;
        let boot_config = serde_json::json!({
            "baseURL": self.config.base_url,
            "assetVersion": self.config.asset_version,
            "settings": self.config.settings,
            "rootDir": root_dir,
            "rootPath": root_path,
            "hasDatabase": self.config.database.is_some(),
        });
        let code = format!(
            "__tessera_boot({})",
            js_string_literal(&boot_config.to_string())
        );
        self.eval_raw(&code)
            .map(|_| ())
            .map_err(|err| self.classify_load_error(&err))
    }

    fn run_entry(
        &mut self,
        source: &str,
        entry_path: &Path,
        root: &Path,
        deadline: Instant,
    ) -> Result<(), LoadError> {
        let dir_literal = module::path_to_string(root)
            .map_err(LoadError::Load)
            .map(|dir| js_string_literal(&dir))?;
        let path_literal = module::path_to_string(entry_path)
            .map_err(LoadError::Load)
            .map(|path| js_string_literal(&path))?;
        let script = format!(
            "(function () {{\n  var module = {{ exports: {{}} }};\n  var exports = module.exports;\n  var require = __tessera_make_require({dir_literal});\n  (function (module, exports, require, __filename, __dirname) {{\n{source}\n  }})(module, exports, require, {path_literal}, {dir_literal});\n}})();\n"
        );
        if let Err(err) = self.eval_raw(&script) {
            if deadline_passed(deadline) {
                return Err(load_timeout_error(&self.config.site_id));
            }
            return Err(self.classify_load_error(&err));
        }
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&self.config.site_id));
        }
        match self.run_jobs_until(deadline) {
            Ok(JobRunOutcome::Completed) => {
                if deadline_passed(deadline) {
                    Err(load_timeout_error(&self.config.site_id))
                } else {
                    Ok(())
                }
            }
            Ok(JobRunOutcome::TimedOut) => Err(load_timeout_error(&self.config.site_id)),
            Err(err) => {
                if deadline_passed(deadline) {
                    Err(load_timeout_error(&self.config.site_id))
                } else {
                    Err(self.classify_load_error(&err))
                }
            }
        }
    }

    fn run_jobs_until(&mut self, deadline: Instant) -> JsResult<JobRunOutcome> {
        if deadline_passed(deadline) {
            return Ok(JobRunOutcome::TimedOut);
        }
        let stop = self.executor.get_cancellation_token();
        let mut guard = DeadlineGuard::new(
            move |value: bool| stop.store(value, Ordering::SeqCst),
            deadline,
        );
        let result = self.context.run_jobs();
        let timed_out = guard.finish();
        match result {
            Ok(()) => {
                if timed_out || deadline_passed(deadline) {
                    Ok(JobRunOutcome::TimedOut)
                } else {
                    Ok(JobRunOutcome::Completed)
                }
            }
            Err(err) => {
                if timed_out {
                    Ok(JobRunOutcome::TimedOut)
                } else {
                    Err(err)
                }
            }
        }
    }

    fn timeout_failure(&self, route: &str) -> RuntimeError {
        tracing::error!(
            site = %self.config.site_id,
            route = %route,
            error = "timeout",
            "js request timed out"
        );
        RuntimeError::Timeout
    }

    fn classify_load_error(&mut self, err: &JsError) -> LoadError {
        if is_runtime_limit_error(err) {
            return LoadError::Runtime("load timed out".to_string());
        }
        let summary = truncate_chars(&err.to_string(), 512);
        if self.is_syntax_error(err) {
            LoadError::Syntax(summary)
        } else {
            LoadError::Load(summary)
        }
    }

    fn is_syntax_error(&mut self, err: &JsError) -> bool {
        if let Some(native) = err.as_native()
            && matches!(native.kind(), JsNativeErrorKind::Syntax)
        {
            return true;
        }
        if let Some(value) = err.as_opaque()
            && let Some(obj) = value.as_object()
            && let Ok(name) = obj.get(js_string!("name"), &mut self.context)
            && let Some(name_str) = name.as_string()
            && name_str.to_std_string_lossy() == "SyntaxError"
        {
            return true;
        }
        err.to_string().starts_with("SyntaxError")
    }

    fn configure_limits(&mut self) {
        let raw_limit = self.config.runtime_timeout.as_millis().saturating_mul(1000);
        let loop_limit = raw_limit.clamp(10_000, 50_000_000) as u64;
        let limits = self.context.runtime_limits_mut();
        limits.set_loop_iteration_limit(loop_limit);
        limits.set_recursion_limit(512);
        limits.set_stack_size_limit(1024 * 10);
    }

    fn eval_raw(&mut self, code: &str) -> JsResult<JsValue> {
        let script = Script::parse(Source::from_bytes(code), None, &mut self.context)?;
        script.evaluate(&mut self.context)
    }

    fn eval_string(&mut self, code: &str) -> Result<String, LoadError> {
        let value = match self.eval_raw(code) {
            Ok(value) => value,
            Err(err) => return Err(self.classify_load_error(&err)),
        };
        match value.as_string() {
            Some(text) => Ok(text.to_std_string_lossy()),
            None => Err(LoadError::Load(format!(
                "js call {code} did not return a string"
            ))),
        }
    }

    fn collect_static_mounts(&mut self) -> Result<Option<StaticFiles>, LoadError> {
        let raw = self.eval_string("__tessera_static_mounts()")?;
        let value: Value = serde_json::from_str(&raw)
            .map_err(|err| LoadError::Load(format!("invalid static mounts: {err}")))?;
        let items = value
            .as_array()
            .ok_or_else(|| LoadError::Load("static mounts are not a list".to_string()))?;
        let mut mounts = Vec::with_capacity(items.len());
        for item in items {
            let prefix = item
                .get("prefix")
                .and_then(Value::as_str)
                .ok_or_else(|| LoadError::Load("static mount is missing prefix".to_string()))?;
            let dir = item
                .get("dir")
                .and_then(Value::as_str)
                .ok_or_else(|| LoadError::Load("static mount is missing dir".to_string()))?;
            mounts.push(StaticMount {
                prefix: prefix.to_string(),
                dir: dir.to_string(),
            });
        }
        if mounts.is_empty() {
            return Ok(None);
        }
        StaticFiles::new(&self.config.site_dir, &mounts)
            .map(Some)
            .map_err(|err| LoadError::Load(format!("failed to configure static files: {err}")))
    }

    fn collect_timers(&mut self) -> Result<Vec<Timer>, LoadError> {
        let raw = self.eval_string("__tessera_timers_info()")?;
        let value: Value = serde_json::from_str(&raw)
            .map_err(|err| LoadError::Load(format!("invalid timers: {err}")))?;
        let items = value
            .as_array()
            .ok_or_else(|| LoadError::Load("timers are not a list".to_string()))?;
        let now_local = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
        let now_utc_ts = OffsetDateTime::now_utc().unix_timestamp();
        let now_instant = Instant::now();
        let mut timers = Vec::with_capacity(items.len());
        for (js_index, item) in items.iter().enumerate() {
            let kind = item
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| LoadError::Load("timer is missing kind".to_string()))?;
            let (schedule, next_due) = match kind {
                "every" => {
                    let ms = item
                        .get("ms")
                        .and_then(Value::as_f64)
                        .ok_or_else(|| LoadError::Load("every timer is missing ms".to_string()))?;
                    if !ms.is_finite() || ms.fract() != 0.0 || ms < 1.0 || ms >= u64::MAX as f64 {
                        return Err(LoadError::Load(format!("invalid every interval: {ms}")));
                    }
                    let interval = Duration::from_millis(ms as u64);
                    let next_due = now_instant.checked_add(interval).ok_or_else(|| {
                        LoadError::Load("every timer interval is too large".to_string())
                    })?;
                    (TimerSchedule::Every(interval), next_due)
                }
                "cron" => {
                    let expr = item
                        .get("expr")
                        .and_then(Value::as_str)
                        .ok_or_else(|| LoadError::Load("cron timer is missing expr".to_string()))?;
                    let schedule = CronSchedule::parse(expr).map_err(|err| {
                        LoadError::Load(format!("invalid cron expression {expr:?}: {err}"))
                    })?;
                    let next = schedule.next_after(now_local).ok_or_else(|| {
                        LoadError::Load(format!(
                            "cron expression has no upcoming occurrence: {expr:?}"
                        ))
                    })?;
                    let delta = next.unix_timestamp().saturating_sub(now_utc_ts);
                    let wait = Duration::from_secs(delta.max(0) as u64);
                    let next_due = now_instant.checked_add(wait).ok_or_else(|| {
                        LoadError::Load("cron timer wait is too large".to_string())
                    })?;
                    (TimerSchedule::Cron(schedule), next_due)
                }
                other => {
                    return Err(LoadError::Load(format!("unknown timer kind: {other}")));
                }
            };
            timers.push(Timer {
                js_index,
                schedule,
                next_due,
            });
        }
        Ok(timers)
    }

    pub(crate) fn next_timer_deadline(&self) -> Option<Instant> {
        self.timers.iter().map(|timer| timer.next_due).min()
    }

    pub(crate) fn run_due_timers(&mut self) {
        let now = Instant::now();
        let due_indices: Vec<usize> = self
            .timers
            .iter()
            .enumerate()
            .filter(|(_, timer)| timer.next_due <= now)
            .map(|(index, _)| index)
            .collect();
        for index in due_indices {
            let Some(timer) = self.timers.get(index) else {
                continue;
            };
            let js_index = timer.js_index;
            let schedule = timer.schedule.clone();
            self.run_timer(js_index);
            let after = Instant::now();
            let next_due = match schedule {
                TimerSchedule::Every(interval) => after.checked_add(interval),
                TimerSchedule::Cron(schedule) => next_cron_due(&schedule, after),
            };
            if let Some(next_due) = next_due
                && let Some(timer) = self.timers.get_mut(index)
            {
                timer.next_due = next_due;
            }
        }
    }

    fn run_timer(&mut self, js_index: usize) {
        self.set_route(&format!("timer:{js_index}"));
        self.configure_limits();
        let deadline = Instant::now() + self.config.runtime_timeout;
        let code = format!("__tessera_run_timer({js_index})");
        let value = match self.eval_raw(&code) {
            Ok(value) => {
                if deadline_passed(deadline) {
                    self.log_timer_error(js_index, "timeout");
                    return;
                }
                value
            }
            Err(err) => {
                let summary = if is_runtime_limit_error(&err) || deadline_passed(deadline) {
                    "timeout".to_string()
                } else {
                    truncate_chars(&err.to_string(), 512)
                };
                self.log_timer_error(js_index, &summary);
                return;
            }
        };
        let state = match value.as_string() {
            Some(state) => state.to_std_string_lossy(),
            None => {
                self.log_timer_error(js_index, "timer returned an invalid state");
                return;
            }
        };
        if deadline_passed(deadline) {
            self.log_timer_error(js_index, "timeout");
            return;
        }
        match state.as_str() {
            "done" => self.report_timer_outcome(js_index, deadline),
            "pending" => self.drive_timer_pending(deadline, js_index),
            other => self.log_timer_error(js_index, &format!("unknown timer state: {other}")),
        }
    }

    fn drive_timer_pending(&mut self, deadline: Instant, js_index: usize) {
        if deadline_passed(deadline) {
            self.log_timer_error(js_index, "timeout");
            return;
        }
        let stop = self.executor.get_cancellation_token();
        let guard = DeadlineGuard::new(
            move |value: bool| stop.store(value, Ordering::SeqCst),
            deadline,
        );
        loop {
            if guard.timed_out() || deadline_passed(deadline) {
                self.log_timer_error(js_index, "timeout");
                return;
            }
            let run_result = self.context.run_jobs();
            if guard.timed_out() || deadline_passed(deadline) {
                self.log_timer_error(js_index, "timeout");
                return;
            }
            if let Err(err) = run_result {
                let summary = if is_runtime_limit_error(&err) {
                    "timeout".to_string()
                } else {
                    truncate_chars(&err.to_string(), 512)
                };
                self.log_timer_error(js_index, &summary);
                return;
            }
            match self.read_timer_outcome() {
                Ok(Some(raw)) => {
                    if guard.timed_out() || deadline_passed(deadline) {
                        self.log_timer_error(js_index, "timeout");
                        return;
                    }
                    self.report_timer_outcome_raw(js_index, &raw);
                    return;
                }
                Ok(None) => {}
                Err(err) => {
                    self.log_timer_error(js_index, &truncate_chars(&err.to_string(), 512));
                    return;
                }
            }
            let now = Instant::now();
            if guard.timed_out() || deadline_reached(now, deadline) {
                self.log_timer_error(js_index, "timeout");
                return;
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(Duration::from_millis(1)));
        }
    }

    fn read_timer_outcome(&mut self) -> JsResult<Option<String>> {
        self.read_outcome_global("__tessera_timer_outcome")
    }

    fn report_timer_outcome(&mut self, js_index: usize, deadline: Instant) {
        if deadline_passed(deadline) {
            self.log_timer_error(js_index, "timeout");
            return;
        }
        match self.read_timer_outcome() {
            Ok(Some(raw)) => {
                if deadline_passed(deadline) {
                    self.log_timer_error(js_index, "timeout");
                    return;
                }
                self.report_timer_outcome_raw(js_index, &raw);
            }
            Ok(None) => self.log_timer_error(js_index, "timer completed without an outcome"),
            Err(err) => {
                if deadline_passed(deadline) {
                    self.log_timer_error(js_index, "timeout");
                } else {
                    self.log_timer_error(js_index, &truncate_chars(&err.to_string(), 512));
                }
            }
        }
    }

    fn report_timer_outcome_raw(&self, js_index: usize, raw: &str) {
        let outcome: Value = match serde_json::from_str(raw) {
            Ok(value) => value,
            Err(_) => {
                self.log_timer_error(js_index, "timer returned an invalid outcome");
                return;
            }
        };
        if outcome.get("ok").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let error = outcome
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        self.log_timer_error(js_index, error);
    }

    fn log_timer_error(&self, js_index: usize, error: &str) {
        tracing::error!(
            site = %self.config.site_id,
            timer = js_index,
            error = %truncate_chars(error, 512),
            "js timer failed"
        );
    }

    fn set_route(&self, route: &str) {
        if let Some(state) = self.context.get_data::<HostState>() {
            *state.route.borrow_mut() = route.to_string();
        }
    }

    pub(crate) fn handle(&mut self, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError> {
        let method = req.method.as_str().to_ascii_uppercase();
        let path = req.uri.path().to_string();
        let route_label = format!("{method} {path}");
        let is_api = path == "/api" || path.starts_with("/api/");
        self.set_route(&route_label);
        self.configure_limits();
        let deadline = Instant::now() + self.config.runtime_timeout;

        let ctx_json = build_ctx_json(&req);
        let code = format!(
            "__tessera_dispatch({}, {}, {})",
            js_string_literal(&method),
            js_string_literal(&path),
            js_string_literal(&ctx_json)
        );

        let dispatch_value = match self.eval_raw(&code) {
            Ok(value) => {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(&route_label));
                }
                value
            }
            Err(err) => {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(&route_label));
                }
                return self.handle_eval_error(err, is_api, &route_label);
            }
        };
        let mut state = match self.parse_state(dispatch_value, &route_label) {
            Some(state) => state,
            None => return Ok(response::handler_error_response(is_api)),
        };
        if state == "fallback" {
            if let Some(resp) = self.serve_static(&req, &route_label) {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(&route_label));
                }
                return Ok(resp);
            }
            if deadline_passed(deadline) {
                return Err(self.timeout_failure(&route_label));
            }
            let not_found_code = format!(
                "__tessera_dispatch_not_found({})",
                js_string_literal(&ctx_json)
            );
            let not_found_value = match self.eval_raw(&not_found_code) {
                Ok(value) => {
                    if deadline_passed(deadline) {
                        return Err(self.timeout_failure(&route_label));
                    }
                    value
                }
                Err(err) => {
                    if deadline_passed(deadline) {
                        return Err(self.timeout_failure(&route_label));
                    }
                    return self.handle_eval_error(err, is_api, &route_label);
                }
            };
            state = match self.parse_state(not_found_value, &route_label) {
                Some(state) => state,
                None => return Ok(response::handler_error_response(is_api)),
            };
            if state == "static404" {
                let resp = self.serve_static_404(&req, is_api, &route_label)?;
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(&route_label));
                }
                return Ok(resp);
            }
        }
        if state == "pending" {
            return self.drive_pending(deadline, is_api, &route_label, &path);
        }
        if state != "done" {
            tracing::error!(
                site = %self.config.site_id,
                route = %route_label,
                "js dispatch returned an unknown state"
            );
            return Ok(response::handler_error_response(is_api));
        }
        self.finish_from_outcome(is_api, &route_label, &path, deadline)
    }

    fn parse_state(&self, value: JsValue, route: &str) -> Option<String> {
        match value.as_string() {
            Some(state) => Some(state.to_std_string_lossy()),
            None => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    "js dispatch returned an invalid state"
                );
                None
            }
        }
    }

    fn serve_static(&self, req: &RuntimeRequest, route: &str) -> Option<RuntimeResponse> {
        let static_files = self.static_files.as_ref()?;
        let max_bytes = u64::try_from(self.config.max_response_body).ok();
        match static_files.serve_with_limit(req, max_bytes) {
            Ok(Some(resp)) => {
                if resp.body.len() > self.config.max_response_body {
                    tracing::error!(
                        site = %self.config.site_id,
                        route = %route,
                        "js static response body exceeded limit"
                    );
                    return Some(response::handler_error_response(false));
                }
                Some(resp)
            }
            Ok(None) => None,
            Err(StaticError::TooLarge(_)) => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    "js static response body exceeded limit"
                );
                Some(response::handler_error_response(false))
            }
            Err(err) => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    error = %truncate_chars(&err.to_string(), 300),
                    "static file serving failed"
                );
                Some(response::handler_error_response(false))
            }
        }
    }

    fn serve_static_404(
        &self,
        req: &RuntimeRequest,
        is_api: bool,
        route: &str,
    ) -> Result<RuntimeResponse, RuntimeError> {
        if let Some(static_files) = self.static_files.as_ref() {
            let max_bytes = u64::try_from(self.config.max_response_body).ok();
            match static_files.serve_404(req, max_bytes) {
                Ok(Some(resp)) => {
                    if resp.body.len() > self.config.max_response_body {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            "js static 404 response body exceeded limit"
                        );
                        return Ok(response::handler_error_response(is_api));
                    }
                    return Ok(resp);
                }
                Ok(None) => {}
                Err(StaticError::TooLarge(_)) => {
                    tracing::error!(
                        site = %self.config.site_id,
                        route = %route,
                        "js static 404 response body exceeded limit"
                    );
                    return Ok(response::handler_error_response(is_api));
                }
                Err(err) => {
                    tracing::error!(
                        site = %self.config.site_id,
                        route = %route,
                        error = %truncate_chars(&err.to_string(), 300),
                        "static 404 file serving failed"
                    );
                    return Ok(response::handler_error_response(is_api));
                }
            }
        }
        Ok(response::not_found_response())
    }

    fn drive_pending(
        &mut self,
        deadline: Instant,
        is_api: bool,
        route: &str,
        path: &str,
    ) -> Result<RuntimeResponse, RuntimeError> {
        if Instant::now() >= deadline {
            return Err(self.timeout_failure(route));
        }
        let stop = self.executor.get_cancellation_token();
        let guard = DeadlineGuard::new(
            move |value: bool| stop.store(value, Ordering::SeqCst),
            deadline,
        );
        loop {
            if guard.timed_out() || Instant::now() >= deadline {
                return Err(self.timeout_failure(route));
            }
            let run_result = self.context.run_jobs();
            if guard.timed_out() || Instant::now() >= deadline {
                return Err(self.timeout_failure(route));
            }
            if let Err(err) = run_result {
                return self.handle_eval_error(err, is_api, route);
            }
            match self.read_outcome() {
                Ok(Some(raw)) => {
                    if guard.timed_out() || deadline_passed(deadline) {
                        return Err(self.timeout_failure(route));
                    }
                    return self.finish_from_outcome_raw(&raw, is_api, route, path, deadline);
                }
                Ok(None) => {}
                Err(err) => {
                    if guard.timed_out() || deadline_passed(deadline) {
                        return Err(self.timeout_failure(route));
                    }
                    return self.handle_eval_error(err, is_api, route);
                }
            }
            let now = Instant::now();
            if guard.timed_out() || deadline_reached(now, deadline) {
                return Err(self.timeout_failure(route));
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(Duration::from_millis(1)));
        }
    }

    fn read_outcome(&mut self) -> JsResult<Option<String>> {
        self.read_outcome_global("__tessera_outcome")
    }

    fn read_outcome_global(&mut self, name: &str) -> JsResult<Option<String>> {
        let value = self.eval_raw(name)?;
        if value.is_null() || value.is_undefined() {
            return Ok(None);
        }
        if let Some(text) = value.as_string() {
            return Ok(Some(text.to_std_string_lossy()));
        }
        Err(JsNativeError::error()
            .with_message("invalid js outcome value")
            .into())
    }

    fn finish_from_outcome(
        &mut self,
        is_api: bool,
        route: &str,
        path: &str,
        deadline: Instant,
    ) -> Result<RuntimeResponse, RuntimeError> {
        if deadline_passed(deadline) {
            return Err(self.timeout_failure(route));
        }
        match self.read_outcome() {
            Ok(Some(raw)) => {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(route));
                }
                self.finish_from_outcome_raw(&raw, is_api, route, path, deadline)
            }
            Ok(None) => {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(route));
                }
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    "js handler completed without an outcome"
                );
                Ok(response::handler_error_response(is_api))
            }
            Err(err) => {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(route));
                }
                self.handle_eval_error(err, is_api, route)
            }
        }
    }

    fn finish_from_outcome_raw(
        &mut self,
        raw: &str,
        is_api: bool,
        route: &str,
        path: &str,
        deadline: Instant,
    ) -> Result<RuntimeResponse, RuntimeError> {
        if deadline_passed(deadline) {
            return Err(self.timeout_failure(route));
        }
        let outcome = match response::parse_outcome(raw) {
            Ok(outcome) => outcome,
            Err(summary) => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    error = %summary,
                    "js handler returned an invalid outcome"
                );
                return Ok(response::handler_error_response(is_api));
            }
        };
        match outcome {
            Outcome::HandlerError(summary) => {
                if deadline_passed(deadline) {
                    return Err(self.timeout_failure(route));
                }
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    error = %summary,
                    "js handler failed"
                );
                Ok(response::handler_error_response(is_api))
            }
            Outcome::Success(mut parsed) => {
                if parsed.kind == ResponseKind::Render {
                    let Some(payload) = parsed.render.take() else {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            "js render response is missing a payload"
                        );
                        return Ok(response::handler_error_response(is_api));
                    };
                    let base = RenderBase {
                        base_url: self.config.base_url.clone(),
                        asset_version: self.config.asset_version.clone(),
                        current_path: path.to_string(),
                        year: current_utc_year(),
                    };
                    let html = match self
                        .templates
                        .render(&payload.template, &payload.data, &base)
                    {
                        Ok(html) => html,
                        Err(err) => {
                            if deadline_passed(deadline) {
                                return Err(self.timeout_failure(route));
                            }
                            tracing::error!(
                                site = %self.config.site_id,
                                route = %route,
                                template = %payload.template,
                                error = %truncate_chars(&err.to_string(), 300),
                                "template render failed"
                            );
                            return Ok(response::handler_error_response(is_api));
                        }
                    };
                    if deadline_passed(deadline) {
                        return Err(self.timeout_failure(route));
                    }
                    if html.len() > self.config.max_response_body {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            "js render response body exceeded limit"
                        );
                        return Ok(response::handler_error_response(is_api));
                    }
                    return Ok(response::html_response(parsed.status, html));
                }
                if parsed.body.len() > self.config.max_response_body {
                    tracing::error!(
                        site = %self.config.site_id,
                        route = %route,
                        "js response body exceeded limit"
                    );
                    return Ok(response::handler_error_response(is_api));
                }
                match response::build_response(parsed) {
                    Ok(resp) => {
                        if deadline_passed(deadline) {
                            return Err(self.timeout_failure(route));
                        }
                        Ok(resp)
                    }
                    Err(summary) => {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            error = %summary,
                            "js handler returned an invalid response"
                        );
                        Ok(response::handler_error_response(is_api))
                    }
                }
            }
        }
    }

    fn handle_eval_error(
        &mut self,
        err: JsError,
        is_api: bool,
        route: &str,
    ) -> Result<RuntimeResponse, RuntimeError> {
        if is_runtime_limit_error(&err) {
            return Err(self.timeout_failure(route));
        }
        let summary = truncate_chars(&err.to_string(), 512);
        tracing::error!(
            site = %self.config.site_id,
            route = %route,
            error = %summary,
            "js execution failed"
        );
        Ok(response::handler_error_response(is_api))
    }
}

fn current_utc_year() -> i32 {
    OffsetDateTime::now_utc().year()
}

fn next_cron_due(schedule: &CronSchedule, after: Instant) -> Option<Instant> {
    let now_local = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());
    let now_utc_ts = OffsetDateTime::now_utc().unix_timestamp();
    let next = schedule.next_after(now_local)?;
    let delta = next.unix_timestamp().saturating_sub(now_utc_ts).max(1) as u64;
    after.checked_add(Duration::from_secs(delta))
}

fn error_text(err: &JsError) -> String {
    truncate_chars(&err.to_string(), 512)
}

fn is_runtime_limit_error(err: &JsError) -> bool {
    if matches!(err.as_engine(), Some(EngineError::RuntimeLimit(_))) {
        return true;
    }
    let text = err.to_string();
    text.contains("RuntimeLimitError")
        || text.contains("maximum number of iteration loops")
        || text.contains("maximum number of recursive calls")
        || text.contains("maximum stack size")
}

fn js_string_literal(value: &str) -> String {
    let mut out = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    if out.contains('\u{2028}') || out.contains('\u{2029}') {
        out = out
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029");
    }
    out
}

fn normalize_host(host: &str) -> String {
    let mut h = host.trim().to_ascii_lowercase();
    if h.starts_with('[')
        && let Some(end) = h.find(']')
    {
        return h[..=end].to_string();
    }
    if let Some(idx) = h.find(':')
        && h[idx + 1..].chars().all(|c| c.is_ascii_digit())
    {
        h.truncate(idx);
    }
    while h.ends_with('.') {
        h.pop();
    }
    h
}

fn build_ctx_json(req: &RuntimeRequest) -> String {
    let mut grouped_headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in req.headers.iter() {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        grouped_headers
            .entry(name.as_str().to_string())
            .or_default()
            .push(value);
    }
    let mut headers = serde_json::Map::new();
    for (name, values) in grouped_headers {
        headers.insert(name, serde_json::Value::String(values.join(", ")));
    }

    let mut query = serde_json::Map::new();
    if let Some(query_str) = req.uri.query() {
        let mut first_values: BTreeMap<String, String> = BTreeMap::new();
        for (key, value) in url::form_urlencoded::parse(query_str.as_bytes()) {
            first_values
                .entry(key.into_owned())
                .or_insert_with(|| value.into_owned());
        }
        for (key, value) in first_values {
            query.insert(key, serde_json::Value::String(value));
        }
    }

    let body_text = String::from_utf8_lossy(&req.body).into_owned();
    let is_json = req
        .headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
        .unwrap_or(false);
    let (body, body_error) = if is_json {
        match serde_json::from_slice::<serde_json::Value>(&req.body) {
            Ok(value) => (value, String::new()),
            Err(err) => (serde_json::Value::Null, err.to_string()),
        }
    } else {
        (serde_json::Value::Null, String::new())
    };

    let ctx = serde_json::json!({
        "method": req.method.as_str().to_ascii_uppercase(),
        "path": req.uri.path(),
        "host": normalize_host(&req.host),
        "headers": headers,
        "query": query,
        "body": body,
        "bodyText": body_text,
        "bodyError": body_error,
    });
    ctx.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use http::{HeaderMap, Method};

    fn test_config(dir: &Path, timeout_ms: u64) -> JsConfig {
        JsConfig {
            site_id: "demo".into(),
            site_dir: dir.to_path_buf(),
            base_url: "https://demo.example.com".into(),
            asset_version: "v1".into(),
            settings: serde_json::Map::new(),
            runtime_timeout: Duration::from_millis(timeout_ms),
            max_request_body: 1 << 20,
            max_response_body: 16 << 20,
            database: None,
        }
    }

    fn test_request(method: Method, uri: &str) -> RuntimeRequest {
        RuntimeRequest {
            method,
            uri: uri.parse().unwrap(),
            host: "demo.example.com".into(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        }
    }

    #[test]
    fn deadline_helper_compares_instants() {
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(!deadline_reached(Instant::now(), deadline));
        assert!(deadline_reached(deadline, deadline));
        assert!(deadline_reached(
            deadline + Duration::from_millis(1),
            deadline
        ));
    }

    #[test]
    fn sync_handler_times_out_when_deadline_already_elapsed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.js"),
            "app.get(\"/\", function(){ return \"done\"; });",
        )
        .unwrap();
        let mut engine = JsEngine::load(test_config(dir.path(), 2000)).unwrap();
        engine.config.runtime_timeout = Duration::ZERO;
        let err = engine
            .handle(test_request(Method::GET, "/"))
            .expect_err("elapsed deadline must not report success");
        assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    }

    #[test]
    fn template_render_times_out_when_deadline_already_elapsed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("templates")).unwrap();
        std::fs::write(
            dir.path().join("templates/page.html"),
            "<h1>{{ title }}</h1>",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("index.js"),
            "app.get(\"/\", function(ctx){ return ctx.render(\"page.html\", { title: \"x\" }); });",
        )
        .unwrap();
        let mut engine = JsEngine::load(test_config(dir.path(), 2000)).unwrap();
        engine.config.runtime_timeout = Duration::ZERO;
        let err = engine
            .handle(test_request(Method::GET, "/"))
            .expect_err("slow template render must not report success after deadline");
        assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    }

    #[test]
    fn entry_load_times_out_when_deadline_already_elapsed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.js"),
            "app.get(\"/\", function(){ return \"ok\"; });",
        )
        .unwrap();
        let mut engine = JsEngine::load(test_config(dir.path(), 2000)).unwrap();
        let deadline = Instant::now();
        std::thread::sleep(Duration::from_millis(1));
        let err = engine
            .run_entry(
                "app.get(\"/x\", function(){ return \"x\"; });",
                &dir.path().join("index.js"),
                dir.path(),
                deadline,
            )
            .expect_err("entry eval completing after deadline must fail load");
        assert!(matches!(err, LoadError::Runtime(_)), "{err:?}");
    }
}
