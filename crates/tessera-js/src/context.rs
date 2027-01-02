//! Boa context setup, JS prelude, request dispatch, and runtime limits.

use boa_engine::{
    Context, EngineError, JsError, JsNativeError, JsNativeErrorKind, JsResult, JsValue, Module,
    Script, Source,
    builtins::promise::PromiseState,
    context::{ContextBuilder, HostHooks},
    job::{JobCallback, SimpleJobExecutor},
    js_string,
    object::builtins::JsFunction,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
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
use tokio::sync::oneshot;

use crate::JsConfig;
use crate::JsError as LoadError;
use crate::builtins::http as builtins_http;
use crate::db::{DbCompletion, bridge};
use crate::esm::{SiteModuleLoader, SourceKind};
use crate::frontend::{FrontendBundle, FrontendLoader};
use crate::module::{self, HostState, Phase};
use crate::response::{self, Outcome, ResponseKind, truncate_chars};
use crate::timer::CronSchedule;
use crate::worker::{HttpCompletion, WorkerEvent};
use tessera_db::DatabaseManager;

#[derive(Debug)]
struct OpAwareHostHooks {
    active_ops: Rc<RefCell<BTreeSet<u64>>>,
}

impl OpAwareHostHooks {
    fn new(active_ops: Rc<RefCell<BTreeSet<u64>>>) -> Self {
        Self { active_ops }
    }
}

fn host_current_op(context: &Context) -> Option<u64> {
    context
        .get_data::<HostState>()
        .and_then(|state| state.current_op.get())
}

/// Single writer for `HostState.current_op` and its active cancellation token,
/// including cross-operation promise continuations resumed through Boa's job
/// callbacks.
fn set_host_current_op(context: &Context, op_id: Option<u64>) {
    if let Some(state) = context.get_data::<HostState>() {
        state.current_op.set(op_id);
        let token = op_id.and_then(|id| state.op_tokens.borrow().get(&id).cloned());
        state.current_cancel.replace(token);
    }
}

impl HostHooks for OpAwareHostHooks {
    fn make_job_callback(&self, callback: JsFunction, context: &mut Context) -> JobCallback {
        // Operation ids start at 1; 0 encodes "no active operation".
        JobCallback::new(callback, host_current_op(context).unwrap_or(0))
    }

    fn call_job_callback(
        &self,
        job: &JobCallback,
        this: &JsValue,
        args: &[JsValue],
        context: &mut Context,
    ) -> JsResult<JsValue> {
        let Some(&encoded) = job.host_defined().downcast_ref::<u64>() else {
            return job.callback().call(this, args, context);
        };
        let owner = if encoded == 0 {
            None
        } else {
            Some(encoded).filter(|op_id| self.active_ops.borrow().contains(op_id))
        };
        let previous = host_current_op(context);
        set_host_current_op(context, owner);
        let result = job.callback().call(this, args, context);
        set_host_current_op(context, previous);
        result
    }
}

const PRELUDE_JS: &str = r###"
(function (global, nativeLog, nativeResolve, nativeDbStart, nativeProxy, nativeLoadBuiltin) {
  var ROUTE_METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
  var routes = {};
  for (var ri = 0; ri < ROUTE_METHODS.length; ri++) {
    routes[ROUTE_METHODS[ri]] = Object.create(null);
  }
  var anyRoutes = Object.create(null);
  var notFoundHandler = null;
  var staticMounts = [];
  var timers = [];
  var loading = true;
  var outcomes = Object.create(null);
  var activeOps = Object.create(null);
  var httpPending = Object.create(null);
  var dbPending = Object.create(null);
  var dbHandleCache = Object.create(null);
  var dbMeta = null;
  var nextDbRequestId = 1;
  var responseTag = Symbol("tessera.response");
  var moduleCache = Object.create(null);
  var builtinCache = Object.create(null);
  var app = null;
  var appBasePath = "";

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

  function loadBuiltinModule(spec) {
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

  function makeRequire(baseDir) {
    return function (spec) {
      if (!loading) {
        throw new Error("require is only available during load");
      }
      if (typeof spec !== "string" || spec.length === 0) {
        throw new TypeError("require path must be a non-empty string");
      }
      if (spec.indexOf("./") !== 0 && spec.indexOf("../") !== 0) {
        return loadBuiltinModule(spec);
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
    ctx.page = function (props, options) {
      if (typeof globalThis.__tessera_frontend_render !== "function") {
        throw new Error("frontend is not configured");
      }
      var pageProps = props;
      if (pageProps === undefined || pageProps === null) {
        pageProps = {};
      }
      if (!isPlainObject(pageProps)) {
        throw new TypeError("page props must be an object");
      }
      var opts = options;
      if (opts === undefined || opts === null) {
        opts = {};
      }
      if (!isPlainObject(opts)) {
        throw new TypeError("page options must be an object");
      }
      var optionKeys = Object.keys(opts);
      for (var oi = 0; oi < optionKeys.length; oi++) {
        var optionName = optionKeys[oi];
        if (optionName !== "ssr" && optionName !== "status" &&
            optionName !== "title" && optionName !== "lang" &&
            optionName !== "favicon") {
          throw new TypeError("unknown page option: " + optionName);
        }
      }
      var useSSR = true;
      if (hasOwn(opts, "ssr")) {
        if (typeof opts.ssr !== "boolean") {
          throw new TypeError("page option ssr must be a boolean");
        }
        useSSR = opts.ssr;
      }
      var status = 200;
      if (hasOwn(opts, "status")) {
        status = checkStatus(opts.status);
      }
      var title = null;
      if (hasOwn(opts, "title")) {
        if (typeof opts.title !== "string") {
          throw new TypeError("page option title must be a string");
        }
        title = opts.title;
      } else if (typeof pageProps.title === "string") {
        title = pageProps.title;
      }
      var lang = null;
      if (hasOwn(opts, "lang")) {
        if (typeof opts.lang !== "string") {
          throw new TypeError("page option lang must be a string");
        }
        lang = opts.lang;
      }
      var favicon = null;
      if (hasOwn(opts, "favicon")) {
        if (typeof opts.favicon !== "string") {
          throw new TypeError("page option favicon must be a string");
        }
        favicon = opts.favicon;
      }
      var serializedProps;
      try {
        serializedProps = JSON.stringify(pageProps);
      } catch (ignored) {
        throw new Error("failed to serialize page props");
      }
      if (serializedProps === undefined) {
        throw new Error("failed to serialize page props");
      }
      var html = "";
      var stateJson = "null";
      var mode = "csr";
      if (useSSR) {
        var renderedRaw;
        try {
          renderedRaw = globalThis.__tessera_frontend_render(
            serializedProps,
            String(ctx.path || "/"),
            JSON.stringify(ctx.query || {}),
            appBasePath
          );
        } catch (err) {
          var detail = (err && typeof err.message === "string")
            ? err.message
            : String(err);
          throw new Error("frontend render failed: " + detail);
        }
        var rendered;
        try {
          rendered = JSON.parse(renderedRaw);
        } catch (ignored) {
          throw new Error("frontend render returned invalid result");
        }
        if (rendered === null || typeof rendered !== "object" ||
            typeof rendered.html !== "string") {
          throw new Error("frontend render returned invalid result");
        }
        try {
          stateJson = JSON.stringify(rendered.state);
        } catch (ignored) {
          throw new Error("failed to serialize frontend state");
        }
        if (typeof stateJson !== "string") {
          throw new Error("failed to serialize frontend state");
        }
        html = rendered.html;
        mode = "ssr";
      }
      return makeMarker(responseTag, "page", status, {
        mode: mode,
        html: html,
        state: stateJson,
        props: serializedProps,
        title: title,
        lang: lang,
        favicon: favicon
      }, null);
    };
  }

  var DB_LOAD_ERROR = "database is only available after load";
  var DB_RO_WRITE_ERROR = "read-only connection does not support write operations";
  var DB_RO_TX_ERROR = "transaction is not supported on read-only connection";
  var DB_TX_CLOSED_ERROR = "transaction is no longer active";
  var DB_INVALID_ARG = "invalid database argument";
  var DB_UNSUPPORTED_VALUE = "unsupported database value";
  var DB_TOO_MANY = "too many concurrent database operations";
  var DB_MAX_SAFE_INT = 9007199254740991;

  function isPlainObject(value) {
    if (value === null || typeof value !== "object" || Array.isArray(value)) {
      return false;
    }
    var proto = Object.getPrototypeOf(value);
    return proto === null || proto === Object.prototype;
  }

  function isDbIdentifier(value) {
    if (typeof value !== "string" || value.length === 0) {
      return false;
    }
    var parts = value.split(".");
    if (parts.length === 0 || parts.length > 2) {
      return false;
    }
    for (var i = 0; i < parts.length; i++) {
      var part = parts[i];
      if (part.length === 0) {
        return false;
      }
      var first = part.charCodeAt(0);
      if (!((first >= 65 && first <= 90) || (first >= 97 && first <= 122) || first === 95)) {
        return false;
      }
      for (var j = 1; j < part.length; j++) {
        var code = part.charCodeAt(j);
        if (!((code >= 65 && code <= 90) || (code >= 97 && code <= 122) ||
              (code >= 48 && code <= 57) || code === 95)) {
          return false;
        }
      }
    }
    return true;
  }

  function isDbScalar(value) {
    if (value === null) {
      return true;
    }
    var valueType = typeof value;
    if (valueType === "string" || valueType === "boolean") {
      return true;
    }
    if (valueType === "number") {
      return Number.isFinite(value);
    }
    return false;
  }

  function dbLoadError() {
    return new Error(DB_LOAD_ERROR);
  }

  function setOwnValue(obj, key, value) {
    Object.defineProperty(obj, key, {
      value: value,
      writable: true,
      enumerable: true,
      configurable: true
    });
  }

  function scanSqlPlaceholders(driver, sql) {
    var placeholders = [];
    var len = sql.length;
    var i = 0;
    while (i < len) {
      var ch = sql.charAt(i);
      if (ch === "'" || ch === '"' || ch === "`") {
        var quote = ch;
        i += 1;
        while (i < len) {
          if (driver === "mysql" && sql.charAt(i) === "\\" && quote !== "`" && i + 1 < len) {
            i += 2;
            continue;
          }
          if (sql.charAt(i) === quote) {
            if (i + 1 < len && sql.charAt(i + 1) === quote) {
              i += 2;
              continue;
            }
            i += 1;
            break;
          }
          i += 1;
        }
        continue;
      }
      if (ch === "-" && i + 1 < len && sql.charAt(i + 1) === "-") {
        i += 2;
        while (i < len && sql.charAt(i) !== "\n") {
          i += 1;
        }
        continue;
      }
      if (ch === "/" && i + 1 < len && sql.charAt(i + 1) === "*") {
        i += 2;
        while (i + 1 < len && !(sql.charAt(i) === "*" && sql.charAt(i + 1) === "/")) {
          i += 1;
        }
        if (i + 1 < len) {
          i += 2;
        } else {
          i = len;
        }
        continue;
      }
      if (driver === "mysql" && ch === "#") {
        while (i < len && sql.charAt(i) !== "\n") {
          i += 1;
        }
        continue;
      }
      if (driver !== "postgres" && ch === "?") {
        placeholders.push(0);
        i += 1;
        continue;
      }
      if (driver === "postgres" && ch === "$") {
        var j = i + 1;
        while (j < len) {
          var code = sql.charCodeAt(j);
          if (code < 48 || code > 57) {
            break;
          }
          j += 1;
        }
        if (j > i + 1) {
          placeholders.push(parseInt(sql.slice(i + 1, j), 10));
          i = j;
          continue;
        }
      }
      i += 1;
    }
    return placeholders;
  }

  function validateWhereClause(driver, clause, argCount) {
    if (clause.replace(/^\s+|\s+$/g, "").length === 0) {
      throw new Error(DB_INVALID_ARG);
    }
    var placeholders = scanSqlPlaceholders(driver, clause);
    if (driver === "postgres") {
      var seen = Object.create(null);
      var count = 0;
      for (var i = 0; i < placeholders.length; i++) {
        var index = placeholders[i];
        if (index < 1 || index > argCount) {
          throw new Error(DB_INVALID_ARG);
        }
        if (!hasOwn(seen, index)) {
          seen[index] = true;
          count += 1;
        }
      }
      if (count !== argCount) {
        throw new Error(DB_INVALID_ARG);
      }
      return;
    }
    if (placeholders.length !== argCount) {
      throw new Error(DB_INVALID_ARG);
    }
  }

  function normalizeDbArgs(args) {
    var out = [];
    for (var i = 0; i < args.length; i++) {
      if (!isDbScalar(args[i])) {
        throw new TypeError(DB_UNSUPPORTED_VALUE);
      }
      out.push(args[i]);
    }
    return out;
  }

  function normalizeValuesObject(values, allowEmpty) {
    if (!isPlainObject(values)) {
      throw new TypeError(DB_UNSUPPORTED_VALUE);
    }
    var keys = Object.keys(values);
    if (!allowEmpty && keys.length === 0) {
      throw new Error(DB_INVALID_ARG);
    }
    var out = {};
    for (var i = 0; i < keys.length; i++) {
      var key = keys[i];
      if (!isDbIdentifier(key)) {
        throw new Error(DB_INVALID_ARG);
      }
      var value = values[key];
      if (!isDbScalar(value)) {
        throw new TypeError(DB_UNSUPPORTED_VALUE);
      }
      setOwnValue(out, key, value);
    }
    return out;
  }

  function normalizeCreateRows(rows) {
    var list;
    if (Array.isArray(rows)) {
      if (rows.length === 0) {
        throw new Error(DB_INVALID_ARG);
      }
      list = rows;
    } else {
      list = [rows];
    }
    var out = [];
    for (var i = 0; i < list.length; i++) {
      var row = list[i];
      if (!isPlainObject(row)) {
        throw new TypeError(DB_UNSUPPORTED_VALUE);
      }
      var keys = Object.keys(row);
      if (keys.length === 0) {
        throw new Error(DB_INVALID_ARG);
      }
      var normalized = {};
      for (var j = 0; j < keys.length; j++) {
        var key = keys[j];
        if (!isDbIdentifier(key)) {
          throw new Error(DB_INVALID_ARG);
        }
        var value = row[key];
        if (!isDbScalar(value)) {
          throw new TypeError(DB_UNSUPPORTED_VALUE);
        }
        setOwnValue(normalized, key, value);
      }
      out.push(normalized);
    }
    return out;
  }

  function normalizeSelectColumns(args) {
    if (args.length === 0) {
      throw new Error(DB_INVALID_ARG);
    }
    var out = [];
    for (var i = 0; i < args.length; i++) {
      var arg = args[i];
      if (typeof arg !== "string") {
        throw new TypeError(DB_INVALID_ARG);
      }
      var parts = arg.split(",");
      for (var j = 0; j < parts.length; j++) {
        var part = parts[j].replace(/^\s+|\s+$/g, "");
        if (part.length === 0) {
          throw new Error(DB_INVALID_ARG);
        }
        if (part === "*") {
          out.push("*");
          continue;
        }
        if (part.length > 2 && part.slice(part.length - 2) === ".*") {
          var prefix = part.slice(0, part.length - 2);
          if (!isDbIdentifier(prefix)) {
            throw new Error(DB_INVALID_ARG);
          }
          out.push(part);
          continue;
        }
        if (!isDbIdentifier(part)) {
          throw new Error(DB_INVALID_ARG);
        }
        out.push(part);
      }
    }
    if (out.length === 0) {
      throw new Error(DB_INVALID_ARG);
    }
    return out;
  }

  function makeDbQuery(table, wheres, selectCols, orders, limit, offset) {
    var query = { table: table, wheres: wheres };
    if (selectCols !== null) {
      query.select = selectCols;
    }
    if (orders.length > 0) {
      query.orders = orders;
    }
    if (limit !== null) {
      query.limit = limit;
    }
    if (offset !== null) {
      query.offset = offset;
    }
    return query;
  }

  function makeDbRequest(request) {
    return new Promise(function (resolve, reject) {
      if (loading) {
        reject(dbLoadError());
        return;
      }
      var payload;
      try {
        payload = JSON.stringify(request);
      } catch (err) {
        reject(new Error(DB_INVALID_ARG));
        return;
      }
      var requestId = nextDbRequestId;
      nextDbRequestId += 1;
      dbPending[requestId] = { resolve: resolve, reject: reject };
      try {
        nativeDbStart(requestId, payload);
      } catch (err) {
        delete dbPending[requestId];
        reject(err);
      }
    });
  }

  function makeDbHandleTarget(name, mode) {
    return {
      isTx: false,
      name: name,
      mode: mode,
      driver: hasOwn(dbMeta.drivers, name) ? dbMeta.drivers[name] : "sqlite",
      send: function (spec) {
        return makeDbRequest({
          kind: "operation",
          connection: name,
          mode: mode,
          spec: spec
        });
      }
    };
  }

  function makeTxTarget(name, driver, state) {
    return {
      isTx: true,
      name: name,
      driver: driver,
      state: state,
      send: function (spec) {
        if (!state.active) {
          return Promise.reject(new Error(DB_TX_CLOSED_ERROR));
        }
        return makeDbRequest({
          kind: "txOperation",
          txId: state.txId,
          spec: spec
        });
      }
    };
  }

  function requireDbTableName(name) {
    if (typeof name !== "string") {
      throw new TypeError(DB_INVALID_ARG);
    }
    if (!isDbIdentifier(name)) {
      throw new Error(DB_INVALID_ARG);
    }
  }

  function makeDbBuilder(target, table, wheres, selectCols, orders, limit, offset) {
    function withState(nextWheres, nextSelect, nextOrders, nextLimit, nextOffset) {
      return makeDbBuilder(target, table, nextWheres, nextSelect, nextOrders, nextLimit, nextOffset);
    }
    function runTerminal(isWrite, buildSpec) {
      if (loading) {
        return Promise.reject(dbLoadError());
      }
      if (target.isTx && !target.state.active) {
        return Promise.reject(new Error(DB_TX_CLOSED_ERROR));
      }
      if (isWrite && !target.isTx && target.mode === "read") {
        return Promise.reject(new Error(DB_RO_WRITE_ERROR));
      }
      var spec;
      try {
        spec = buildSpec();
      } catch (err) {
        return Promise.reject(err);
      }
      return target.send(spec);
    }
    var builder = {
      where: function (clause) {
        if (typeof clause === "string") {
          var args = [];
          for (var i = 1; i < arguments.length; i++) {
            args.push(arguments[i]);
          }
          var normalizedArgs = normalizeDbArgs(args);
          validateWhereClause(target.driver, clause, normalizedArgs.length);
          var nextWheres = wheres.slice();
          nextWheres.push({ kind: "clause", clause: clause, args: normalizedArgs });
          return withState(nextWheres, selectCols, orders, limit, offset);
        }
        if (isPlainObject(clause)) {
          if (arguments.length > 1) {
            throw new TypeError(DB_INVALID_ARG);
          }
          var values = normalizeValuesObject(clause, true);
          var copy = wheres.slice();
          if (Object.keys(values).length > 0) {
            copy.push({ kind: "object", values: values });
          }
          return withState(copy, selectCols, orders, limit, offset);
        }
        throw new TypeError(DB_INVALID_ARG);
      },
      select: function () {
        var args = [];
        for (var i = 0; i < arguments.length; i++) {
          args.push(arguments[i]);
        }
        var columns = normalizeSelectColumns(args);
        return withState(wheres.slice(), columns, orders.slice(), limit, offset);
      },
      order: function (expr) {
        if (typeof expr !== "string") {
          throw new TypeError(DB_INVALID_ARG);
        }
        var trimmed = expr.replace(/^\s+|\s+$/g, "");
        if (trimmed.length === 0) {
          throw new Error(DB_INVALID_ARG);
        }
        var nextOrders = orders.slice();
        nextOrders.push(trimmed);
        return withState(wheres.slice(), selectCols, nextOrders, limit, offset);
      },
      limit: function (n) {
        if (typeof n !== "number" || !Number.isFinite(n) || !Number.isInteger(n) ||
            n < 0 || n > DB_MAX_SAFE_INT) {
          throw new TypeError(DB_INVALID_ARG);
        }
        return withState(wheres.slice(), selectCols, orders.slice(), n, offset);
      },
      offset: function (n) {
        if (typeof n !== "number" || !Number.isFinite(n) || !Number.isInteger(n) ||
            n < 0 || n > DB_MAX_SAFE_INT) {
          throw new TypeError(DB_INVALID_ARG);
        }
        return withState(wheres.slice(), selectCols, orders.slice(), limit, n);
      },
      find: function () {
        return runTerminal(false, function () {
          return {
            op: "find",
            query: makeDbQuery(
              table,
              wheres.slice(),
              selectCols === null ? null : selectCols.slice(),
              orders.slice(),
              limit,
              offset
            )
          };
        });
      },
      first: function () {
        return runTerminal(false, function () {
          return {
            op: "first",
            query: makeDbQuery(
              table,
              wheres.slice(),
              selectCols === null ? null : selectCols.slice(),
              orders.slice(),
              limit,
              offset
            )
          };
        });
      },
      count: function () {
        return runTerminal(false, function () {
          return { op: "count", query: { table: table, wheres: wheres.slice() } };
        });
      },
      pluck: function (column) {
        return runTerminal(false, function () {
          if (typeof column !== "string") {
            throw new TypeError(DB_INVALID_ARG);
          }
          if (!isDbIdentifier(column)) {
            throw new Error(DB_INVALID_ARG);
          }
          return {
            op: "pluck",
            query: makeDbQuery(
              table,
              wheres.slice(),
              selectCols === null ? null : selectCols.slice(),
              orders.slice(),
              limit,
              offset
            ),
            column: column
          };
        });
      },
      create: function (rows) {
        return runTerminal(true, function () {
          return { op: "create", table: table, rows: normalizeCreateRows(rows) };
        });
      },
      update: function (values) {
        return runTerminal(true, function () {
          if (wheres.length === 0) {
            throw new Error("update requires a where condition");
          }
          var normalized = normalizeValuesObject(values, false);
          return {
            op: "update",
            query: makeDbQuery(
              table,
              wheres.slice(),
              selectCols === null ? null : selectCols.slice(),
              orders.slice(),
              limit,
              offset
            ),
            values: normalized
          };
        });
      },
      delete: function () {
        return runTerminal(true, function () {
          if (wheres.length === 0) {
            throw new Error("delete requires a where condition");
          }
          return {
            op: "delete",
            query: makeDbQuery(
              table,
              wheres.slice(),
              selectCols === null ? null : selectCols.slice(),
              orders.slice(),
              limit,
              offset
            )
          };
        });
      }
    };
    return Object.freeze(builder);
  }

  function runRawOrExec(target, isWrite, opName, args) {
    if (loading) {
      return Promise.reject(dbLoadError());
    }
    if (target.isTx && !target.state.active) {
      return Promise.reject(new Error(DB_TX_CLOSED_ERROR));
    }
    if (isWrite && !target.isTx && target.mode === "read") {
      return Promise.reject(new Error(DB_RO_WRITE_ERROR));
    }
    var sql = args[0];
    if (typeof sql !== "string") {
      return Promise.reject(new TypeError(DB_INVALID_ARG));
    }
    if (sql.replace(/^\s+|\s+$/g, "").length === 0) {
      return Promise.reject(new Error(DB_INVALID_ARG));
    }
    var rest = [];
    for (var i = 1; i < args.length; i++) {
      rest.push(args[i]);
    }
    var normalized;
    try {
      normalized = normalizeDbArgs(rest);
    } catch (err) {
      return Promise.reject(err);
    }
    return target.send({ op: opName, sql: sql, args: normalized });
  }

  function makeTxObject(txTarget) {
    var tx = {
      table: function (tableName) {
        requireDbTableName(tableName);
        return makeDbBuilder(txTarget, tableName, [], null, [], null, null);
      },
      raw: function () {
        var args = [];
        for (var i = 0; i < arguments.length; i++) {
          args.push(arguments[i]);
        }
        return runRawOrExec(txTarget, false, "raw", args);
      },
      exec: function () {
        var args = [];
        for (var i = 0; i < arguments.length; i++) {
          args.push(arguments[i]);
        }
        return runRawOrExec(txTarget, true, "exec", args);
      }
    };
    return Object.freeze(tx);
  }

  function makeDbHandle(name, mode) {
    var cacheKey = name + "\u0000" + mode;
    if (hasOwn(dbHandleCache, cacheKey)) {
      return dbHandleCache[cacheKey];
    }
    var target = makeDbHandleTarget(name, mode);
    var handle = {
      table: function (tableName) {
        requireDbTableName(tableName);
        return makeDbBuilder(target, tableName, [], null, [], null, null);
      },
      raw: function () {
        var args = [];
        for (var i = 0; i < arguments.length; i++) {
          args.push(arguments[i]);
        }
        return runRawOrExec(target, false, "raw", args);
      },
      exec: function () {
        var args = [];
        for (var i = 0; i < arguments.length; i++) {
          args.push(arguments[i]);
        }
        return runRawOrExec(target, true, "exec", args);
      },
      transaction: function (callback) {
        if (loading) {
          return Promise.reject(dbLoadError());
        }
        if (mode === "read") {
          return Promise.reject(new Error(DB_RO_TX_ERROR));
        }
        if (typeof callback !== "function") {
          return Promise.reject(new TypeError(DB_INVALID_ARG));
        }
        return makeDbRequest({ kind: "beginTransaction", connection: name }).then(function (info) {
          var txId = info && info.txId;
          var state = { active: true, txId: txId };
          var txTarget = makeTxTarget(name, target.driver, state);
          var tx = makeTxObject(txTarget);
          var result;
          var failed = false;
          var failure;
          try {
            result = callback(tx);
          } catch (err) {
            failed = true;
            failure = err;
          }
          var callbackPromise = failed ? Promise.reject(failure) : Promise.resolve(result);
          return callbackPromise.then(
            function (value) {
              state.active = false;
              return makeDbRequest({ kind: "commitTransaction", txId: txId }).then(function () {
                return value;
              });
            },
            function (err) {
              state.active = false;
              return makeDbRequest({ kind: "rollbackTransaction", txId: txId }).then(
                function () { throw err; },
                function () { throw err; }
              );
            }
          );
        });
      }
    };
    defineReadOnly(handle, "name", name);
    defineReadOnly(handle, "mode", mode);
    Object.freeze(handle);
    dbHandleCache[cacheKey] = handle;
    return handle;
  }

  function defaultDbName() {
    if (dbMeta === null || dbMeta.default === null || dbMeta.default === undefined) {
      throw new Error("default database connection is not configured");
    }
    return dbMeta.default;
  }

  function defaultDbHandle() {
    return makeDbHandle(defaultDbName(), "auto");
  }

  function parseDbConnectionOptions(options) {
    if (options === undefined || options === null) {
      return "auto";
    }
    if (!isPlainObject(options)) {
      throw new TypeError("options must be a plain object");
    }
    var keys = Object.keys(options);
    for (var i = 0; i < keys.length; i++) {
      if (keys[i] !== "mode") {
        throw new TypeError("unknown option: " + String(keys[i]).slice(0, 64));
      }
    }
    var mode = options.mode;
    if (mode === undefined) {
      return "auto";
    }
    if (mode !== "auto" && mode !== "read" && mode !== "write") {
      throw new TypeError("invalid database mode");
    }
    return mode;
  }

  function makeAppDb() {
    var db = {
      connection: function (name, options) {
        var connectionName;
        if (name === undefined || name === null) {
          connectionName = defaultDbName();
        } else if (typeof name === "string") {
          if (!hasOwn(dbMeta.drivers, name)) {
            throw new Error("database connection not found");
          }
          connectionName = name;
        } else {
          throw new TypeError("database connection name must be a string");
        }
        var mode = parseDbConnectionOptions(options);
        return makeDbHandle(connectionName, mode);
      },
      table: function (tableName) {
        return defaultDbHandle().table(tableName);
      },
      raw: function () {
        var handle = defaultDbHandle();
        return handle.raw.apply(handle, arguments);
      },
      exec: function () {
        var handle = defaultDbHandle();
        return handle.exec.apply(handle, arguments);
      },
      transaction: function (callback) {
        var handle = defaultDbHandle();
        return handle.transaction(callback);
      }
    };
    return Object.freeze(db);
  }

  function settleDbPending(requestId, ok, payloadJson) {
    var entry = dbPending[requestId];
    if (entry === undefined) {
      return false;
    }
    delete dbPending[requestId];
    if (ok) {
      var data;
      try {
        data = JSON.parse(payloadJson);
      } catch (err) {
        entry.reject(new Error("invalid database response payload"));
        return true;
      }
      entry.resolve(data);
      return true;
    }
    var info = null;
    try {
      info = JSON.parse(payloadJson);
    } catch (ignored) {}
    var message = (info && typeof info.message === "string")
      ? info.message
      : "database operation failed";
    var error = (info && info.type === true) ? new TypeError(message) : new Error(message);
    entry.reject(error);
    return true;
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
      if (kind === "page") {
        var pageValue = value.value;
        if (pageValue === null || typeof pageValue !== "object" ||
            (pageValue.mode !== "ssr" && pageValue.mode !== "csr") ||
            typeof pageValue.html !== "string" ||
            typeof pageValue.state !== "string" ||
            typeof pageValue.props !== "string" ||
            !(pageValue.title === null || typeof pageValue.title === "string") ||
            !(pageValue.lang === null || typeof pageValue.lang === "string") ||
            !(pageValue.favicon === null || typeof pageValue.favicon === "string")) {
          throw new Error("invalid page response");
        }
        return {
          ok: true,
          kind: "page",
          status: status,
          headers: headers,
          mode: pageValue.mode,
          html: pageValue.html,
          state: pageValue.state,
          props: pageValue.props,
          title: pageValue.title,
          lang: pageValue.lang,
          favicon: pageValue.favicon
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

  function finishError(opId, err) {
    if (!hasOwn(activeOps, opId)) {
      return;
    }
    outcomes[opId] = JSON.stringify({ ok: false, error: errorSummary(err) });
  }

  function finishSuccess(opId, value) {
    if (!hasOwn(activeOps, opId)) {
      return;
    }
    var outcome;
    try {
      outcome = buildSuccess(value);
    } catch (err) {
      finishError(opId, err);
      return;
    }
    if (hasOwn(activeOps, opId)) {
      outcomes[opId] = JSON.stringify(outcome);
    }
  }

  function handleResult(opId, result) {
    var then;
    if (result !== null && (typeof result === "object" || typeof result === "function")) {
      try {
        then = result.then;
      } catch (err) {
        finishError(opId, err);
        return "done";
      }
    }
    if (typeof then === "function") {
      try {
        Promise.resolve(result).then(
          function (value) { finishSuccess(opId, value); },
          function (err) { finishError(opId, err); }
        );
      } catch (err) {
        finishError(opId, err);
        return "done";
      }
      return "pending";
    }
    finishSuccess(opId, result);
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

  function finishTimerError(opId, err) {
    if (!hasOwn(activeOps, opId)) {
      return;
    }
    outcomes[opId] = JSON.stringify({ ok: false, error: errorSummary(err) });
  }

  function finishTimerSuccess(opId) {
    if (!hasOwn(activeOps, opId)) {
      return;
    }
    outcomes[opId] = JSON.stringify({ ok: true });
  }

  function handleTimerResult(opId, result) {
    var then;
    if (result !== null && (typeof result === "object" || typeof result === "function")) {
      try {
        then = result.then;
      } catch (err) {
        finishTimerError(opId, err);
        return "done";
      }
    }
    if (typeof then === "function") {
      try {
        Promise.resolve(result).then(
          function () { finishTimerSuccess(opId); },
          function (err) { finishTimerError(opId, err); }
        );
      } catch (err) {
        finishTimerError(opId, err);
        return "done";
      }
      return "pending";
    }
    finishTimerSuccess(opId);
    return "done";
  }

  function runTimer(opId, index) {
    activeOps[opId] = true;
    delete outcomes[opId];
    var timer = timers[index];
    if (timer === undefined) {
      finishTimerError(opId, new Error("timer not found"));
      return "done";
    }
    var result;
    try {
      result = timer.handler();
    } catch (err) {
      finishTimerError(opId, err);
      return "done";
    }
    return handleTimerResult(opId, result);
  }

  function dispatch(opId, method, path, ctxJson) {
    activeOps[opId] = true;
    delete outcomes[opId];

    var ctx;
    try {
      ctx = JSON.parse(ctxJson);
      attachContext(ctx);
    } catch (err) {
      finishError(opId, err);
      return "done";
    }

    try {
      var route = findRoute(String(method).toUpperCase(), path);
      if (route.type === "handler") {
        var result;
        try {
          result = route.handler(ctx);
        } catch (err) {
          finishError(opId, err);
          return "done";
        }
        return handleResult(opId, result);
      }
      if (route.type === "method-not-allowed") {
        finishSuccess(opId, makeMarker(
          responseTag, "json", 405,
          { ok: false, error: "方法不允许" },
          { "Allow": route.allow }
        ));
        return "done";
      }
      if (route.type === "api-not-found") {
        finishSuccess(opId, makeMarker(
          responseTag, "json", 404,
          { ok: false, error: "接口不存在" },
          null
        ));
        return "done";
      }
      if (route.type === "not-found") {
        return "fallback";
      }
      finishError(opId, new Error("invalid route state"));
      return "done";
    } catch (err) {
      finishError(opId, err);
      return "done";
    }
  }

  function dispatchNotFound(opId, ctxJson) {
    activeOps[opId] = true;
    delete outcomes[opId];
    var ctx;
    try {
      ctx = JSON.parse(ctxJson);
      attachContext(ctx);
    } catch (err) {
      finishError(opId, err);
      return "done";
    }
    try {
      var method = String(ctx.method || "").toUpperCase();
      if ((method === "GET" || method === "HEAD") && notFoundHandler !== null) {
        var result;
        try {
          result = notFoundHandler(ctx);
        } catch (err) {
          finishError(opId, err);
          return "done";
        }
        return handleResult(opId, result);
      }
      return "static404";
    } catch (err) {
      finishError(opId, err);
      return "done";
    }
  }

  function takeOutcome(opId) {
    var value = outcomes[opId];
    if (value === undefined) {
      return null;
    }
    delete outcomes[opId];
    delete activeOps[opId];
    return value;
  }

  function abandonOp(opId, dbRequestIdsJson) {
    delete outcomes[opId];
    delete activeOps[opId];
    for (var key in httpPending) {
      var entry = httpPending[key];
      if (entry && entry.op === opId) {
        delete httpPending[key];
      }
    }
    if (typeof dbRequestIdsJson === "string") {
      try {
        var dbIds = JSON.parse(dbRequestIdsJson);
        if (Array.isArray(dbIds)) {
          for (var dbi = 0; dbi < dbIds.length; dbi++) {
            delete dbPending[dbIds[dbi]];
          }
        }
      } catch (ignored) {}
    }
  }

  function createHttpPending(requestId, opId) {
    return new Promise(function (resolve, reject) {
      httpPending[requestId] = { resolve: resolve, reject: reject, op: opId };
    });
  }

  function settleHttpPending(requestId, ok, payloadJson) {
    var entry = httpPending[requestId];
    if (entry === undefined) {
      return false;
    }
    delete httpPending[requestId];
    if (ok) {
      var data;
      try {
        data = JSON.parse(payloadJson);
      } catch (err) {
        entry.reject(new Error("invalid http response payload"));
        return true;
      }
      entry.resolve(data);
      return true;
    }
    var info = null;
    try {
      info = JSON.parse(payloadJson);
    } catch (ignored) {}
    var code = (info && typeof info.code === "string") ? info.code : "HTTP_NETWORK";
    var message = (info && typeof info.message === "string")
      ? info.message
      : "http request failed";
    var error = new Error(message);
    error.code = code;
    entry.reject(error);
    return true;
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
    appBasePath = (typeof config.basePath === "string") ? config.basePath : "";
    defineReadOnly(app, "baseURL", config.baseURL);
    defineReadOnly(app, "assetVersion", config.assetVersion);
    var settings = config.settings;
    if (settings === null || settings === undefined || typeof settings !== "object") {
      settings = {};
    }
    defineReadOnly(app, "settings", deepFreeze(settings));

    if (config.databases && typeof config.databases === "object" &&
        config.databases.names && config.databases.names.length > 0) {
      dbMeta = {
        default: (typeof config.databases.default === "string") ? config.databases.default : null,
        drivers: Object.create(null)
      };
      var dbNames = config.databases.names;
      for (var dni = 0; dni < dbNames.length; dni++) {
        if (typeof dbNames[dni] === "string") {
          dbMeta.drivers[dbNames[dni]] = "sqlite";
        }
      }
      var dbDrivers = config.databases.drivers;
      if (dbDrivers && typeof dbDrivers === "object") {
        var driverKeys = Object.keys(dbDrivers);
        for (var ddi = 0; ddi < driverKeys.length; ddi++) {
          var driverName = driverKeys[ddi];
          if (hasOwn(dbMeta.drivers, driverName)) {
            dbMeta.drivers[driverName] = String(dbDrivers[driverName]).toLowerCase();
          }
        }
      }
      defineReadOnly(app, "db", makeAppDb());
    } else {
      dbMeta = null;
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
    global.__tessera_esm_builtin = loadBuiltinModule;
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
    global.__tessera_take_outcome = takeOutcome;
    global.__tessera_abandon_op = abandonOp;
    global.__tessera_http_create = createHttpPending;
    global.__tessera_http_settle = settleHttpPending;
    global.__tessera_complete_db = settleDbPending;
    global.__tessera_finish_load = function () {
      loading = false;
      global.__tessera_loading = false;
      try {
        delete global.__tessera_esm_builtin;
      } catch (ignored) {}
    };
    global.__tessera_loading = true;
    try {
      delete global.__tessera_boot;
    } catch (ignored) {}
  }

  global.__tessera_boot = boot;
})(globalThis, __tessera_native_log, __tessera_native_resolve_module,
   __tessera_db_start, __tessera_native_proxy, __tessera_load_builtin);
delete globalThis.__tessera_native_log;
delete globalThis.__tessera_native_resolve_module;
delete globalThis.__tessera_db_start;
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

enum Operation {
    Request(RequestOp),
    Timer(TimerOp),
}

struct RequestOp {
    req: RuntimeRequest,
    reply: Option<oneshot::Sender<Result<RuntimeResponse, RuntimeError>>>,
    path: String,
    route_label: String,
    is_api: bool,
    ctx_json: String,
    deadline: Instant,
}

struct TimerOp {
    timer_index: usize,
    deadline: Instant,
}

pub(crate) struct JsEngine {
    context: Context,
    executor: Rc<SimpleJobExecutor>,
    config: JsConfig,
    templates: TemplateSet,
    frontend: Option<FrontendBundle>,
    static_files: Option<StaticFiles>,
    timers: Vec<Timer>,
    proxy_builder: Rc<RefCell<Option<ProxyTableBuilder>>>,
    active_ops: Rc<RefCell<BTreeSet<u64>>>,
    shutdown: Arc<AtomicBool>,
    timers_stopped: Arc<AtomicBool>,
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
    pub(crate) fn load(
        config: JsConfig,
        event_tx: mpsc::Sender<WorkerEvent>,
        shutdown: Arc<AtomicBool>,
        timers_stopped: Arc<AtomicBool>,
    ) -> Result<Self, LoadError> {
        let (root, entry_path, source) = module::load_entry(&config.site_dir)?;
        let frontend = FrontendBundle::load(&config.site_dir).map_err(LoadError::from)?;
        let frontend_loader = frontend.as_ref().map(FrontendBundle::loader);
        let site_loader = Rc::new(SiteModuleLoader::new(root.clone(), frontend_loader.clone()));
        let template_deadline = Instant::now() + config.runtime_timeout;
        let templates = TemplateSet::load(&config.site_dir)
            .map_err(|err| LoadError::Load(format!("failed to load templates: {err}")))?;
        if deadline_passed(template_deadline) {
            return Err(load_timeout_error(&config.site_id));
        }
        let db_manager = if config.databases.is_empty() {
            None
        } else {
            let runtime = crate::runtime::shared()
                .map_err(|_| LoadError::Runtime("failed to create async runtime".to_string()))?;
            Some(Arc::new(DatabaseManager::new(
                config.site_id.clone(),
                config.databases.clone(),
                runtime.handle().clone(),
            )))
        };
        let executor = Rc::new(SimpleJobExecutor::new());
        let active_ops = Rc::new(RefCell::new(BTreeSet::new()));
        let context = ContextBuilder::new()
            .job_executor(executor.clone())
            .host_hooks(Rc::new(OpAwareHostHooks::new(active_ops.clone())))
            .module_loader(site_loader.clone())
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
            frontend,
            static_files: None,
            timers: Vec::new(),
            proxy_builder,
            active_ops,
            shutdown,
            timers_stopped,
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
            db_manager,
            engine.config.sites.clone(),
            engine.proxy_builder.clone(),
            event_tx,
        ));
        engine.eval_prelude()?;
        engine.boot(&root, &entry_path)?;
        // Site load budget covers entry evaluation, registration collection and
        // the final post-load job drain (host prelude/boot are fixed overhead).
        let deadline = Instant::now() + engine.config.runtime_timeout;
        if let Some(loader) = &frontend_loader {
            engine.install_frontend(loader, deadline)?;
        }
        let entry_kind = crate::esm::classify_source(&source, &entry_path, &mut engine.context)
            .map_err(|err| {
                if deadline_passed(deadline) {
                    load_timeout_error(&engine.config.site_id)
                } else {
                    engine.classify_load_error(&err)
                }
            })?;
        match entry_kind {
            SourceKind::CommonJs => {
                engine.run_entry(&source, &entry_path, &root, deadline)?;
            }
            SourceKind::Esm(module) => {
                site_loader
                    .server()
                    .insert_module(&entry_path, module.clone());
                engine.run_entry_esm(&module, deadline)?;
            }
        }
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

    fn install_frontend(
        &mut self,
        loader: &Rc<FrontendLoader>,
        deadline: Instant,
    ) -> Result<(), LoadError> {
        let runtime_module = crate::frontend::parse_runtime_module(loader, &mut self.context)
            .map_err(|err| self.classify_load_error(&err))?;
        self.eval_frontend_module(&runtime_module, deadline)?;
        let entry_module = crate::frontend::parse_entry_module(loader, &mut self.context)
            .map_err(|err| self.classify_load_error(&err))?;
        self.eval_frontend_module(&entry_module, deadline)?;

        let runtime_namespace = runtime_module.namespace(&mut self.context);
        let entry_default = crate::frontend::entry_default_export(&entry_module, &mut self.context)
            .map_err(|err| self.classify_load_error(&err))?;
        if !entry_default.is_callable() {
            return Err(LoadError::Load(
                "frontend/index.js must default export a component function".to_string(),
            ));
        }
        let global = self.context.global_object();
        global
            .set(
                js_string!("__tessera_frontend_runtime"),
                runtime_namespace,
                false,
                &mut self.context,
            )
            .map_err(|err| self.classify_load_error(&err))?;
        global
            .set(
                js_string!("__tessera_frontend_entry"),
                entry_default,
                false,
                &mut self.context,
            )
            .map_err(|err| self.classify_load_error(&err))?;
        let script = Script::parse(
            Source::from_bytes(crate::frontend::SSR_GLUE),
            None,
            &mut self.context,
        )
        .map_err(|err| self.classify_load_error(&err))?;
        script
            .evaluate(&mut self.context)
            .map_err(|err| self.classify_load_error(&err))?;
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&self.config.site_id));
        }
        Ok(())
    }

    fn run_entry_esm(&mut self, module: &Module, deadline: Instant) -> Result<(), LoadError> {
        let promise = module.load_link_evaluate(&mut self.context);
        match self.run_jobs_until(deadline) {
            Ok(JobRunOutcome::Completed) => {}
            Ok(JobRunOutcome::TimedOut) => {
                return Err(load_timeout_error(&self.config.site_id));
            }
            Err(err) => {
                if deadline_passed(deadline) {
                    return Err(load_timeout_error(&self.config.site_id));
                }
                return Err(self.classify_load_error(&err));
            }
        }
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&self.config.site_id));
        }
        match promise.state() {
            PromiseState::Fulfilled(_) => Ok(()),
            PromiseState::Rejected(value) => {
                let err = JsError::from_opaque(value);
                let summary = truncate_chars(&err.to_string(), 400);
                Err(LoadError::Load(format!(
                    "ES module entry evaluation failed: {summary}"
                )))
            }
            PromiseState::Pending => Err(LoadError::Load(
                "ES module entry evaluation is pending".to_string(),
            )),
        }
    }

    fn eval_frontend_module(
        &mut self,
        module: &Module,
        deadline: Instant,
    ) -> Result<(), LoadError> {
        let promise = module.load_link_evaluate(&mut self.context);
        match self.run_jobs_until(deadline) {
            Ok(JobRunOutcome::Completed) => {}
            Ok(JobRunOutcome::TimedOut) => {
                return Err(load_timeout_error(&self.config.site_id));
            }
            Err(err) => {
                if deadline_passed(deadline) {
                    return Err(load_timeout_error(&self.config.site_id));
                }
                return Err(self.classify_load_error(&err));
            }
        }
        if deadline_passed(deadline) {
            return Err(load_timeout_error(&self.config.site_id));
        }
        match promise.state() {
            PromiseState::Fulfilled(_) => Ok(()),
            PromiseState::Rejected(value) => {
                let err = JsError::from_opaque(value);
                let summary = truncate_chars(&err.to_string(), 400);
                Err(LoadError::Load(format!(
                    "frontend module evaluation failed: {summary}"
                )))
            }
            PromiseState::Pending => Err(LoadError::Load(
                "frontend module evaluation is pending".to_string(),
            )),
        }
    }

    fn eval_prelude(&mut self) -> Result<(), LoadError> {
        self.eval_raw(PRELUDE_JS)
            .map(|_| ())
            .map_err(|err| self.classify_load_error(&err))
    }

    fn boot(&mut self, root: &Path, entry_path: &Path) -> Result<(), LoadError> {
        let root_dir = module::path_to_string(root).map_err(LoadError::Load)?;
        let root_path = module::path_to_string(entry_path).map_err(LoadError::Load)?;
        let mut boot_config = serde_json::json!({
            "baseURL": self.config.base_url,
            "basePath": base_path_from_url(&self.config.base_url),
            "assetVersion": self.config.asset_version,
            "settings": self.config.settings,
            "rootDir": root_dir,
            "rootPath": root_path,
        });
        if !self.config.databases.is_empty() {
            let names: Vec<String> = self.config.databases.keys().cloned().collect();
            let default_name = self
                .config
                .databases
                .iter()
                .find(|(_, db)| db.default)
                .map(|(name, _)| name.clone())
                .or_else(|| {
                    if self.config.databases.len() == 1 {
                        self.config.databases.keys().next().cloned()
                    } else {
                        None
                    }
                });
            let mut drivers = serde_json::Map::new();
            for (name, db) in &self.config.databases {
                drivers.insert(
                    name.clone(),
                    Value::String(db.driver.trim().to_ascii_lowercase()),
                );
            }
            boot_config["databases"] = serde_json::json!({
                "names": names,
                "default": default_name,
                "drivers": drivers,
            });
        }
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

    fn next_wake(
        &self,
        ops: &BTreeMap<u64, Operation>,
        active_timer: Option<u64>,
        disconnected: bool,
        timers_stopped: bool,
    ) -> Option<Instant> {
        let mut wake: Option<Instant> = None;
        for op in ops.values() {
            let deadline = match op {
                Operation::Request(request) => request.deadline,
                Operation::Timer(timer) => timer.deadline,
            };
            wake = Some(match wake {
                Some(current) => current.min(deadline),
                None => deadline,
            });
        }
        if !disconnected
            && !timers_stopped
            && active_timer.is_none()
            && let Some(due) = self.timers.iter().map(|timer| timer.next_due).min()
        {
            wake = Some(match wake {
                Some(current) => current.min(due),
                None => due,
            });
        }
        wake
    }

    fn next_due_timer_index(&self, now: Instant) -> Option<usize> {
        self.timers.iter().position(|timer| timer.next_due <= now)
    }

    fn cleanup_on_shutdown(&mut self, ops: &mut BTreeMap<u64, Operation>) {
        self.set_current_op(None);
        if let Some(state) = self.context.get_data::<HostState>() {
            state.cancel_all_ops();
        }
        self.active_ops.borrow_mut().clear();
        // Dropping pending operations abandons JS state and drops reply senders
        // so the host observes Unavailable instead of waiting for old JS.
        ops.clear();
    }

    pub(crate) fn run(mut self, rx: mpsc::Receiver<WorkerEvent>) {
        let mut next_op_id: u64 = 1;
        let mut ops: BTreeMap<u64, Operation> = BTreeMap::new();
        let mut active_timer: Option<u64> = None;
        let mut disconnected = false;

        loop {
            if self.shutdown.load(Ordering::Acquire) {
                self.cleanup_on_shutdown(&mut ops);
                break;
            }
            self.advance_operations(&mut ops, &mut active_timer);
            if self.shutdown.load(Ordering::Acquire) {
                self.cleanup_on_shutdown(&mut ops);
                break;
            }

            if disconnected && ops.is_empty() {
                break;
            }

            if !disconnected
                && !self.timers_stopped.load(Ordering::Acquire)
                && active_timer.is_none()
                && let Some(timer_index) = self.next_due_timer_index(Instant::now())
            {
                if self.shutdown.load(Ordering::Acquire) {
                    self.cleanup_on_shutdown(&mut ops);
                    break;
                }
                let op_id = next_op_id;
                next_op_id += 1;
                self.start_timer(op_id, timer_index, &mut ops, &mut active_timer);
                self.set_current_op(None);
                continue;
            }

            let timers_stopped = self.timers_stopped.load(Ordering::Acquire);
            let wake = self.next_wake(&ops, active_timer, disconnected, timers_stopped);
            if disconnected {
                let Some(wake_at) = wake else {
                    break;
                };
                let now = Instant::now();
                if wake_at > now {
                    std::thread::sleep(wake_at - now);
                }
                continue;
            }
            let event = match wake {
                Some(wake_at) => {
                    let now = Instant::now();
                    if wake_at <= now {
                        continue;
                    }
                    match rx.recv_timeout(wake_at - now) {
                        Ok(event) => Some(event),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => {
                            disconnected = true;
                            None
                        }
                    }
                }
                None => match rx.recv() {
                    Ok(event) => Some(event),
                    Err(_) => {
                        disconnected = true;
                        None
                    }
                },
            };
            let Some(event) = event else {
                continue;
            };
            if self.shutdown.load(Ordering::Acquire) {
                self.cleanup_on_shutdown(&mut ops);
                break;
            }
            match event {
                WorkerEvent::Request { req, reply } => {
                    let op_id = next_op_id;
                    next_op_id += 1;
                    self.start_request(op_id, *req, reply, &mut ops);
                    self.set_current_op(None);
                }
                WorkerEvent::HttpComplete(completion) => {
                    self.handle_http_complete(&mut ops, &mut active_timer, completion);
                    self.set_current_op(None);
                }
                WorkerEvent::DbComplete(completion) => {
                    self.handle_db_complete(&mut ops, &mut active_timer, completion);
                    self.set_current_op(None);
                }
                WorkerEvent::StopTimers => {}
                WorkerEvent::Shutdown => {
                    self.cleanup_on_shutdown(&mut ops);
                    break;
                }
            }
        }
        let leftover: Vec<u64> = ops.keys().copied().collect();
        for op_id in leftover {
            self.abandon_op(op_id);
        }
        ops.clear();
        self.active_ops.borrow_mut().clear();
        self.set_current_op(None);
    }

    fn advance_operations(
        &mut self,
        ops: &mut BTreeMap<u64, Operation>,
        active_timer: &mut Option<u64>,
    ) {
        let request_ids: Vec<u64> = ops
            .iter()
            .filter_map(|(id, op)| matches!(op, Operation::Request(_)).then_some(*id))
            .collect();
        for op_id in request_ids {
            let (route_label, is_api, path, deadline) = match ops.get(&op_id) {
                Some(Operation::Request(op)) => (
                    op.route_label.clone(),
                    op.is_api,
                    op.path.clone(),
                    op.deadline,
                ),
                _ => continue,
            };
            if deadline_passed(deadline) {
                let result = Err(self.timeout_failure(&route_label));
                self.complete_request_op(ops, op_id, result);
                continue;
            }
            match self.take_outcome(op_id) {
                Ok(Some(raw)) => {
                    let result =
                        self.finish_from_outcome_raw(&raw, is_api, &route_label, &path, deadline);
                    self.complete_request_op(ops, op_id, result);
                }
                Ok(None) => {}
                Err(err) => {
                    let result = if deadline_passed(deadline) {
                        Err(self.timeout_failure(&route_label))
                    } else {
                        self.handle_eval_error(err, is_api, &route_label)
                    };
                    self.complete_request_op(ops, op_id, result);
                }
            }
        }

        if let Some(timer_id) = *active_timer {
            let timer_info = match ops.get(&timer_id) {
                Some(Operation::Timer(op)) => Some((op.timer_index, op.deadline)),
                _ => None,
            };
            let Some((timer_index, deadline)) = timer_info else {
                *active_timer = None;
                return;
            };
            let js_index = self
                .timers
                .get(timer_index)
                .map(|timer| timer.js_index)
                .unwrap_or(timer_index);
            if deadline_passed(deadline) {
                self.log_timer_error(js_index, "timeout");
                self.complete_timer_op(ops, active_timer, timer_id, timer_index);
                return;
            }
            match self.take_outcome(timer_id) {
                Ok(Some(raw)) => {
                    if deadline_passed(deadline) {
                        self.log_timer_error(js_index, "timeout");
                    } else {
                        self.report_timer_outcome_raw(js_index, &raw);
                    }
                    self.complete_timer_op(ops, active_timer, timer_id, timer_index);
                }
                Ok(None) => {}
                Err(err) => {
                    let summary = if is_runtime_limit_error(&err) || deadline_passed(deadline) {
                        "timeout".to_string()
                    } else {
                        truncate_chars(&err.to_string(), 512)
                    };
                    self.log_timer_error(js_index, &summary);
                    self.complete_timer_op(ops, active_timer, timer_id, timer_index);
                }
            }
        }
    }

    fn start_request(
        &mut self,
        op_id: u64,
        req: RuntimeRequest,
        reply: oneshot::Sender<Result<RuntimeResponse, RuntimeError>>,
        ops: &mut BTreeMap<u64, Operation>,
    ) {
        if let Some(frontend) = &self.frontend
            && let Some(response) = frontend.serve_asset(&req)
        {
            let _ = reply.send(Ok(response));
            return;
        }
        let deadline = Instant::now() + self.config.runtime_timeout;
        let method = req.method.as_str().to_ascii_uppercase();
        let path = req.uri.path().to_string();
        let route_label = format!("{method} {path}");
        let is_api = path == "/api" || path.starts_with("/api/");
        self.active_ops.borrow_mut().insert(op_id);
        if let Some(state) = self.context.get_data::<HostState>() {
            state.register_op(op_id, deadline);
        }
        self.set_route(&route_label);
        self.configure_limits();
        self.set_current_op(Some(op_id));
        let ctx_json = build_ctx_json(&req);
        let mut op = RequestOp {
            req,
            reply: Some(reply),
            path,
            route_label,
            is_api,
            ctx_json,
            deadline,
        };

        let dispatch_code = format!(
            "__tessera_dispatch({}, {}, {}, {})",
            op_id,
            js_string_literal(&method),
            js_string_literal(&op.path),
            js_string_literal(&op.ctx_json)
        );
        let value =
            match self.eval_request_script(&dispatch_code, op.deadline, op.is_api, &op.route_label)
            {
                Ok(value) => value,
                Err(result) => {
                    self.finish_request_op(op_id, &mut op, result);
                    return;
                }
            };
        let Some(mut state) = self.parse_state(value, &op.route_label) else {
            let result = Ok(response::handler_error_response(op.is_api));
            self.finish_request_op(op_id, &mut op, result);
            return;
        };

        if state == "fallback" {
            if let Some(resp) = self.serve_static(&op.req, &op.route_label) {
                let result = if deadline_passed(op.deadline) {
                    Err(self.timeout_failure(&op.route_label))
                } else {
                    Ok(resp)
                };
                self.finish_request_op(op_id, &mut op, result);
                return;
            }
            if deadline_passed(op.deadline) {
                let result = Err(self.timeout_failure(&op.route_label));
                self.finish_request_op(op_id, &mut op, result);
                return;
            }
            let not_found_code = format!(
                "__tessera_dispatch_not_found({}, {})",
                op_id,
                js_string_literal(&op.ctx_json)
            );
            let value = match self.eval_request_script(
                &not_found_code,
                op.deadline,
                op.is_api,
                &op.route_label,
            ) {
                Ok(value) => value,
                Err(result) => {
                    self.finish_request_op(op_id, &mut op, result);
                    return;
                }
            };
            let Some(not_found_state) = self.parse_state(value, &op.route_label) else {
                let result = Ok(response::handler_error_response(op.is_api));
                self.finish_request_op(op_id, &mut op, result);
                return;
            };
            state = not_found_state;
            if state == "static404" {
                let result = match self.serve_static_404(&op.req, op.is_api, &op.route_label) {
                    Ok(resp) => {
                        if deadline_passed(op.deadline) {
                            Err(self.timeout_failure(&op.route_label))
                        } else {
                            Ok(resp)
                        }
                    }
                    Err(err) => Err(err),
                };
                self.finish_request_op(op_id, &mut op, result);
                return;
            }
        }

        match state.as_str() {
            "done" | "pending" => {
                match self.run_jobs_until(op.deadline) {
                    Ok(JobRunOutcome::Completed) => {}
                    Ok(JobRunOutcome::TimedOut) => {
                        let result = Err(self.timeout_failure(&op.route_label));
                        self.finish_request_op(op_id, &mut op, result);
                        return;
                    }
                    Err(err) => {
                        let result = if deadline_passed(op.deadline) {
                            Err(self.timeout_failure(&op.route_label))
                        } else {
                            self.handle_eval_error(err, op.is_api, &op.route_label)
                        };
                        self.finish_request_op(op_id, &mut op, result);
                        return;
                    }
                }
                if deadline_passed(op.deadline) {
                    let result = Err(self.timeout_failure(&op.route_label));
                    self.finish_request_op(op_id, &mut op, result);
                    return;
                }
                match self.take_outcome(op_id) {
                    Ok(Some(raw)) => {
                        let result = self.finish_from_outcome_raw(
                            &raw,
                            op.is_api,
                            &op.route_label,
                            &op.path,
                            op.deadline,
                        );
                        self.finish_request_op(op_id, &mut op, result);
                    }
                    Ok(None) => {
                        if state == "done" {
                            if deadline_passed(op.deadline) {
                                let result = Err(self.timeout_failure(&op.route_label));
                                self.finish_request_op(op_id, &mut op, result);
                            } else {
                                tracing::error!(
                                    site = %self.config.site_id,
                                    route = %op.route_label,
                                    "js handler completed without an outcome"
                                );
                                let result = Ok(response::handler_error_response(op.is_api));
                                self.finish_request_op(op_id, &mut op, result);
                            }
                        } else {
                            ops.insert(op_id, Operation::Request(op));
                        }
                    }
                    Err(err) => {
                        let result = if deadline_passed(op.deadline) {
                            Err(self.timeout_failure(&op.route_label))
                        } else {
                            self.handle_eval_error(err, op.is_api, &op.route_label)
                        };
                        self.finish_request_op(op_id, &mut op, result);
                    }
                }
            }
            other => {
                tracing::error!(
                    site = %self.config.site_id,
                    route = %op.route_label,
                    state = %other,
                    "js dispatch returned an unknown state"
                );
                let result = Ok(response::handler_error_response(op.is_api));
                self.finish_request_op(op_id, &mut op, result);
            }
        }
    }

    fn eval_request_script(
        &mut self,
        code: &str,
        deadline: Instant,
        is_api: bool,
        route: &str,
    ) -> Result<JsValue, Result<RuntimeResponse, RuntimeError>> {
        match self.eval_raw(code) {
            Ok(value) => {
                if deadline_passed(deadline) {
                    Err(Err(self.timeout_failure(route)))
                } else {
                    Ok(value)
                }
            }
            Err(err) => {
                if deadline_passed(deadline) {
                    Err(Err(self.timeout_failure(route)))
                } else {
                    Err(self.handle_eval_error(err, is_api, route))
                }
            }
        }
    }

    fn start_timer(
        &mut self,
        op_id: u64,
        timer_index: usize,
        ops: &mut BTreeMap<u64, Operation>,
        active_timer: &mut Option<u64>,
    ) {
        let Some(timer) = self.timers.get(timer_index) else {
            return;
        };
        let js_index = timer.js_index;
        let deadline = Instant::now() + self.config.runtime_timeout;
        self.active_ops.borrow_mut().insert(op_id);
        if let Some(state) = self.context.get_data::<HostState>() {
            state.register_op(op_id, deadline);
        }
        *active_timer = Some(op_id);
        ops.insert(
            op_id,
            Operation::Timer(TimerOp {
                timer_index,
                deadline,
            }),
        );
        self.set_route(&format!("timer:{js_index}"));
        self.configure_limits();
        self.set_current_op(Some(op_id));

        let code = format!("__tessera_run_timer({op_id}, {js_index})");
        let value = match self.eval_raw(&code) {
            Ok(value) => {
                if deadline_passed(deadline) {
                    self.log_timer_error(js_index, "timeout");
                    self.complete_timer_op(ops, active_timer, op_id, timer_index);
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
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
                return;
            }
        };
        let state = match value.as_string() {
            Some(state) => state.to_std_string_lossy(),
            None => {
                self.log_timer_error(js_index, "timer returned an invalid state");
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
                return;
            }
        };
        if state != "done" && state != "pending" {
            self.log_timer_error(js_index, &format!("unknown timer state: {state}"));
            self.complete_timer_op(ops, active_timer, op_id, timer_index);
            return;
        }
        match self.run_jobs_until(deadline) {
            Ok(JobRunOutcome::Completed) => {}
            Ok(JobRunOutcome::TimedOut) => {
                self.log_timer_error(js_index, "timeout");
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
                return;
            }
            Err(err) => {
                let summary = if is_runtime_limit_error(&err) || deadline_passed(deadline) {
                    "timeout".to_string()
                } else {
                    truncate_chars(&err.to_string(), 512)
                };
                self.log_timer_error(js_index, &summary);
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
                return;
            }
        }
        if deadline_passed(deadline) {
            self.log_timer_error(js_index, "timeout");
            self.complete_timer_op(ops, active_timer, op_id, timer_index);
            return;
        }
        match self.take_outcome(op_id) {
            Ok(Some(raw)) => {
                if deadline_passed(deadline) {
                    self.log_timer_error(js_index, "timeout");
                } else {
                    self.report_timer_outcome_raw(js_index, &raw);
                }
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
            }
            Ok(None) => {
                if state == "done" {
                    self.log_timer_error(js_index, "timer completed without an outcome");
                    self.complete_timer_op(ops, active_timer, op_id, timer_index);
                }
            }
            Err(err) => {
                if deadline_passed(deadline) {
                    self.log_timer_error(js_index, "timeout");
                } else {
                    self.log_timer_error(js_index, &truncate_chars(&err.to_string(), 512));
                }
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
            }
        }
    }

    fn finish_request_op(
        &mut self,
        op_id: u64,
        op: &mut RequestOp,
        result: Result<RuntimeResponse, RuntimeError>,
    ) {
        self.abandon_op(op_id);
        reply_request(op, result);
    }

    fn complete_request_op(
        &mut self,
        ops: &mut BTreeMap<u64, Operation>,
        op_id: u64,
        result: Result<RuntimeResponse, RuntimeError>,
    ) {
        self.abandon_op(op_id);
        if let Some(Operation::Request(mut op)) = ops.remove(&op_id) {
            reply_request(&mut op, result);
        }
    }

    fn complete_timer_op(
        &mut self,
        ops: &mut BTreeMap<u64, Operation>,
        active_timer: &mut Option<u64>,
        op_id: u64,
        timer_index: usize,
    ) {
        self.abandon_op(op_id);
        ops.remove(&op_id);
        if *active_timer == Some(op_id) {
            *active_timer = None;
        }
        let schedule = self
            .timers
            .get(timer_index)
            .map(|timer| timer.schedule.clone());
        let after = Instant::now();
        let next_due = match schedule {
            Some(TimerSchedule::Every(interval)) => after.checked_add(interval),
            Some(TimerSchedule::Cron(schedule)) => next_cron_due(&schedule, after),
            None => None,
        };
        if let Some(next_due) = next_due
            && let Some(timer) = self.timers.get_mut(timer_index)
        {
            timer.next_due = next_due;
        }
    }

    fn take_outcome(&mut self, op_id: u64) -> JsResult<Option<String>> {
        let value = self.eval_raw(&format!("__tessera_take_outcome({op_id})"))?;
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

    fn abandon_op(&mut self, op_id: u64) {
        self.active_ops.borrow_mut().remove(&op_id);
        let mut db_ids = Vec::new();
        if let Some(state) = self.context.get_data::<HostState>() {
            if let Some(token) = state.take_op_token(op_id) {
                token.cancel();
            }
            state.release_op_http(op_id);
            db_ids = state.release_op_db(op_id);
            state.cancel_operation_transactions(op_id);
        }
        if host_current_op(&self.context) == Some(op_id) {
            set_host_current_op(&self.context, None);
        }
        let db_ids_json = serde_json::to_string(&db_ids).unwrap_or_else(|_| "[]".to_string());
        if let Err(err) = self.eval_raw(&format!(
            "__tessera_abandon_op({op_id}, {})",
            js_string_literal(&db_ids_json)
        )) {
            tracing::error!(
                site = %self.config.site_id,
                error = %truncate_chars(&err.to_string(), 512),
                "js operation cleanup failed"
            );
        }
    }

    fn handle_db_complete(
        &mut self,
        ops: &mut BTreeMap<u64, Operation>,
        active_timer: &mut Option<u64>,
        completion: DbCompletion,
    ) {
        let op_id = completion.op_id;
        let Some(op) = ops.get(&op_id) else {
            // Operation already finished/cancelled; drop stale completion.
            return;
        };
        let (deadline, route_label, is_api, timer_index) = match op {
            Operation::Request(request) => (
                request.deadline,
                request.route_label.clone(),
                request.is_api,
                None,
            ),
            Operation::Timer(timer) => {
                let js_index = self
                    .timers
                    .get(timer.timer_index)
                    .map(|timer| timer.js_index)
                    .unwrap_or(timer.timer_index);
                (
                    timer.deadline,
                    format!("timer:{js_index}"),
                    false,
                    Some(timer.timer_index),
                )
            }
        };
        if deadline_passed(deadline) {
            // Let advance_operations record the operation timeout; the late
            // completion is ignored.
            return;
        }
        let consumed = match self.context.get_data::<HostState>() {
            Some(state) => state.release_db_request(op_id, completion.request_id),
            None => false,
        };
        if !consumed {
            return;
        }
        if completion.result.is_err() {
            // A failed begin must release its ownership record. Transaction
            // ids are the begin request id, so this only matches begin errors.
            let failed_begin = match self.context.get_data::<HostState>() {
                Some(state) => {
                    if state.untrack_transaction(completion.request_id).is_some() {
                        state.db.clone().map(|db| (db, completion.request_id))
                    } else {
                        None
                    }
                }
                None => None,
            };
            if let Some((db, tx_id)) = failed_begin {
                db.cancel_transaction(tx_id);
            }
        }
        let (ok, payload) = bridge::completion_payload(&completion.result);
        self.set_route(&route_label);
        self.set_current_op(Some(op_id));
        let settle_result =
            bridge::settle_pending(&mut self.context, completion.request_id, ok, &payload);
        let job_result = match settle_result {
            Ok(_) => self.run_jobs_until(deadline),
            Err(err) => Err(err),
        };
        self.set_current_op(None);
        if let Err(err) = job_result {
            if let Some(timer_index) = timer_index {
                let summary = if is_runtime_limit_error(&err) || deadline_passed(deadline) {
                    "timeout".to_string()
                } else {
                    truncate_chars(&err.to_string(), 512)
                };
                let js_index = self
                    .timers
                    .get(timer_index)
                    .map(|timer| timer.js_index)
                    .unwrap_or(timer_index);
                self.log_timer_error(js_index, &summary);
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
            } else {
                let result = if deadline_passed(deadline) {
                    Err(self.timeout_failure(&route_label))
                } else {
                    self.handle_eval_error(err, is_api, &route_label)
                };
                self.complete_request_op(ops, op_id, result);
            }
        }
    }

    fn handle_http_complete(
        &mut self,
        ops: &mut BTreeMap<u64, Operation>,
        active_timer: &mut Option<u64>,
        completion: HttpCompletion,
    ) {
        let op_id = completion.op_id;
        let Some(op) = ops.get(&op_id) else {
            // Operation already finished/cancelled; drop stale completion.
            return;
        };
        let (deadline, route_label, is_api, timer_index) = match op {
            Operation::Request(request) => (
                request.deadline,
                request.route_label.clone(),
                request.is_api,
                None,
            ),
            Operation::Timer(timer) => {
                let js_index = self
                    .timers
                    .get(timer.timer_index)
                    .map(|timer| timer.js_index)
                    .unwrap_or(timer.timer_index);
                (
                    timer.deadline,
                    format!("timer:{js_index}"),
                    false,
                    Some(timer.timer_index),
                )
            }
        };
        if deadline_passed(deadline) {
            // Let advance_operations record the operation timeout; the late
            // completion is ignored.
            return;
        }
        let consumed = match self.context.get_data::<HostState>() {
            Some(state) => state.release_http_request(op_id, completion.request_id),
            None => false,
        };
        if !consumed {
            return;
        }
        let (ok, payload) = builtins_http::completion_payload(&completion.result);
        self.set_route(&route_label);
        self.set_current_op(Some(op_id));
        let settle_result =
            builtins_http::settle_pending(&mut self.context, completion.request_id, ok, &payload);
        let job_result = match settle_result {
            Ok(_) => self.run_jobs_until(deadline),
            Err(err) => Err(err),
        };
        self.set_current_op(None);
        if let Err(err) = job_result {
            if let Some(timer_index) = timer_index {
                let summary = if is_runtime_limit_error(&err) || deadline_passed(deadline) {
                    "timeout".to_string()
                } else {
                    truncate_chars(&err.to_string(), 512)
                };
                let js_index = self
                    .timers
                    .get(timer_index)
                    .map(|timer| timer.js_index)
                    .unwrap_or(timer_index);
                self.log_timer_error(js_index, &summary);
                self.complete_timer_op(ops, active_timer, op_id, timer_index);
            } else {
                let result = if deadline_passed(deadline) {
                    Err(self.timeout_failure(&route_label))
                } else {
                    self.handle_eval_error(err, is_api, &route_label)
                };
                self.complete_request_op(ops, op_id, result);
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

    fn set_current_op(&self, op_id: Option<u64>) {
        set_host_current_op(&self.context, op_id);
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
                if parsed.kind == ResponseKind::Page {
                    let Some(page) = parsed.page.take() else {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            "js page response is missing a payload"
                        );
                        return Ok(response::handler_error_response(is_api));
                    };
                    let Some(frontend) = &self.frontend else {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            "js page response requires a frontend bundle"
                        );
                        return Ok(response::handler_error_response(is_api));
                    };
                    let html =
                        crate::frontend::render_page_shell(&self.config.base_url, frontend, &page);
                    if deadline_passed(deadline) {
                        return Err(self.timeout_failure(route));
                    }
                    if html.len() > self.config.max_response_body {
                        tracing::error!(
                            site = %self.config.site_id,
                            route = %route,
                            "js page response body exceeded limit"
                        );
                        return Ok(response::handler_error_response(is_api));
                    }
                    return Ok(response::html_response(parsed.status, html));
                }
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

fn reply_request(op: &mut RequestOp, result: Result<RuntimeResponse, RuntimeError>) {
    if let Some(reply) = op.reply.take() {
        let _ = reply.send(result);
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

fn base_path_from_url(base_url: &str) -> String {
    match url::Url::parse(base_url) {
        Ok(parsed) => {
            let path = parsed.path().trim_end_matches('/');
            if path.is_empty() {
                String::new()
            } else {
                path.to_string()
            }
        }
        Err(_) => String::new(),
    }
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
            databases: Default::default(),
            sites: None,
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

    fn load_engine(dir: &Path, timeout_ms: u64) -> JsEngine {
        let (tx, _rx) = mpsc::channel::<WorkerEvent>();
        JsEngine::load(
            test_config(dir, timeout_ms),
            tx,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap()
    }

    fn run_request(engine: JsEngine, req: RuntimeRequest) -> Result<RuntimeResponse, RuntimeError> {
        let (tx, rx) = mpsc::channel::<WorkerEvent>();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        tx.send(WorkerEvent::Request {
            req: Box::new(req),
            reply: reply_tx,
        })
        .unwrap();
        drop(tx);
        engine.run(rx);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            reply_rx.await.unwrap_or_else(|_| {
                Err(RuntimeError::Unavailable(
                    "test worker stopped before replying".to_string(),
                ))
            })
        })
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
        let mut engine = load_engine(dir.path(), 2000);
        engine.config.runtime_timeout = Duration::ZERO;
        let err = run_request(engine, test_request(Method::GET, "/"))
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
        let mut engine = load_engine(dir.path(), 2000);
        engine.config.runtime_timeout = Duration::ZERO;
        let err = run_request(engine, test_request(Method::GET, "/"))
            .expect_err("slow template render must not report success after deadline");
        assert!(matches!(err, RuntimeError::Timeout), "{err:?}");
    }

    #[test]
    fn promise_continuation_keeps_originating_operation_affinity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.js"),
            r#"
          var release = null;
          app.every(10, function () {
            if (release) {
              var fn = release;
              release = null;
              fn();
            }
          });
          app.get("/start", async function () {
            var origin = __test_current_op();
            await new Promise(function (resolve) { release = resolve; });
            return { origin: origin, seen: __test_current_op() };
          });
        "#,
        )
        .unwrap();
        let mut engine = load_engine(dir.path(), 2000);
        engine
            .context
            .register_global_builtin_callable(
                js_string!("__test_current_op"),
                0,
                boa_engine::NativeFunction::from_copy_closure(|_, _, context| {
                    let current = context
                        .get_data::<HostState>()
                        .and_then(|state| state.current_op.get());
                    Ok(match current {
                        Some(op_id) => JsValue::from(op_id as f64),
                        None => JsValue::null(),
                    })
                }),
            )
            .unwrap();

        let (tx, rx) = mpsc::channel::<WorkerEvent>();
        let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
        tx.send(WorkerEvent::Request {
            req: Box::new(test_request(Method::GET, "/start")),
            reply: reply_tx,
        })
        .unwrap();
        let producer = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let result = runtime.block_on(reply_rx);
            let _ = tx.send(WorkerEvent::Shutdown);
            result
        });
        engine.run(rx);
        let response = producer.join().unwrap().unwrap().unwrap();
        assert_eq!(response.status, http::StatusCode::OK);
        let body: Value = serde_json::from_slice(&response.body).unwrap();
        assert!(
            body["origin"].as_u64().is_some(),
            "handler must run under an active op: {body}"
        );
        assert_eq!(
            body["seen"], body["origin"],
            "timer-resolved continuation must keep request op affinity: {body}"
        );
    }

    #[test]
    fn timed_out_promise_continuation_has_no_active_operation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.js"),
            r#"
          var release = null;
          var seen = "unset";
          app.get("/late", async function () {
            await new Promise(function (resolve) { release = resolve; });
            seen = __test_current_op();
            return { seen: seen };
          });
          app.get("/release", function () {
            if (release) {
              var fn = release;
              release = null;
              fn();
            }
            return { released: true };
          });
          app.get("/probe", function () { return { seen: seen }; });
        "#,
        )
        .unwrap();
        let mut engine = load_engine(dir.path(), 50);
        engine
            .context
            .register_global_builtin_callable(
                js_string!("__test_current_op"),
                0,
                boa_engine::NativeFunction::from_copy_closure(|_, _, context| {
                    let current = context
                        .get_data::<HostState>()
                        .and_then(|state| state.current_op.get());
                    Ok(match current {
                        Some(op_id) => JsValue::from(op_id as f64),
                        None => JsValue::null(),
                    })
                }),
            )
            .unwrap();

        let (tx, rx) = mpsc::channel::<WorkerEvent>();
        let producer = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let send = |uri: &str| {
                let (reply_tx, reply_rx) = tokio::sync::oneshot::channel();
                tx.send(WorkerEvent::Request {
                    req: Box::new(test_request(Method::GET, uri)),
                    reply: reply_tx,
                })
                .unwrap();
                runtime.block_on(reply_rx).unwrap()
            };
            let late = send("/late");
            let released = send("/release");
            let probe = send("/probe");
            let _ = tx.send(WorkerEvent::Shutdown);
            (late, released, probe)
        });
        engine.run(rx);
        let (late, released, probe) = producer.join().unwrap();
        assert!(matches!(&late, Err(RuntimeError::Timeout)), "{late:?}");
        assert_eq!(released.unwrap().status, http::StatusCode::OK);
        let probe = probe.unwrap();
        assert_eq!(probe.status, http::StatusCode::OK);
        let body: Value = serde_json::from_slice(&probe.body).unwrap();
        assert!(
            body["seen"].is_null(),
            "timed-out continuation must not run as an active operation: {body}"
        );
    }

    #[test]
    fn entry_load_times_out_when_deadline_already_elapsed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.js"),
            "app.get(\"/\", function(){ return \"ok\"; });",
        )
        .unwrap();
        let mut engine = load_engine(dir.path(), 2000);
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
