//! Boa context setup, JS prelude, request dispatch, and runtime limits.

use boa_engine::{
    Context, EngineError, JsError, JsNativeError, JsNativeErrorKind, JsResult, JsValue, Script,
    Source, context::ContextBuilder, job::SimpleJobExecutor, js_string,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tessera_runtime::{RuntimeError, RuntimeRequest, RuntimeResponse};

use crate::JsConfig;
use crate::JsError as LoadError;
use crate::module::{self, HostState, Phase};
use crate::response::{self, Outcome, truncate_chars};

const PRELUDE_JS: &str = r###"
(function (global, nativeLog, nativeResolve) {
  var ROUTE_METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
  var routes = {};
  for (var ri = 0; ri < ROUTE_METHODS.length; ri++) {
    routes[ROUTE_METHODS[ri]] = Object.create(null);
  }
  var anyRoutes = Object.create(null);
  var notFoundHandler = null;
  var loading = true;
  var generation = 0;
  var responseTag = Symbol("tessera.response");
  var moduleCache = Object.create(null);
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
        throw new Error("require only supports relative ./ and ../ paths");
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
    ctx.render = function () {
      throw new Error("ctx.render is not available in this phase");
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
    if ((method === "GET" || method === "HEAD") && notFoundHandler !== null) {
      return { type: "handler", handler: notFoundHandler };
    }
    return { type: "not-found" };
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
        finishSuccess(gen, makeMarker(
          responseTag, "text", 404, "404 Not Found", null
        ));
        return "done";
      }
      finishError(gen, new Error("invalid route state"));
      return "done";
    } catch (err) {
      finishError(gen, err);
      return "done";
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
    app.static = function () {
      throw new Error("app.static is not available in this phase");
    };
    app.every = function () {
      throw new Error("app.every is not available in this phase");
    };
    app.cron = function () {
      throw new Error("app.cron is not available in this phase");
    };

    global.app = app;
    global.console = makeConsole();
    global.__tessera_dispatch = dispatch;
    global.__tessera_make_require = makeRequire;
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
})(globalThis, __tessera_native_log, __tessera_native_resolve_module);
delete globalThis.__tessera_native_log;
delete globalThis.__tessera_native_resolve_module;
"###;

pub(crate) struct JsEngine {
    context: Context,
    executor: Rc<SimpleJobExecutor>,
    config: JsConfig,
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

impl JsEngine {
    pub(crate) fn load(config: JsConfig) -> Result<Self, LoadError> {
        let (root, entry_path, source) = module::load_entry(&config.site_dir)?;
        let executor = Rc::new(SimpleJobExecutor::new());
        let context = ContextBuilder::new()
            .job_executor(executor.clone())
            .build()
            .map_err(|err| {
                LoadError::Load(format!("failed to create js context: {}", error_text(&err)))
            })?;
        let mut engine = Self {
            context,
            executor,
            config,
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
        ));
        engine.eval_prelude()?;
        engine.boot(&root, &entry_path)?;
        engine.run_entry(&source, &entry_path, &root)?;

        if let Some(state) = engine.context.get_data::<HostState>() {
            state.phase.set(Phase::Ready);
            state.route.borrow_mut().clear();
        }
        engine
            .eval_raw("__tessera_finish_load()")
            .map_err(|err| engine.classify_load_error(&err))?;
        Ok(engine)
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
        });
        let code = format!(
            "__tessera_boot({})",
            js_string_literal(&boot_config.to_string())
        );
        self.eval_raw(&code)
            .map(|_| ())
            .map_err(|err| self.classify_load_error(&err))
    }

    fn run_entry(&mut self, source: &str, entry_path: &Path, root: &Path) -> Result<(), LoadError> {
        let deadline = Instant::now() + self.config.runtime_timeout;
        let dir_literal = module::path_to_string(root)
            .map_err(LoadError::Load)
            .map(|dir| js_string_literal(&dir))?;
        let path_literal = module::path_to_string(entry_path)
            .map_err(LoadError::Load)
            .map(|path| js_string_literal(&path))?;
        let script = format!(
            "(function () {{\n  var module = {{ exports: {{}} }};\n  var exports = module.exports;\n  var require = __tessera_make_require({dir_literal});\n  (function (module, exports, require, __filename, __dirname) {{\n{source}\n  }})(module, exports, require, {path_literal}, {dir_literal});\n}})();\n"
        );
        self.eval_raw(&script)
            .map(|_| ())
            .map_err(|err| self.classify_load_error(&err))?;
        match self.run_jobs_until(deadline) {
            Ok(JobRunOutcome::Completed) => Ok(()),
            Ok(JobRunOutcome::TimedOut) => {
                tracing::error!(site = %self.config.site_id, "js load timed out");
                Err(LoadError::Runtime("load timed out".to_string()))
            }
            Err(err) => Err(self.classify_load_error(&err)),
        }
    }

    fn run_jobs_until(&mut self, deadline: Instant) -> JsResult<JobRunOutcome> {
        if Instant::now() >= deadline {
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
                if timed_out || Instant::now() >= deadline {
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
            Ok(value) => value,
            Err(err) => return self.handle_eval_error(err, is_api, &route_label),
        };
        let state = match dispatch_value.as_string() {
            Some(state) => state.to_std_string_lossy(),
            None => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route_label,
                    "js dispatch returned an invalid state"
                );
                return Ok(response::handler_error_response(is_api));
            }
        };
        if state == "pending" {
            return self.drive_pending(deadline, is_api, &route_label);
        }
        if state != "done" {
            tracing::error!(
                site = %self.config.site_id,
                route = %route_label,
                "js dispatch returned an unknown state"
            );
            return Ok(response::handler_error_response(is_api));
        }
        self.finish_from_outcome(is_api, &route_label)
    }

    fn drive_pending(
        &mut self,
        deadline: Instant,
        is_api: bool,
        route: &str,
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
                Ok(Some(raw)) => return self.finish_from_outcome_raw(&raw, is_api, route),
                Ok(None) => {}
                Err(err) => return self.handle_eval_error(err, is_api, route),
            }
            let now = Instant::now();
            if guard.timed_out() || now >= deadline {
                return Err(self.timeout_failure(route));
            }
            let remaining = deadline.saturating_duration_since(now);
            std::thread::sleep(remaining.min(Duration::from_millis(1)));
        }
    }

    fn read_outcome(&mut self) -> JsResult<Option<String>> {
        let value = self.eval_raw("__tessera_outcome")?;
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
    ) -> Result<RuntimeResponse, RuntimeError> {
        match self.read_outcome() {
            Ok(Some(raw)) => self.finish_from_outcome_raw(&raw, is_api, route),
            Ok(None) => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    "js handler completed without an outcome"
                );
                Ok(response::handler_error_response(is_api))
            }
            Err(err) => self.handle_eval_error(err, is_api, route),
        }
    }

    fn finish_from_outcome_raw(
        &mut self,
        raw: &str,
        is_api: bool,
        route: &str,
    ) -> Result<RuntimeResponse, RuntimeError> {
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
                tracing::error!(
                    site = %self.config.site_id,
                    route = %route,
                    error = %summary,
                    "js handler failed"
                );
                Ok(response::handler_error_response(is_api))
            }
            Outcome::Success(parsed) => {
                if parsed.body.len() > self.config.max_response_body {
                    tracing::error!(
                        site = %self.config.site_id,
                        route = %route,
                        "js response body exceeded limit"
                    );
                    return Ok(response::handler_error_response(is_api));
                }
                match response::build_response(parsed) {
                    Ok(resp) => Ok(resp),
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
