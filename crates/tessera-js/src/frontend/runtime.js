// Tessera frontend runtime. Pure ESM; runs in modern browsers and in Boa (SSR).
//
// Public API:
//   html, signal, computed, effect, batch, untrack, useSignal, useEffect,
//   useMemo, bind, router, navigate, link, renderToString, start, mount,
//   hydrate, createRoot, flushSync

const VNODE = Symbol.for("tessera.vnode");
const MODEL = Symbol.for("tessera.model");

const VOID_TAGS = new Set([
  "area", "base", "br", "col", "embed", "hr", "img", "input", "link",
  "meta", "param", "source", "track", "wbr"
]);

const BOOLEAN_ATTRS = new Set([
  "allowfullscreen", "async", "autofocus", "autoplay", "checked", "controls",
  "default", "defer", "disabled", "formnovalidate", "hidden", "inert", "ismap",
  "itemscope", "loop", "multiple", "muted", "nomodule", "novalidate", "open",
  "playsinline", "readonly", "required", "reversed", "selected"
]);

const UNITLESS_STYLES = new Set([
  "animation-iteration-count", "border-image-outset", "border-image-slice",
  "border-image-width", "box-flex", "box-flex-group", "box-ordinal-group",
  "column-count", "columns", "flex", "flex-grow", "flex-positive",
  "flex-shrink", "flex-negative", "flex-order", "grid-area", "grid-column",
  "grid-column-end", "grid-column-span", "grid-column-start", "grid-row",
  "grid-row-end", "grid-row-span", "grid-row-start", "font-weight",
  "line-clamp", "line-height", "opacity", "order", "orphans", "tab-size",
  "widows", "z-index", "zoom", "fill-opacity", "flood-opacity",
  "stop-opacity", "stroke-dasharray", "stroke-dashoffset", "stroke-miterlimit",
  "stroke-opacity", "stroke-width"
]);

const ATTR_ALIASES = {
  className: "class",
  htmlFor: "for",
  tabIndex: "tabindex",
  readOnly: "readonly",
  maxLength: "maxlength",
  minLength: "minlength",
  autoComplete: "autocomplete",
  autoFocus: "autofocus",
  autoPlay: "autoplay",
  colSpan: "colspan",
  rowSpan: "rowspan",
  spellCheck: "spellcheck",
  contentEditable: "contenteditable",
  crossOrigin: "crossorigin",
  dateTime: "datetime",
  encType: "enctype",
  formAction: "formaction",
  formMethod: "formmethod",
  inputMode: "inputmode",
  noValidate: "novalidate",
  srcDoc: "srcdoc",
  srcSet: "srcset",
  useMap: "usemap",
  acceptCharset: "accept-charset",
  httpEquiv: "http-equiv"
};

const EVENT_ALIASES = {
  doubleclick: "dblclick"
};

function isPlainObject(value) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isVNode(value) {
  return value !== null && typeof value === "object" && value[VNODE] === true;
}

function escapeHtml(value) {
  return String(value)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function escapeAttr(value) {
  return escapeHtml(value).replace(/"/g, "&quot;");
}

function classToString(value) {
  if (value === null || value === undefined || value === false || value === true) {
    return "";
  }
  if (typeof value === "string" || typeof value === "number") {
    return String(value);
  }
  if (Array.isArray(value)) {
    const parts = [];
    for (let i = 0; i < value.length; i++) {
      const part = classToString(value[i]);
      if (part !== "") {
        parts.push(part);
      }
    }
    return parts.join(" ");
  }
  if (typeof value === "object") {
    const parts = [];
    const keys = Object.keys(value);
    for (let i = 0; i < keys.length; i++) {
      if (value[keys[i]]) {
        parts.push(keys[i]);
      }
    }
    return parts.join(" ");
  }
  return "";
}

function styleToCss(style) {
  if (typeof style === "string") {
    return style;
  }
  if (!style || typeof style !== "object") {
    return "";
  }
  let out = "";
  const keys = Object.keys(style);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    let value = style[key];
    if (value === null || value === undefined || value === false) {
      continue;
    }
    const name = key.indexOf("--") === 0
      ? key
      : key.replace(/[A-Z]/g, function (ch) { return "-" + ch.toLowerCase(); });
    if (typeof value === "number" && value !== 0 && !UNITLESS_STYLES.has(name)) {
      value = String(value) + "px";
    }
    out += name + ":" + String(value) + ";";
  }
  return out;
}

/* ---------------------------------------------------------------------------
 * Reactivity
 * ------------------------------------------------------------------------- */

const signalSet = new WeakSet();
const computedSet = new WeakSet();

let currentObserver = null;
let batchDepth = 0;
let flushing = false;
let microtaskScheduled = false;
let pendingObservers = new Set();
let ssrDepth = 0;

function scheduleMicrotask(fn) {
  if (typeof queueMicrotask === "function") {
    queueMicrotask(fn);
  } else {
    Promise.resolve().then(fn);
  }
}

function trackSource(source) {
  if (ssrDepth > 0 || currentObserver === null) {
    return;
  }
  const observer = currentObserver;
  observer.deps.add(source);
  source.subs.add(observer);
}

function cleanupObserver(observer) {
  const deps = observer.deps;
  for (const source of deps) {
    source.subs.delete(observer);
  }
  deps.clear();
}

function scheduleObserver(observer) {
  if (ssrDepth > 0 || observer.stopped || observer.scheduled) {
    return;
  }
  observer.scheduled = true;
  pendingObservers.add(observer);
  if (batchDepth === 0 && !flushing && !microtaskScheduled) {
    microtaskScheduled = true;
    scheduleMicrotask(flushObservers);
  }
}

function flushObservers() {
  microtaskScheduled = false;
  if (flushing) {
    return;
  }
  flushing = true;
  try {
    let rounds = 0;
    while (pendingObservers.size > 0) {
      rounds += 1;
      if (rounds > 1000) {
        throw new Error("reactive update loop detected");
      }
      const list = Array.from(pendingObservers);
      pendingObservers.clear();
      for (let i = 0; i < list.length; i++) {
        const observer = list[i];
        if (observer.stopped) {
          continue;
        }
        observer.scheduled = false;
        observer.run();
      }
    }
  } finally {
    flushing = false;
  }
}

function ensureFlushScheduled() {
  if (batchDepth === 0 && !flushing && pendingObservers.size > 0 && !microtaskScheduled) {
    microtaskScheduled = true;
    scheduleMicrotask(flushObservers);
  }
}

function notifySource(source) {
  if (ssrDepth > 0 || source.subs.size === 0) {
    return;
  }
  const list = Array.from(source.subs);
  for (let i = 0; i < list.length; i++) {
    const observer = list[i];
    if (observer.kind === "computed") {
      observer.dirty = true;
      notifySource(observer);
    } else {
      scheduleObserver(observer);
    }
  }
}

export function signal(initial) {
  let value = initial;
  const node = {
    kind: "signal",
    subs: new Set(),
    read: function () {
      trackSource(node);
      return value;
    },
    write: function (next) {
      if (Object.is(next, value)) {
        return;
      }
      value = next;
      notifySource(node);
    }
  };
  function sig() {
    return node.read();
  }
  sig.set = function (next) {
    node.write(next);
  };
  sig.update = function (fn) {
    if (typeof fn !== "function") {
      throw new TypeError("signal.update expects a function");
    }
    sig.set(fn(value));
  };
  sig.peek = function () {
    return value;
  };
  signalSet.add(sig);
  return sig;
}

export function computed(fn) {
  if (typeof fn !== "function") {
    throw new TypeError("computed expects a function");
  }
  let value;
  let computing = false;
  const node = {
    kind: "computed",
    subs: new Set(),
    deps: new Set(),
    dirty: true
  };

  function recompute() {
    if (!node.dirty || computing) {
      return;
    }
    computing = true;
    const previous = currentObserver;
    cleanupObserver(node);
    currentObserver = node;
    try {
      value = fn();
      node.dirty = false;
    } finally {
      currentObserver = previous;
      computing = false;
    }
  }

  function read() {
    if (ssrDepth > 0) {
      return fn();
    }
    recompute();
    trackSource(node);
    return value;
  }

  function get() {
    return read();
  }
  get.peek = function () {
    if (ssrDepth > 0) {
      return fn();
    }
    recompute();
    return value;
  };
  get.set = function () {
    throw new Error("computed signal is read-only");
  };
  computedSet.add(get);
  return get;
}

export function effect(fn) {
  if (typeof fn !== "function") {
    throw new TypeError("effect expects a function");
  }
  if (ssrDepth > 0 || getDoc() === null) {
    return function stop() {};
  }
  let cleanup = null;
  const observer = {
    kind: "effect",
    deps: new Set(),
    scheduled: false,
    stopped: false,
    run: function () {
      if (observer.stopped) {
        return;
      }
      if (typeof cleanup === "function") {
        const previousCleanup = cleanup;
        cleanup = null;
        try {
          previousCleanup();
        } catch (err) {
          reportRuntimeError(err);
        }
      }
      cleanupObserver(observer);
      const previousObserver = currentObserver;
      currentObserver = observer;
      try {
        const result = fn();
        if (typeof result === "function") {
          cleanup = result;
        }
      } finally {
        currentObserver = previousObserver;
      }
    }
  };
  observer.run();
  return function stop() {
    if (observer.stopped) {
      return;
    }
    observer.stopped = true;
    pendingObservers.delete(observer);
    cleanupObserver(observer);
    if (typeof cleanup === "function") {
      const previousCleanup = cleanup;
      cleanup = null;
      try {
        previousCleanup();
      } catch (err) {
        reportRuntimeError(err);
      }
    }
  };
}

export function batch(fn) {
  if (typeof fn !== "function") {
    throw new TypeError("batch expects a function");
  }
  batchDepth += 1;
  try {
    return fn();
  } finally {
    batchDepth -= 1;
    ensureFlushScheduled();
  }
}

export function untrack(fn) {
  if (typeof fn !== "function") {
    throw new TypeError("untrack expects a function");
  }
  const previous = currentObserver;
  currentObserver = null;
  try {
    return fn();
  } finally {
    currentObserver = previous;
  }
}

export function flushSync(fn) {
  let result;
  if (typeof fn === "function") {
    batchDepth += 1;
    try {
      result = fn();
    } finally {
      batchDepth -= 1;
    }
  }
  flushObservers();
  return result;
}

function reportRuntimeError(err) {
  if (typeof console !== "undefined" && console && typeof console.error === "function") {
    console.error(err);
  }
}

function isSignal(value) {
  return typeof value === "function" && signalSet.has(value);
}

function isComputed(value) {
  return typeof value === "function" && computedSet.has(value);
}

function isReactiveValue(value) {
  return isSignal(value) || isComputed(value);
}

/* ---------------------------------------------------------------------------
 * VNode creation
 * ------------------------------------------------------------------------- */

export function bind(sig, extraProps) {
  if (!isSignal(sig)) {
    throw new TypeError("bind expects a signal");
  }
  if (extraProps !== undefined && extraProps !== null && !isPlainObject(extraProps)) {
    throw new TypeError("bind options must be a plain object");
  }
  const props = {};
  if (extraProps) {
    const keys = Object.keys(extraProps);
    for (let i = 0; i < keys.length; i++) {
      props[keys[i]] = extraProps[keys[i]];
    }
  }
  props.model = sig;
  return props;
}

function textVNode(text) {
  const node = { type: "text", text: text };
  node[VNODE] = true;
  return node;
}

function appendText(out, text) {
  if (text === "") {
    return;
  }
  const last = out.length > 0 ? out[out.length - 1] : null;
  if (last !== null && last.type === "text") {
    out[out.length - 1] = textVNode(last.text + text);
  } else {
    out.push(textVNode(text));
  }
}

function normalizeChildren(children) {
  const out = [];
  for (let i = 0; i < children.length; i++) {
    normalizeChildValue(children[i], out);
  }
  return out;
}

function normalizeChildValue(child, out) {
  if (child === null || child === undefined || child === false || child === true) {
    return;
  }
  if (typeof child === "function") {
    normalizeChildValue(child(), out);
    return;
  }
  if (Array.isArray(child)) {
    for (let i = 0; i < child.length; i++) {
      normalizeChildValue(child[i], out);
    }
    return;
  }
  if (isVNode(child)) {
    out.push(child);
    return;
  }
  if (typeof child === "string" || typeof child === "number" || typeof child === "bigint") {
    appendText(out, String(child));
    return;
  }
  throw new TypeError("unsupported UI child value");
}

function resolveStyleObject(raw) {
  const out = {};
  const keys = Object.keys(raw);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    let value = raw[key];
    if (isReactiveValue(value)) {
      value = value();
    }
    if (value !== null && value !== undefined && value !== false) {
      out[key] = value;
    }
  }
  return out;
}

function resolveProps(rawProps) {
  const out = {};
  const keys = Object.keys(rawProps);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    const raw = rawProps[key];
    if (key === "model") {
      if (isSignal(raw)) {
        const binding = { signal: raw, value: raw() };
        binding[MODEL] = true;
        out.model = binding;
      } else if (raw !== null && raw !== undefined) {
        throw new TypeError("model prop must be a signal");
      }
      continue;
    }
    if (key === "style" && isPlainObject(raw)) {
      out.style = resolveStyleObject(raw);
      continue;
    }
    if (isReactiveValue(raw)) {
      out[key] = raw();
    } else {
      out[key] = raw;
    }
  }
  return out;
}

function resolveComponentProps(rawProps) {
  const out = {};
  const keys = Object.keys(rawProps);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    const raw = rawProps[key];
    if (key === "model" && isSignal(raw)) {
      out.model = raw;
      continue;
    }
    if (isReactiveValue(raw)) {
      out[key] = raw();
    } else {
      out[key] = raw;
    }
  }
  return out;
}

const renderCollectors = [];

function currentCollector() {
  return renderCollectors.length > 0
    ? renderCollectors[renderCollectors.length - 1]
    : null;
}

function emitOrReturn(vnode) {
  const collector = currentCollector();
  if (collector !== null) {
    collector.push(vnode);
    return undefined;
  }
  return vnode;
}

function splitRenderArgs(args, apiName) {
  if (args.length > 2) {
    throw new TypeError(apiName + " accepts at most (props, render)");
  }
  if (args.length === 0) {
    return { props: {}, hasRender: false, render: undefined };
  }
  const first = args[0];
  if (
    (isPlainObject(first) && !isVNode(first)) ||
    first === null ||
    first === undefined
  ) {
    const props = isPlainObject(first) && !isVNode(first) ? first : {};
    if (args.length > 1) {
      return { props: props, hasRender: true, render: args[1] };
    }
    return { props: props, hasRender: false, render: undefined };
  }
  if (args.length > 1) {
    throw new TypeError(
      apiName + " props must be a plain object when render is provided"
    );
  }
  return { props: {}, hasRender: true, render: first };
}

function collectRenderValues(render, hasRender, apiName) {
  if (!hasRender) {
    return [];
  }
  if (typeof render === "function" && !isReactiveValue(render)) {
    const collected = [];
    renderCollectors.push(collected);
    try {
      const returned = render();
      if (returned !== undefined) {
        collected.push(returned);
      }
    } finally {
      renderCollectors.pop();
    }
    return collected;
  }
  return [render];
}

function makeElementVNode(tag, rawProps, render, hasRender, apiName) {
  const props = resolveProps(rawProps || {});
  let key = null;
  if (props.key !== undefined && props.key !== null) {
    key = props.key;
  }
  delete props.key;
  const children = normalizeChildren(
    collectRenderValues(render, hasRender, apiName)
  );
  const vnode = {
    type: "element",
    tag: tag,
    props: props,
    children: children,
    key: key
  };
  vnode[VNODE] = true;
  return vnode;
}

function makeComponentVNode(fn, rawProps, render, hasRender, apiName) {
  if (typeof fn !== "function") {
    throw new TypeError(apiName + " expects a component function");
  }
  const props = resolveComponentProps(rawProps || {});
  let key = null;
  if (props.key !== undefined && props.key !== null) {
    key = props.key;
  }
  delete props.key;
  let childValues;
  if (hasRender) {
    childValues = collectRenderValues(render, true, apiName);
  } else if (rawProps && rawProps.children !== undefined) {
    childValues = [rawProps.children];
  } else {
    childValues = [];
  }
  props.children = normalizeChildren(childValues);
  const vnode = {
    type: "component",
    fn: fn,
    props: props,
    key: key
  };
  vnode[VNODE] = true;
  return vnode;
}

function makeFragmentVNode(rawProps, render, hasRender, apiName) {
  const options = rawProps || {};
  const optionKeys = Object.keys(options);
  for (let i = 0; i < optionKeys.length; i++) {
    if (optionKeys[i] !== "key") {
      throw new TypeError(apiName + " only accepts a key option");
    }
  }
  let key = null;
  if (options.key !== undefined && options.key !== null) {
    key = isReactiveValue(options.key) ? options.key() : options.key;
  }
  const vnode = {
    type: "fragment",
    children: normalizeChildren(
      collectRenderValues(render, hasRender, apiName)
    ),
    key: key
  };
  vnode[VNODE] = true;
  return vnode;
}

function buildElementTag(tag, args, apiName) {
  const parsed = splitRenderArgs(args, apiName);
  const vnode = makeElementVNode(
    tag,
    parsed.props,
    parsed.render,
    parsed.hasRender,
    apiName
  );
  return emitOrReturn(vnode);
}

function buildComponentTag(Component, args, apiName) {
  const parsed = splitRenderArgs(args, apiName);
  const vnode = makeComponentVNode(
    Component,
    parsed.props,
    parsed.render,
    parsed.hasRender,
    apiName
  );
  return emitOrReturn(vnode);
}

function buildFragmentTag(args, apiName) {
  const parsed = splitRenderArgs(args, apiName);
  const vnode = makeFragmentVNode(
    parsed.props,
    parsed.render,
    parsed.hasRender,
    apiName
  );
  return emitOrReturn(vnode);
}

function buildTextChild(value) {
  const collector = currentCollector();
  if (collector !== null) {
    collector.push(value);
    return undefined;
  }
  return value;
}

const tagFactories = new Map();

export const html = new Proxy(
  function htmlInvoke(Component) {
    const args = Array.prototype.slice.call(arguments, 1);
    return buildComponentTag(Component, args, "html(Component)");
  },
  {
    get: function (target, prop, receiver) {
      if (typeof prop !== "string") {
        return Reflect.get(target, prop, receiver);
      }
      if (prop === "then") {
        return undefined;
      }
      if (prop === "text") {
        return buildTextChild;
      }
      if (prop === "fragment") {
        return function fragment() {
          return buildFragmentTag(
            Array.prototype.slice.call(arguments),
            "html.fragment"
          );
        };
      }
      let factory = tagFactories.get(prop);
      if (factory === undefined) {
        factory = function () {
          return buildElementTag(
            prop,
            Array.prototype.slice.call(arguments),
            "html." + prop
          );
        };
        tagFactories.set(prop, factory);
      }
      return factory;
    }
  }
);

/* ---------------------------------------------------------------------------
 * Component hooks
 * ------------------------------------------------------------------------- */

let ssrState = null;
let ssrLocation = null;
let ssrBasePath = "";
let currentInstance = null;
let hydrateRecords = null;
let hydrateRecordIndex = 0;
let hydrationMounts = [];

function createComponentInstance(mount, vnode, hydrateRecord) {
  const instance = {
    fn: vnode.fn,
    props: vnode.props,
    vnode: vnode,
    hooks: [],
    hookIndex: 0,
    observer: null,
    mount: mount,
    pendingEffects: [],
    mounted: false,
    hydrating: hydrateRecord !== null,
    hydrateRecord: hydrateRecord
  };
  const observer = {
    kind: "effect",
    deps: new Set(),
    scheduled: false,
    stopped: false,
    run: function () {
      if (observer.stopped || instance.mount === null) {
        return;
      }
      rerenderComponent(instance);
    }
  };
  instance.observer = observer;
  return instance;
}

function renderInstanceOutput(instance) {
  const previousInstance = currentInstance;
  const previousObserver = currentObserver;
  currentInstance = instance;
  instance.hookIndex = 0;
  instance.pendingEffects = [];
  if (ssrDepth === 0 && instance.observer !== null) {
    cleanupObserver(instance.observer);
    currentObserver = instance.observer;
  }
  let output;
  try {
    output = instance.fn(instance.props, instance.props.children);
  } finally {
    currentInstance = previousInstance;
    currentObserver = previousObserver;
  }
  instance.hydrating = false;
  return normalizeChildren([output]);
}

export function useSignal(initial) {
  const instance = currentInstance;
  if (instance === null) {
    throw new Error("useSignal must be called inside a component");
  }
  const index = instance.hookIndex;
  instance.hookIndex += 1;
  if (ssrDepth > 0) {
    const sig = signal(initial);
    instance.hooks[index] = sig;
    if (instance.record) {
      if (index >= instance.record.length) {
        instance.record.length = index + 1;
      }
      instance.record[index] = sig.peek();
    }
    return sig;
  }
  const existing = instance.hooks[index];
  if (existing !== undefined) {
    return existing;
  }
  let value = initial;
  if (instance.hydrating && instance.hydrateRecord && index < instance.hydrateRecord.length) {
    value = instance.hydrateRecord[index];
  }
  const sig = signal(value);
  instance.hooks[index] = sig;
  return sig;
}

export function useMemo(fn, deps) {
  if (typeof fn !== "function") {
    throw new TypeError("useMemo expects a function");
  }
  const instance = currentInstance;
  if (instance === null) {
    throw new Error("useMemo must be called inside a component");
  }
  const index = instance.hookIndex;
  instance.hookIndex += 1;
  if (deps !== undefined && deps !== null && !Array.isArray(deps)) {
    throw new TypeError("useMemo deps must be an array");
  }
  if (ssrDepth > 0) {
    const value = fn();
    if (instance.record) {
      if (index >= instance.record.length) {
        instance.record.length = index + 1;
      }
      instance.record[index] = null;
    }
    return value;
  }
  let slot = instance.hooks[index];
  let changed = false;
  if (slot === undefined || slot === null || slot.kind !== "memo") {
    slot = { kind: "memo", value: undefined, deps: null, hasValue: false };
    instance.hooks[index] = slot;
    changed = true;
  }
  if (deps !== undefined && deps !== null) {
    if (!slot.hasValue || slot.deps === null || slot.deps.length !== deps.length) {
      changed = true;
    } else {
      for (let i = 0; i < deps.length; i++) {
        if (!Object.is(slot.deps[i], deps[i])) {
          changed = true;
          break;
        }
      }
    }
    if (changed) {
      slot.value = fn();
      slot.deps = deps.slice();
      slot.hasValue = true;
    }
  } else if (!slot.hasValue) {
    slot.value = fn();
    slot.deps = null;
    slot.hasValue = true;
  }
  return slot.value;
}

export function useEffect(fn, deps) {
  if (typeof fn !== "function") {
    throw new TypeError("useEffect expects a function");
  }
  const instance = currentInstance;
  if (instance === null) {
    throw new Error("useEffect must be called inside a component");
  }
  const index = instance.hookIndex;
  instance.hookIndex += 1;
  if (deps !== undefined && deps !== null && !Array.isArray(deps)) {
    throw new TypeError("useEffect deps must be an array");
  }
  if (ssrDepth > 0) {
    if (instance.record) {
      if (index >= instance.record.length) {
        instance.record.length = index + 1;
      }
      instance.record[index] = null;
    }
    return;
  }
  let slot = instance.hooks[index];
  if (slot === undefined || slot === null || slot.kind !== "effect") {
    slot = {
      kind: "effect",
      deps: null,
      hasDeps: false,
      fn: fn,
      cleanup: null,
      pending: false
    };
    instance.hooks[index] = slot;
  }
  let changed = slot.deps === null;
  if (deps !== undefined && deps !== null) {
    if (!slot.hasDeps || slot.deps === null || slot.deps.length !== deps.length) {
      changed = true;
    } else {
      for (let i = 0; i < deps.length; i++) {
        if (!Object.is(slot.deps[i], deps[i])) {
          changed = true;
          break;
        }
      }
    }
    slot.deps = deps.slice();
    slot.hasDeps = true;
  } else {
    changed = true;
    slot.deps = null;
    slot.hasDeps = false;
  }
  slot.fn = fn;
  if (changed) {
    slot.pending = true;
    if (instance.pendingEffects.indexOf(slot) === -1) {
      instance.pendingEffects.push(slot);
    }
  }
}

function runPendingEffects(instance) {
  const pending = instance.pendingEffects;
  instance.pendingEffects = [];
  for (let i = 0; i < pending.length; i++) {
    const slot = pending[i];
    if (!slot.pending) {
      continue;
    }
    slot.pending = false;
    if (typeof slot.cleanup === "function") {
      const previousCleanup = slot.cleanup;
      slot.cleanup = null;
      try {
        previousCleanup();
      } catch (err) {
        reportRuntimeError(err);
      }
    }
    try {
      const result = slot.fn();
      slot.cleanup = typeof result === "function" ? result : null;
    } catch (err) {
      reportRuntimeError(err);
    }
  }
}

function cleanupInstance(instance) {
  if (instance.observer !== null) {
    instance.observer.stopped = true;
    pendingObservers.delete(instance.observer);
    cleanupObserver(instance.observer);
  }
  for (let i = 0; i < instance.hooks.length; i++) {
    const slot = instance.hooks[i];
    if (slot !== null && typeof slot === "object" && slot.kind === "effect") {
      if (typeof slot.cleanup === "function") {
        const previousCleanup = slot.cleanup;
        slot.cleanup = null;
        try {
          previousCleanup();
        } catch (err) {
          reportRuntimeError(err);
        }
      }
    }
  }
}

/* ---------------------------------------------------------------------------
 * SSR rendering
 * ------------------------------------------------------------------------- */

function modelBindingOf(props) {
  const model = props.model;
  if (model !== null && typeof model === "object" && model[MODEL] === true) {
    return model;
  }
  return null;
}

function inputTypeOf(props) {
  if (props.type === undefined || props.type === null) {
    return "text";
  }
  return String(props.type).toLowerCase();
}

function plainTextContentOf(children) {
  if (!children) {
    return "";
  }
  let out = "";
  for (let i = 0; i < children.length; i++) {
    const child = children[i];
    if (!isVNode(child)) {
      continue;
    }
    if (child.type === "text") {
      out += child.text;
    } else if (child.type === "element" || child.type === "fragment") {
      out += plainTextContentOf(child.children);
    } else if (child.type === "component") {
      out += plainTextContentOf(child.props.children);
    }
  }
  return out;
}

function renderAttrsSSR(tagLower, props, ctx) {
  const model = modelBindingOf(props);
  const type = inputTypeOf(props);
  const attrs = Object.create(null);
  const keys = Object.keys(props);
  for (let i = 0; i < keys.length; i++) {
    const key = keys[i];
    if (key === "key" || key === "model" || key === "children") {
      continue;
    }
    if (/^on[a-zA-Z]/.test(key)) {
      continue;
    }
    if (model !== null) {
      const skipModelValue = key === "value" && (
        (tagLower === "input" && type !== "checkbox" && type !== "radio") ||
        tagLower === "textarea" || tagLower === "select"
      );
      if (skipModelValue || key === "checked" || key === "selected") {
        continue;
      }
    }
    let value = props[key];
    if (value === null || value === undefined || value === false) {
      continue;
    }
    if (key === "style") {
      const css = styleToCss(value);
      if (css !== "") {
        attrs.style = css;
      }
      continue;
    }
    if (key === "className" || key === "class") {
      const classes = classToString(value);
      if (classes !== "") {
        attrs.class = classes;
      }
      continue;
    }
    const name = ATTR_ALIASES[key] || key;
    if (!/^[a-zA-Z_:][-a-zA-Z0-9_:.]*$/.test(name)) {
      continue;
    }
    attrs[name] = value;
  }

  if (model !== null) {
    if (tagLower === "input") {
      if (type === "checkbox") {
        if (model.value) {
          attrs.checked = true;
        } else {
          delete attrs.checked;
        }
      } else if (type === "radio") {
        const radioValue = props.value === undefined || props.value === null ? "on" : props.value;
        if (String(model.value) === String(radioValue)) {
          attrs.checked = true;
        } else {
          delete attrs.checked;
        }
      } else {
        attrs.value = model.value === null || model.value === undefined ? "" : String(model.value);
      }
    }
  }

  if (tagLower === "option" && ctx !== null && ctx.selectValue !== undefined) {
    let optionValue;
    if (props.value !== undefined && props.value !== null) {
      optionValue = String(props.value);
    } else {
      optionValue = plainTextContentOf(props.children);
    }
    if (String(ctx.selectValue) === optionValue) {
      attrs.selected = true;
    } else {
      delete attrs.selected;
    }
  }

  let out = "";
  const names = Object.keys(attrs).sort();
  for (let i = 0; i < names.length; i++) {
    const name = names[i];
    const value = attrs[name];
    if (value === true && BOOLEAN_ATTRS.has(name)) {
      out += " " + name;
    } else {
      out += " " + name + '="' + escapeAttr(String(value)) + '"';
    }
  }
  return out;
}

function renderChildrenSSR(children, ctx) {
  let out = "";
  for (let i = 0; i < children.length; i++) {
    out += renderVNodeSSR(children[i], ctx);
  }
  return out;
}

function renderComponentSSR(vnode, ctx) {
  const record = [];
  const state = ssrState;
  state.records.push(record);
  const instance = {
    isSSR: true,
    fn: vnode.fn,
    props: vnode.props,
    hookIndex: 0,
    hooks: [],
    record: record,
    mount: null
  };
  const previousInstance = currentInstance;
  currentInstance = instance;
  let output;
  try {
    output = vnode.fn(vnode.props, vnode.props.children);
  } finally {
    currentInstance = previousInstance;
  }
  const children = normalizeChildren([output]);
  const body = renderChildrenSSR(children, ctx);
  return "<!--t-->" + body + "<!--/t-->";
}

function renderVNodeSSR(vnode, ctx) {
  if (vnode === null || vnode === undefined) {
    return "";
  }
  if (typeof vnode === "string" || typeof vnode === "number" || typeof vnode === "bigint") {
    return escapeHtml(vnode);
  }
  if (Array.isArray(vnode)) {
    let out = "";
    for (let i = 0; i < vnode.length; i++) {
      out += renderVNodeSSR(vnode[i], ctx);
    }
    return out;
  }
  if (!isVNode(vnode)) {
    return escapeHtml(vnode);
  }
  if (vnode.type === "text") {
    return escapeHtml(vnode.text);
  }
  if (vnode.type === "fragment") {
    return "<!--t-->" + renderChildrenSSR(vnode.children, ctx) + "<!--/t-->";
  }
  if (vnode.type === "component") {
    return renderComponentSSR(vnode, ctx);
  }
  if (vnode.type === "element") {
    const tag = vnode.tag;
    const tagLower = tag.toLowerCase();
    const elementCtx = ctx || { selectValue: undefined };
    const model = modelBindingOf(vnode.props);
    let selectValue = elementCtx.selectValue;
    let childCtx = elementCtx;
    if (tagLower === "select" && model !== null) {
      selectValue = model.value;
      childCtx = { selectValue: selectValue };
    }
    let attrCtx = null;
    if (tagLower === "option" || tagLower === "optgroup") {
      attrCtx = { selectValue: selectValue };
    }
    const attrs = renderAttrsSSR(tagLower, vnode.props, attrCtx);
    if (VOID_TAGS.has(tagLower)) {
      return "<" + tag + attrs + ">";
    }
    let inner;
    if (tagLower === "textarea" && model !== null) {
      inner = escapeHtml(model.value === null || model.value === undefined ? "" : String(model.value));
    } else {
      inner = renderChildrenSSR(vnode.children, childCtx);
    }
    return "<" + tag + attrs + ">" + inner + "</" + tag + ">";
  }
  throw new TypeError("invalid virtual node type");
}

export function renderToString(component, props, options) {
  if (typeof component !== "function") {
    throw new TypeError("renderToString expects a component function");
  }
  if (props !== undefined && props !== null && !isPlainObject(props)) {
    throw new TypeError("renderToString props must be a plain object");
  }
  const opts = options || {};
  const path = typeof opts.path === "string" && opts.path.length > 0 ? opts.path : "/";
  const query = opts.query && typeof opts.query === "object" ? opts.query : {};
  const basePath = typeof opts.basePath === "string" ? opts.basePath : "";

  const previousState = ssrState;
  const previousLocation = ssrLocation;
  const previousBasePath = ssrBasePath;
  const previousInstance = currentInstance;

  ssrDepth += 1;
  ssrState = { records: [] };
  ssrLocation = { path: path, query: query, search: "" };
  ssrBasePath = basePath;
  currentInstance = null;
  try {
    const rootProps = {};
    if (props) {
      const keys = Object.keys(props);
      for (let i = 0; i < keys.length; i++) {
        rootProps[keys[i]] = props[keys[i]];
      }
    }
    rootProps.children = [];
    const vnode = {
      type: "component",
      fn: component,
      props: rootProps,
      key: null
    };
    vnode[VNODE] = true;
    const body = renderComponentSSR(vnode, { selectValue: undefined });
    return { html: body, state: ssrState.records };
  } finally {
    ssrDepth -= 1;
    ssrState = previousState;
    ssrLocation = previousLocation;
    ssrBasePath = previousBasePath;
    currentInstance = previousInstance;
  }
}

/* ---------------------------------------------------------------------------
 * Client routing
 * ------------------------------------------------------------------------- */

let clientBasePath = "";
let clientConfigured = false;
let clientListenersInstalled = false;
let locationState = null;

function normalizeBasePath(basePath) {
  if (typeof basePath !== "string" || basePath === "" || basePath === "/") {
    return "";
  }
  let path = basePath;
  if (path.charAt(0) !== "/") {
    path = "/" + path;
  }
  while (path.length > 1 && path.charAt(path.length - 1) === "/") {
    path = path.slice(0, -1);
  }
  return path === "/" ? "" : path;
}

function stripBasePath(pathname) {
  if (clientBasePath === "") {
    return pathname || "/";
  }
  if (pathname === clientBasePath) {
    return "/";
  }
  if (pathname.indexOf(clientBasePath + "/") === 0) {
    return pathname.slice(clientBasePath.length) || "/";
  }
  return null;
}

function parseQuery(search) {
  const out = {};
  if (typeof search !== "string" || search.length === 0) {
    return out;
  }
  let text = search;
  if (text.charAt(0) === "?") {
    text = text.slice(1);
  }
  if (text === "") {
    return out;
  }
  const parts = text.split("&");
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i];
    if (part === "") {
      continue;
    }
    const eq = part.indexOf("=");
    const rawKey = eq === -1 ? part : part.slice(0, eq);
    const rawValue = eq === -1 ? "" : part.slice(eq + 1);
    let key;
    let value;
    try {
      key = decodeURIComponent(rawKey.replace(/\+/g, " "));
      value = decodeURIComponent(rawValue.replace(/\+/g, " "));
    } catch (err) {
      key = rawKey;
      value = rawValue;
    }
    if (!Object.prototype.hasOwnProperty.call(out, key)) {
      Object.defineProperty(out, key, {
        value: value,
        enumerable: true,
        writable: true,
        configurable: true
      });
    }
  }
  return out;
}

function getWin() {
  if (typeof window !== "undefined") {
    return window;
  }
  if (globalThis.window) {
    return globalThis.window;
  }
  return null;
}

function getDoc() {
  if (typeof document !== "undefined") {
    return document;
  }
  if (globalThis.document) {
    return globalThis.document;
  }
  return null;
}

function readLocationFromWindow() {
  const win = getWin();
  const loc = win && win.location ? win.location : (globalThis.location || null);
  if (!loc) {
    return { path: "/", query: {}, search: "", hash: "" };
  }
  const pathname = typeof loc.pathname === "string" ? loc.pathname : "/";
  const search = typeof loc.search === "string" ? loc.search : "";
  const hash = typeof loc.hash === "string" ? loc.hash : "";
  let internal = stripBasePath(pathname);
  if (internal === null) {
    internal = pathname;
  }
  return { path: internal || "/", query: parseQuery(search), search: search, hash: hash };
}

function syncLocationFromWindow() {
  const next = readLocationFromWindow();
  if (locationState === null) {
    locationState = signal(next);
  } else {
    locationState.set(next);
  }
  return next;
}

function configureClient(basePath) {
  const normalized = normalizeBasePath(basePath);
  if (clientConfigured && normalized === clientBasePath && locationState !== null) {
    syncLocationFromWindow();
    return;
  }
  clientBasePath = normalized;
  clientConfigured = true;
  locationState = null;
  syncLocationFromWindow();
}

function installWindowListeners() {
  if (clientListenersInstalled) {
    return;
  }
  clientListenersInstalled = true;
  const win = getWin();
  if (win && typeof win.addEventListener === "function") {
    win.addEventListener("popstate", function () {
      syncLocationFromWindow();
    });
  }
  const doc = getDoc();
  if (doc && typeof doc.addEventListener === "function") {
    doc.addEventListener("click", handleDocumentClick);
  }
}

function handleDocumentClick(event) {
  if (!event || event.defaultPrevented) {
    return;
  }
  if (event.button !== undefined && event.button !== 0) {
    return;
  }
  if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) {
    return;
  }
  let element = event.target;
  while (element && element.nodeType !== 1) {
    element = element.parentNode;
  }
  while (element && (!element.tagName || element.tagName.toLowerCase() !== "a")) {
    element = element.parentNode;
  }
  if (!element || typeof element.getAttribute !== "function") {
    return;
  }
  const target = element.getAttribute("target");
  if (target && target !== "_self") {
    return;
  }
  if (typeof element.hasAttribute === "function" && element.hasAttribute("download")) {
    return;
  }
  const href = element.getAttribute("href");
  if (!href || href.charAt(0) === "#" || typeof href !== "string") {
    return;
  }
  const win = getWin();
  if (!win || !win.location || !win.history) {
    return;
  }
  if (typeof URL !== "function") {
    return;
  }
  let url;
  try {
    url = new URL(href, win.location.href);
  } catch (err) {
    return;
  }
  if (url.origin !== win.location.origin) {
    return;
  }
  const internal = stripBasePath(url.pathname);
  if (internal === null) {
    return;
  }
  if (typeof event.preventDefault === "function") {
    event.preventDefault();
  }
  win.history.pushState({}, "", url.pathname + url.search + url.hash);
  syncLocationFromWindow();
}

function currentBasePath() {
  if (ssrDepth > 0) {
    return normalizeBasePath(ssrBasePath);
  }
  return clientBasePath;
}

function getLocation() {
  if (ssrDepth > 0) {
    return ssrLocation || { path: "/", query: {}, search: "" };
  }
  if (locationState === null) {
    syncLocationFromWindow();
  }
  return locationState();
}

function buildHref(to) {
  const raw = String(to);
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw) || raw.indexOf("//") === 0 || raw.charAt(0) === "#") {
    return raw;
  }
  const base = currentBasePath();
  let path = raw;
  if (path.charAt(0) !== "/") {
    path = "/" + path;
  }
  if (base !== "" && path !== base && path.indexOf(base + "/") !== 0 && path.indexOf(base + "?") !== 0) {
    return base + path;
  }
  return path;
}

export function navigate(to, options) {
  const win = getWin();
  if (!win || !win.history) {
    return;
  }
  const href = buildHref(to);
  const opts = options || {};
  const method = opts.replace ? "replaceState" : "pushState";
  win.history[method]({}, "", href);
  syncLocationFromWindow();
}

export function link(to) {
  const args = Array.prototype.slice.call(arguments, 1);
  const parsed = splitRenderArgs(args, "link");
  const props = {};
  const keys = Object.keys(parsed.props);
  for (let i = 0; i < keys.length; i++) {
    props[keys[i]] = parsed.props[keys[i]];
  }
  props.href = buildHref(to);
  const vnode = makeElementVNode(
    "a",
    props,
    parsed.render,
    parsed.hasRender,
    "link"
  );
  return emitOrReturn(vnode);
}

function normalizePathSegments(path) {
  const raw = String(path || "/");
  const withoutQuery = raw.split("?")[0].split("#")[0];
  const parts = withoutQuery.split("/");
  const out = [];
  for (let i = 0; i < parts.length; i++) {
    if (parts[i] === "") {
      continue;
    }
    try {
      out.push(decodeURIComponent(parts[i]));
    } catch (err) {
      out.push(parts[i]);
    }
  }
  return out;
}

function matchRoute(pattern, path) {
  const patternParts = normalizePathSegments(pattern);
  const pathParts = normalizePathSegments(path);
  const params = {};
  let pi = 0;
  let si = 0;
  while (pi < patternParts.length) {
    const segment = patternParts[pi];
    if (segment === "*") {
      params["*"] = pathParts.slice(si).join("/");
      si = pathParts.length;
      pi += 1;
      break;
    }
    if (si >= pathParts.length) {
      return null;
    }
    if (segment.charAt(0) === ":" && segment.length > 1) {
      params[segment.slice(1)] = pathParts[si];
    } else if (segment !== pathParts[si]) {
      return null;
    }
    pi += 1;
    si += 1;
  }
  if (si !== pathParts.length) {
    return null;
  }
  return { params: params };
}

function normalizeRouteList(routes) {
  const list = [];
  if (Array.isArray(routes)) {
    for (let i = 0; i < routes.length; i++) {
      const item = routes[i];
      if (!item || typeof item !== "object" || typeof item.path !== "string") {
        continue;
      }
      list.push({ path: item.path, component: item.component, props: item.props });
    }
    return list;
  }
  if (routes && typeof routes === "object") {
    const keys = Object.keys(routes);
    for (let i = 0; i < keys.length; i++) {
      const path = keys[i];
      const value = routes[path];
      if (typeof value === "function" || isVNode(value)) {
        list.push({ path: path, component: value, props: null });
      } else if (value && typeof value === "object" && value.component !== undefined) {
        list.push({ path: path, component: value.component, props: value.props });
      }
    }
  }
  return list;
}

export function router(routes, sharedProps) {
  const location = getLocation();
  const list = normalizeRouteList(routes);
  for (let i = 0; i < list.length; i++) {
    const route = list[i];
    const matched = matchRoute(route.path, location.path);
    if (matched === null) {
      continue;
    }
    const props = {};
    if (sharedProps && typeof sharedProps === "object") {
      const sharedKeys = Object.keys(sharedProps);
      for (let j = 0; j < sharedKeys.length; j++) {
        props[sharedKeys[j]] = sharedProps[sharedKeys[j]];
      }
    }
    if (route.props && typeof route.props === "object") {
      const routePropKeys = Object.keys(route.props);
      for (let j = 0; j < routePropKeys.length; j++) {
        props[routePropKeys[j]] = route.props[routePropKeys[j]];
      }
    }
    props.params = matched.params;
    props.query = location.query;
    props.path = location.path;
    props.search = location.search || "";
    if (typeof route.component === "function") {
      return makeComponentVNode(
        route.component,
        props,
        undefined,
        false,
        "router"
      );
    }
    return route.component;
  }
  return null;
}

/* ---------------------------------------------------------------------------
 * Client DOM renderer
 * ------------------------------------------------------------------------- */

function firstDom(mount) {
  if (mount.kind === "component" || mount.kind === "fragment") {
    return mount.start;
  }
  return mount.dom;
}

function lastDom(mount) {
  if (mount.kind === "component" || mount.kind === "fragment") {
    return mount.end;
  }
  return mount.dom;
}

function cleanupMount(mount) {
  if (mount.kind === "component") {
    if (mount.instance !== null) {
      cleanupInstance(mount.instance);
      if (mount.instance.mount === mount) {
        mount.instance.mount = null;
      }
    }
    for (let i = 0; i < mount.children.length; i++) {
      cleanupMount(mount.children[i]);
    }
  } else if (mount.kind === "fragment" || mount.kind === "element") {
    for (let i = 0; i < mount.children.length; i++) {
      cleanupMount(mount.children[i]);
    }
  }
}

function removeMount(mount) {
  cleanupMount(mount);
  if (mount.kind === "component" || mount.kind === "fragment") {
    const parent = mount.start.parentNode;
    if (!parent) {
      return;
    }
    let node = mount.start;
    while (node) {
      const next = node.nextSibling;
      parent.removeChild(node);
      if (node === mount.end) {
        break;
      }
      node = next;
    }
    return;
  }
  const dom = mount.dom;
  if (dom && dom.parentNode) {
    dom.parentNode.removeChild(dom);
  }
}

function moveMount(mount, parent, before) {
  const first = firstDom(mount);
  const last = lastDom(mount);
  let node = first;
  while (node) {
    const next = node.nextSibling;
    parent.insertBefore(node, before);
    if (node === last) {
      break;
    }
    node = next;
  }
}

function canReuseMount(mount, vnode) {
  if (vnode.type === "text") {
    return mount.kind === "text";
  }
  if (vnode.type === "element") {
    return mount.kind === "element" && mount.vnode.tag === vnode.tag;
  }
  if (vnode.type === "component") {
    return mount.kind === "component" && mount.vnode.fn === vnode.fn;
  }
  if (vnode.type === "fragment") {
    return mount.kind === "fragment";
  }
  return false;
}

function reconcileChildren(parent, oldMounts, newVNodes, boundary) {
  const oldByKey = new Map();
  const oldUnkeyed = [];
  for (let i = 0; i < oldMounts.length; i++) {
    const mount = oldMounts[i];
    const key = mount.vnode ? mount.vnode.key : null;
    if (key !== null && key !== undefined) {
      oldByKey.set(key, mount);
    } else {
      oldUnkeyed.push(mount);
    }
  }
  const newMounts = [];
  const used = new Set();
  let unkeyedIndex = 0;
  for (let i = 0; i < newVNodes.length; i++) {
    const vnode = newVNodes[i];
    const key = vnode.key;
    let old = null;
    if (key !== null && key !== undefined) {
      old = oldByKey.get(key) || null;
      if (old !== null && used.has(old)) {
        old = null;
      }
    } else {
      while (unkeyedIndex < oldUnkeyed.length && used.has(oldUnkeyed[unkeyedIndex])) {
        unkeyedIndex += 1;
      }
      if (unkeyedIndex < oldUnkeyed.length) {
        old = oldUnkeyed[unkeyedIndex];
        unkeyedIndex += 1;
      }
    }
    if (old !== null && canReuseMount(old, vnode)) {
      used.add(old);
      patchMount(old, vnode);
      newMounts.push(old);
    } else {
      if (old !== null) {
        used.add(old);
      }
      newMounts.push(createMount(vnode, parent, boundary));
    }
  }
  const alive = new Set(newMounts);
  for (let i = 0; i < oldMounts.length; i++) {
    const mount = oldMounts[i];
    if (!alive.has(mount)) {
      removeMount(mount);
    }
  }
  let anchor = boundary;
  for (let i = newMounts.length - 1; i >= 0; i--) {
    const mount = newMounts[i];
    const first = firstDom(mount);
    const last = lastDom(mount);
    if (last.nextSibling !== anchor) {
      moveMount(mount, parent, anchor);
    }
    anchor = first;
  }
  return newMounts;
}

function setStyleProperty(el, key, value) {
  if (!el.style || typeof el.style.setProperty !== "function") {
    return;
  }
  if (key.indexOf("--") === 0) {
    el.style.setProperty(key, value === null || value === undefined ? "" : String(value));
    return;
  }
  const name = key.replace(/[A-Z]/g, function (ch) { return "-" + ch.toLowerCase(); });
  let finalValue = value;
  if (typeof finalValue === "number" && finalValue !== 0 && !UNITLESS_STYLES.has(name)) {
    finalValue = String(finalValue) + "px";
  }
  el.style.setProperty(name, finalValue === null || finalValue === undefined ? "" : String(finalValue));
}

function isBooleanDomProp(el, name) {
  if (BOOLEAN_ATTRS.has(name) || name === "readOnly" || name === "noValidate") {
    return true;
  }
  return typeof el[name] === "boolean";
}

function setOrRemoveBooleanAttr(el, name, value) {
  if (!el.setAttribute) {
    return;
  }
  const attrName = ATTR_ALIASES[name] || name;
  if (value) {
    el.setAttribute(attrName, "");
  } else if (el.removeAttribute) {
    el.removeAttribute(attrName);
  }
}

function removeElementProp(el, key) {
  if (key === "style") {
    if (el.style) {
      el.style.cssText = "";
    }
    return;
  }
  if (key === "class" || key === "className") {
    if (typeof el.className === "string") {
      el.className = "";
    } else if (el.removeAttribute) {
      el.removeAttribute("class");
    }
    return;
  }
  const name = ATTR_ALIASES[key] || key;
  if (isBooleanDomProp(el, name)) {
    el[name] = false;
    setOrRemoveBooleanAttr(el, name, false);
    return;
  }
  if (name === "value" && el.value !== undefined) {
    el.value = "";
  } else if (name === "checked" && el.checked !== undefined) {
    el.checked = false;
  } else if (name === "selected" && el.selected !== undefined) {
    el.selected = false;
  }
  if (el.removeAttribute) {
    el.removeAttribute(name);
  }
}

function syncModelProperty(mount) {
  const el = mount.dom;
  const props = mount.vnode ? mount.vnode.props : null;
  if (!props) {
    return;
  }
  const model = modelBindingOf(props);
  if (model === null) {
    return;
  }
  const tag = el.tagName ? el.tagName.toLowerCase() : (mount.vnode.tag ? mount.vnode.tag.toLowerCase() : "");
  if (tag === "input") {
    const type = inputTypeOf(props);
    if (type === "checkbox") {
      const next = !!model.value;
      if (el.checked !== next) {
        el.checked = next;
      }
    } else if (type === "radio") {
      const radioValue = props.value === undefined || props.value === null ? "on" : props.value;
      const next = String(model.value) === String(radioValue);
      if (el.checked !== next) {
        el.checked = next;
      }
    } else {
      const next = model.value === null || model.value === undefined ? "" : String(model.value);
      if (el.value !== next) {
        el.value = next;
      }
    }
  } else if (tag === "textarea" || tag === "select") {
    const next = model.value === null || model.value === undefined ? "" : String(model.value);
    if (el.value !== next) {
      el.value = next;
    }
  }
}

function updateElementProps(mount, oldProps, newProps) {
  const el = mount.dom;
  const tag = mount.vnode && mount.vnode.tag ? mount.vnode.tag.toLowerCase() : (el.tagName ? el.tagName.toLowerCase() : "");

  if (mount.handlers === undefined) {
    mount.handlers = Object.create(null);
    mount.boundEvents = new Set();
  }
  const eventNames = new Set();
  const oldKeys = Object.keys(oldProps);
  const newKeys = Object.keys(newProps);
  for (let i = 0; i < oldKeys.length; i++) {
    if (/^on[a-zA-Z]/.test(oldKeys[i])) {
      const mapped = EVENT_ALIASES[oldKeys[i].slice(2).toLowerCase()] || oldKeys[i].slice(2).toLowerCase();
      eventNames.add(mapped);
    }
  }
  for (let i = 0; i < newKeys.length; i++) {
    if (/^on[a-zA-Z]/.test(newKeys[i])) {
      const mapped = EVENT_ALIASES[newKeys[i].slice(2).toLowerCase()] || newKeys[i].slice(2).toLowerCase();
      eventNames.add(mapped);
    }
  }
  for (const eventName of eventNames) {
    let handler = null;
    for (let i = 0; i < newKeys.length; i++) {
      const key = newKeys[i];
      if (/^on[a-zA-Z]/.test(key)) {
        const mapped = EVENT_ALIASES[key.slice(2).toLowerCase()] || key.slice(2).toLowerCase();
        if (mapped === eventName && typeof newProps[key] === "function") {
          handler = newProps[key];
        }
      }
    }
    mount.handlers[eventName] = handler;
    if (!mount.boundEvents.has(eventName) && typeof el.addEventListener === "function") {
      mount.boundEvents.add(eventName);
      el.addEventListener(eventName, function (event) {
        const current = mount.handlers[eventName];
        if (typeof current === "function") {
          current.call(el, event);
        }
      });
    }
  }

  if (!mount.modelListenersBound && (tag === "input" || tag === "textarea" || tag === "select") && typeof el.addEventListener === "function") {
    mount.modelListenersBound = true;
    const modelHandler = function () {
      const props = mount.vnode ? mount.vnode.props : null;
      if (!props) {
        return;
      }
      const model = modelBindingOf(props);
      if (model === null) {
        return;
      }
      const currentTag = el.tagName ? el.tagName.toLowerCase() : tag;
      let next;
      if (currentTag === "input") {
        const type = (el.getAttribute && el.getAttribute("type") || "text").toLowerCase();
        if (type === "checkbox") {
          next = !!el.checked;
        } else if (type === "radio") {
          if (el.checked) {
            next = el.value;
          } else {
            return;
          }
        } else {
          next = el.value;
        }
      } else if (currentTag === "textarea" || currentTag === "select") {
        next = el.value;
      } else {
        return;
      }
      model.signal.set(next);
    };
    el.addEventListener("input", modelHandler);
    el.addEventListener("change", modelHandler);
  }

  for (let i = 0; i < oldKeys.length; i++) {
    const key = oldKeys[i];
    if (key === "key" || key === "model" || key === "children" || /^on[a-zA-Z]/.test(key)) {
      continue;
    }
    if (key === "style") {
      if (
        !Object.prototype.hasOwnProperty.call(newProps, "style") ||
        newProps.style === undefined ||
        newProps.style === null
      ) {
        if (el.style) {
          el.style.cssText = "";
        }
      }
      continue;
    }
    if (key === "class" || key === "className") {
      if (
        !Object.prototype.hasOwnProperty.call(newProps, "class") &&
        !Object.prototype.hasOwnProperty.call(newProps, "className")
      ) {
        if (typeof el.className === "string") {
          el.className = "";
        } else if (el.removeAttribute) {
          el.removeAttribute("class");
        }
      }
      continue;
    }
    if (!Object.prototype.hasOwnProperty.call(newProps, key)) {
      removeElementProp(el, key);
    }
  }

  const model = modelBindingOf(newProps);
  const type = inputTypeOf(newProps);

  for (let i = 0; i < newKeys.length; i++) {
    const key = newKeys[i];
    if (key === "key" || key === "model" || key === "children" || /^on[a-zA-Z]/.test(key)) {
      continue;
    }
    if (key === "style") {
      const oldStyle = oldProps.style;
      const newStyle = newProps.style;
      if (newStyle === undefined || newStyle === null) {
        if (el.style) {
          el.style.cssText = "";
        }
      } else if (typeof newStyle === "string") {
        if (oldStyle !== newStyle && el.style) {
          el.style.cssText = newStyle;
        }
      } else if (typeof newStyle === "object") {
        if (typeof oldStyle === "string" && el.style) {
          el.style.cssText = "";
        } else if (oldStyle && typeof oldStyle === "object") {
          const oldStyleKeys = Object.keys(oldStyle);
          for (let j = 0; j < oldStyleKeys.length; j++) {
            const oldKey = oldStyleKeys[j];
            if (!Object.prototype.hasOwnProperty.call(newStyle, oldKey)) {
              setStyleProperty(el, oldKey, "");
            }
          }
        }
        const styleKeys = Object.keys(newStyle);
        for (let j = 0; j < styleKeys.length; j++) {
          const styleKey = styleKeys[j];
          if (oldStyle && typeof oldStyle === "object" && Object.is(oldStyle[styleKey], newStyle[styleKey])) {
            continue;
          }
          setStyleProperty(el, styleKey, newStyle[styleKey]);
        }
      }
      continue;
    }
    if (key === "className" || key === "class") {
      const nextClass = classToString(newProps[key]);
      if (typeof el.className === "string") {
        if (el.className !== nextClass) {
          el.className = nextClass;
        }
      } else if (el.setAttribute) {
        if (nextClass === "") {
          if (el.removeAttribute) {
            el.removeAttribute("class");
          }
        } else {
          el.setAttribute("class", nextClass);
        }
      }
      continue;
    }
    if (key === "value" && model !== null && !(tag === "input" && (type === "checkbox" || type === "radio"))) {
      continue;
    }
    if (key === "checked" && model !== null) {
      continue;
    }
    if (key === "selected" && model !== null && tag === "option") {
      continue;
    }
    let value = newProps[key];
    if (value === null || value === undefined || value === false) {
      removeElementProp(el, key);
      continue;
    }
    if (key === "value" && (tag === "input" || tag === "textarea" || tag === "select")) {
      const next = String(value);
      if (el.value !== next) {
        el.value = next;
      }
      continue;
    }
    const name = ATTR_ALIASES[key] || key;
    if (!/^[a-zA-Z_:][-a-zA-Z0-9_:.]*$/.test(name)) {
      continue;
    }
    if (isBooleanDomProp(el, name)) {
      const next = !!value;
      if (el[name] !== next) {
        el[name] = next;
      }
      setOrRemoveBooleanAttr(el, name, next);
      continue;
    }
    const stringValue = String(value);
    if (el.setAttribute) {
      el.setAttribute(name, stringValue);
    } else {
      el[name] = value;
    }
  }
}

const SVG_NAMESPACE = "http://www.w3.org/2000/svg";

function createElementDom(doc, tag, parent) {
  const lower = String(tag).toLowerCase();
  const isSvg = lower === "svg" || (parent && parent.namespaceURI === SVG_NAMESPACE);
  if (isSvg && typeof doc.createElementNS === "function") {
    return doc.createElementNS(SVG_NAMESPACE, tag);
  }
  return doc.createElement(tag);
}

function createMount(vnode, parent, before) {
  const doc = getDoc();
  if (!doc) {
    throw new Error("DOM is not available");
  }
  if (vnode.type === "text") {
    const dom = doc.createTextNode(vnode.text);
    parent.insertBefore(dom, before || null);
    return { kind: "text", vnode: vnode, dom: dom };
  }
  if (vnode.type === "element") {
    const dom = createElementDom(doc, vnode.tag, parent);
    parent.insertBefore(dom, before || null);
    const mount = {
      kind: "element",
      vnode: vnode,
      dom: dom,
      props: {},
      children: [],
      handlers: Object.create(null),
      boundEvents: new Set()
    };
    updateElementProps(mount, {}, vnode.props);
    mount.props = vnode.props;
    for (let i = 0; i < vnode.children.length; i++) {
      mount.children.push(createMount(vnode.children[i], dom, null));
    }
    syncModelProperty(mount);
    return mount;
  }
  if (vnode.type === "fragment") {
    const start = doc.createComment("t");
    const end = doc.createComment("/t");
    parent.insertBefore(start, before || null);
    parent.insertBefore(end, before || null);
    const mount = {
      kind: "fragment",
      vnode: vnode,
      start: start,
      end: end,
      children: []
    };
    for (let i = 0; i < vnode.children.length; i++) {
      mount.children.push(createMount(vnode.children[i], parent, end));
    }
    return mount;
  }
  if (vnode.type === "component") {
    const start = doc.createComment("t");
    const end = doc.createComment("/t");
    parent.insertBefore(start, before || null);
    parent.insertBefore(end, before || null);
    const mount = {
      kind: "component",
      vnode: vnode,
      instance: null,
      start: start,
      end: end,
      children: []
    };
    const instance = createComponentInstance(mount, vnode, null);
    mount.instance = instance;
    const output = renderInstanceOutput(instance);
    mount.children = reconcileChildren(parent, [], output, end);
    instance.mounted = true;
    runPendingEffects(instance);
    return mount;
  }
  throw new TypeError("invalid virtual node type");
}

function patchMount(mount, vnode) {
  if (vnode.type === "text") {
    if (mount.dom.data !== vnode.text) {
      mount.dom.data = vnode.text;
    }
    mount.vnode = vnode;
    return;
  }
  if (vnode.type === "element") {
    const oldProps = mount.props;
    mount.vnode = vnode;
    updateElementProps(mount, oldProps, vnode.props);
    mount.children = reconcileChildren(mount.dom, mount.children, vnode.children, null);
    mount.props = vnode.props;
    syncModelProperty(mount);
    return;
  }
  if (vnode.type === "fragment") {
    const parent = mount.start.parentNode;
    mount.children = reconcileChildren(parent, mount.children, vnode.children, mount.end);
    mount.vnode = vnode;
    return;
  }
  if (vnode.type === "component") {
    const instance = mount.instance;
    instance.props = vnode.props;
    instance.vnode = vnode;
    mount.vnode = vnode;
    rerenderComponent(instance);
    return;
  }
  throw new TypeError("invalid virtual node type");
}

function rerenderComponent(instance) {
  const mount = instance.mount;
  if (!mount) {
    return;
  }
  const output = renderInstanceOutput(instance);
  const parent = mount.start.parentNode;
  if (!parent) {
    return;
  }
  mount.children = reconcileChildren(parent, mount.children, output, mount.end);
  if (instance.mounted) {
    runPendingEffects(instance);
  }
}

/* ---------------------------------------------------------------------------
 * Hydration
 * ------------------------------------------------------------------------- */

function nextHydrateRecord() {
  if (hydrateRecords === null || hydrateRecordIndex >= hydrateRecords.length) {
    return null;
  }
  const record = hydrateRecords[hydrateRecordIndex];
  hydrateRecordIndex += 1;
  return Array.isArray(record) ? record : null;
}

function hydrateMismatch(message) {
  const err = new Error("hydration mismatch: " + message);
  err.tesseraHydrationMismatch = true;
  return err;
}

function hydrateVNode(vnode, parent, cursor) {
  if (vnode.type === "text") {
    const node = cursor.node;
    if (!node || node.nodeType !== 3) {
      throw hydrateMismatch("expected text node");
    }
    cursor.node = node.nextSibling;
    if (node.data !== vnode.text) {
      node.data = vnode.text;
    }
    return { kind: "text", vnode: vnode, dom: node };
  }
  if (vnode.type === "element") {
    const node = cursor.node;
    if (!node || node.nodeType !== 1) {
      throw hydrateMismatch("expected element <" + vnode.tag + ">");
    }
    if (String(node.tagName).toLowerCase() !== vnode.tag.toLowerCase()) {
      throw hydrateMismatch("expected <" + vnode.tag + "> but found <" + node.tagName + ">");
    }
    cursor.node = node.nextSibling;
    const mount = {
      kind: "element",
      vnode: vnode,
      dom: node,
      props: {},
      children: [],
      handlers: Object.create(null),
      boundEvents: new Set()
    };
    updateElementProps(mount, {}, vnode.props);
    mount.props = vnode.props;
    const childCursor = { node: node.firstChild };
    mount.children = [];
    for (let i = 0; i < vnode.children.length; i++) {
      mount.children.push(hydrateVNode(vnode.children[i], node, childCursor));
    }
    while (childCursor.node) {
      const extra = childCursor.node;
      childCursor.node = extra.nextSibling;
      node.removeChild(extra);
    }
    syncModelProperty(mount);
    return mount;
  }
  if (vnode.type === "fragment") {
    const start = cursor.node;
    if (!start || start.nodeType !== 8 || start.data !== "t") {
      throw hydrateMismatch("expected fragment start marker");
    }
    cursor.node = start.nextSibling;
    const mount = {
      kind: "fragment",
      vnode: vnode,
      start: start,
      end: null,
      children: []
    };
    for (let i = 0; i < vnode.children.length; i++) {
      mount.children.push(hydrateVNode(vnode.children[i], parent, cursor));
    }
    const end = cursor.node;
    if (!end || end.nodeType !== 8 || end.data !== "/t") {
      throw hydrateMismatch("expected fragment end marker");
    }
    cursor.node = end.nextSibling;
    mount.end = end;
    return mount;
  }
  if (vnode.type === "component") {
    const start = cursor.node;
    if (!start || start.nodeType !== 8 || start.data !== "t") {
      throw hydrateMismatch("expected component start marker");
    }
    cursor.node = start.nextSibling;
    const mount = {
      kind: "component",
      vnode: vnode,
      instance: null,
      start: start,
      end: null,
      children: []
    };
    const record = nextHydrateRecord();
    const instance = createComponentInstance(mount, vnode, record);
    mount.instance = instance;
    hydrationMounts.push(mount);
    const output = renderInstanceOutput(instance);
    for (let i = 0; i < output.length; i++) {
      mount.children.push(hydrateVNode(output[i], parent, cursor));
    }
    const end = cursor.node;
    if (!end || end.nodeType !== 8 || end.data !== "/t") {
      throw hydrateMismatch("expected component end marker");
    }
    cursor.node = end.nextSibling;
    mount.end = end;
    instance.mounted = true;
    runPendingEffects(instance);
    return mount;
  }
  throw new TypeError("invalid virtual node type");
}

function clearContainer(container) {
  while (container.firstChild) {
    container.removeChild(container.firstChild);
  }
}

function resolveTarget(target) {
  const doc = getDoc();
  if (!doc) {
    throw new Error("document is not available");
  }
  if (typeof target === "string") {
    let element = null;
    if (typeof doc.querySelector === "function") {
      element = doc.querySelector(target);
    }
    if (!element && target.charAt(0) === "#" && typeof doc.getElementById === "function") {
      element = doc.getElementById(target.slice(1));
    }
    if (!element) {
      throw new Error("root target not found: " + target);
    }
    return element;
  }
  if (target && target.nodeType === 1) {
    return target;
  }
  throw new TypeError("root target must be a selector or element");
}

function makeRootProps(props) {
  const out = {};
  if (props && typeof props === "object") {
    const keys = Object.keys(props);
    for (let i = 0; i < keys.length; i++) {
      out[keys[i]] = props[keys[i]];
    }
  }
  out.children = [];
  return out;
}

function makeRootComponentVNode(component, props) {
  if (typeof component !== "function") {
    throw new TypeError("frontend entry must default-export a component function");
  }
  const vnode = {
    type: "component",
    fn: component,
    props: makeRootProps(props),
    key: null
  };
  vnode[VNODE] = true;
  return vnode;
}

function mountRoot(component, container, props) {
  clearContainer(container);
  const vnode = makeRootComponentVNode(component, props);
  return createMount(vnode, container, null);
}

function hydrateRoot(component, container, props, stateRecords) {
  const vnode = makeRootComponentVNode(component, props);
  const previousRecords = hydrateRecords;
  const previousIndex = hydrateRecordIndex;
  const previousMounts = hydrationMounts;
  hydrateRecords = Array.isArray(stateRecords) ? stateRecords : [];
  hydrateRecordIndex = 0;
  hydrationMounts = [];
  const cursor = { node: container.firstChild };
  try {
    const mount = hydrateVNode(vnode, container, cursor);
    if (cursor.node !== null && cursor.node !== undefined) {
      throw hydrateMismatch("unexpected trailing DOM nodes");
    }
    return mount;
  } catch (err) {
    for (let i = 0; i < hydrationMounts.length; i++) {
      cleanupMount(hydrationMounts[i]);
    }
    if (err && err.tesseraHydrationMismatch) {
      clearContainer(container);
      return mountRoot(component, container, props);
    }
    throw err;
  } finally {
    hydrateRecords = previousRecords;
    hydrateRecordIndex = previousIndex;
    hydrationMounts = previousMounts;
  }
}

function readPageData() {
  const doc = getDoc();
  if (!doc || typeof doc.getElementById !== "function") {
    return {};
  }
  const element = doc.getElementById("__tessera_data__");
  if (!element) {
    return {};
  }
  const raw = element.textContent !== undefined && element.textContent !== null
    ? element.textContent
    : element.innerHTML;
  try {
    const parsed = JSON.parse(String(raw || "{}"));
    return parsed && typeof parsed === "object" ? parsed : {};
  } catch (err) {
    return {};
  }
}

export function start(component) {
  const doc = getDoc();
  if (!doc) {
    throw new Error("start() requires a DOM");
  }
  const data = readPageData();
  configureClient(typeof data.basePath === "string" ? data.basePath : "");
  installWindowListeners();
  const container = (typeof doc.getElementById === "function" && doc.getElementById("app"))
    || doc.body
    || doc.documentElement;
  if (!container) {
    throw new Error("start() requires a #app container or body");
  }
  if (data.mode === "ssr") {
    return hydrateRoot(component, container, data.props || {}, data.state || []);
  }
  return mountRoot(component, container, data.props || {});
}

export function mount(component, target, props) {
  configureClient("");
  installWindowListeners();
  const container = resolveTarget(target);
  return mountRoot(component, container, props || {});
}

export function hydrate(component, target, props) {
  const data = readPageData();
  configureClient(typeof data.basePath === "string" ? data.basePath : "");
  installWindowListeners();
  const container = resolveTarget(target);
  const finalProps = props !== undefined ? props : (data.props || {});
  return hydrateRoot(component, container, finalProps, data.state || []);
}

export function createRoot(target) {
  let container = null;
  let currentMount = null;
  const api = {
    render: function (component, props) {
      if (container === null) {
        container = resolveTarget(target);
      }
      if (!clientConfigured) {
        configureClient("");
        installWindowListeners();
      }
      if (currentMount !== null) {
        removeMount(currentMount);
        currentMount = null;
      }
      currentMount = mountRoot(component, container, props || {});
      return api;
    },
    hydrate: function (component, props) {
      if (container === null) {
        container = resolveTarget(target);
      }
      const data = readPageData();
      configureClient(typeof data.basePath === "string" ? data.basePath : "");
      installWindowListeners();
      const finalProps = props !== undefined ? props : (data.props || {});
      currentMount = hydrateRoot(component, container, finalProps, data.state || []);
      return api;
    },
    unmount: function () {
      if (currentMount !== null) {
        removeMount(currentMount);
        currentMount = null;
      }
      return api;
    }
  };
  return api;
}
