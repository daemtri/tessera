import {
  html, signal, computed, effect, batch, untrack, useSignal, useEffect,
  useMemo, bind, router, navigate, link, renderToString, start, mount,
  hydrate, createRoot, flushSync
} from "tessera";

function assert(condition, message) {
  if (!condition) {
    throw new Error(message || "assertion failed");
  }
}

function eq(actual, expected, message) {
  if (!Object.is(actual, expected)) {
    throw new Error((message || "not equal") + ": expected " + JSON.stringify(expected) + ", got " + JSON.stringify(actual));
  }
}

function resetApp() {
  document.__reset("/", "", "");
  const app = document.createElement("div");
  app.setAttribute("id", "app");
  document.body.appendChild(app);
  return app;
}

function appendData(data) {
  const script = document.createElement("script");
  script.setAttribute("id", "__tessera_data__");
  script.setAttribute("type", "application/json");
  script.appendChild(document.createTextNode(JSON.stringify(data)));
  document.body.appendChild(script);
}

function textOf(id) {
  const node = document.getElementById(id);
  assert(node !== null, "missing element #" + id);
  return node.textContent;
}

function assertSignalReactivity() {
  const source = signal(1);
  const doubled = computed(() => source() * 2);
  const seen = [];
  const stop = effect(() => {
    seen.push(doubled());
  });
  eq(seen.length, 1, "effect initial run count");
  eq(seen[0], 2, "effect initial computed value");
  source.set(2);
  flushSync();
  eq(seen.length, 2, "effect rerun count");
  eq(seen[1], 4, "effect recomputed value");
  batch(() => {
    source.set(3);
    source.set(4);
  });
  flushSync();
  eq(seen.length, 3, "batched effect rerun count");
  eq(seen[2], 8, "batched computed value");
  stop();
  source.set(5);
  flushSync();
  eq(seen.length, 3, "stopped effect must not run");
  eq(untrack(() => doubled.peek()), 10, "untracked peek");
  eq(source.peek(), 5, "signal peek");
}

function assertClosureBuilderSyntax() {
  resetApp();
  const show = signal(true);
  const label = signal("value");
  const items = signal([
    { id: "a", name: "A" },
    { id: "b", name: "B" }
  ]);
  const rowIds = [];
  const App = () => html.div({ id: "builder" }, () => {
    html.h1("title");
    if (show()) {
      html.p({ id: "yes" }, "yes");
    } else {
      html.p({ id: "no" }, "no");
    }
    html.ul({ id: "items" }, () => {
      for (const item of items()) {
        rowIds.push(item.id);
        html.li({ id: "item-" + item.id, key: item.id }, item.name);
      }
    });
    html.span({ id: "frag-host" }, () => {
      html.fragment({ key: "frag" }, () => {
        html.b("x");
        html.i("y");
      });
    });
    html.p({ id: "sig" }, label);
    html.div({ id: "dynamic" }, () => {
      html.text("count=");
      html.text(items().length);
    });
  });
  const root = createRoot("#app").render(App);
  eq(textOf("yes"), "yes", "if branch rendered");
  eq(document.getElementById("no"), null, "else branch not rendered");
  eq(rowIds.join(","), "a,b", "for loop runs inside closure");
  eq(textOf("item-a"), "A");
  eq(textOf("sig"), "value", "reactive signal passed as child value");
  eq(textOf("dynamic"), "count=2", "html.text appends dynamic values");
  eq(document.getElementById("frag-host").textContent, "xy", "fragment closure collects children");
  label.set("changed");
  flushSync();
  eq(textOf("sig"), "changed", "reactive signal child value updates");
  show.set(false);
  flushSync();
  eq(document.getElementById("yes"), null, "if branch removed on rerender");
  eq(textOf("no"), "no", "else branch rendered on rerender");

  let rejected = false;
  try {
    html.div({}, "a", "b");
  } catch (err) {
    rejected = err instanceof TypeError;
  }
  eq(rejected, true, "multiple child arguments must be rejected");
  rejected = false;
  try {
    html.div("a", "b");
  } catch (err) {
    rejected = err instanceof TypeError;
  }
  eq(rejected, true, "second argument without props must be rejected");
  rejected = false;
  try {
    link("/", "a", "b");
  } catch (err) {
    rejected = err instanceof TypeError;
  }
  eq(rejected, true, "link must reject multiple children");
  root.unmount();
}

function assertMountAndTwoWayBinding() {
  resetApp();
  const name = signal("Ada");
  const enabled = signal(false);
  const count = signal(0);
  const Child = (props) => html.input({ ...bind(props.model), id: "child-input" });
  const App = () => {
    const scoped = useSignal(10);
    const memo = useMemo(() => count() * 3, [count()]);
    return html.div({ id: "box", class: ["box", { open: count() % 2 === 0 }] }, () => {
      html.h1({ id: "title" }, () => {
        html.text("Hi ");
        html.text(name);
      });
      html.input({ ...bind(name), id: "name-input" });
      html(Child, { model: name });
      html.input({ id: "toggle", type: "checkbox", model: enabled });
      html.p({ id: "count" }, count);
      html.p({ id: "scoped" }, scoped);
      html.p({ id: "memo" }, memo);
      html.button({ id: "inc", onClick: () => count.update((v) => v + 1) }, "+");
    });
  };
  const root = createRoot("#app").render(App);
  eq(textOf("title"), "Hi Ada");
  eq(document.getElementById("box").className, "box open");
  eq(document.getElementById("name-input").value, "Ada");
  eq(document.getElementById("child-input").value, "Ada");
  eq(textOf("count"), "0");
  eq(textOf("scoped"), "10");
  eq(textOf("memo"), "0");

  const nameInput = document.getElementById("name-input");
  nameInput.value = "Bob";
  nameInput.dispatchEvent({ type: "input" });
  flushSync();
  eq(textOf("title"), "Hi Bob", "input event updates signal");
  eq(document.getElementById("child-input").value, "Bob", "model signal propagated to sibling");
  eq(name(), "Bob");

  const childInput = document.getElementById("child-input");
  childInput.value = "Cara";
  childInput.dispatchEvent({ type: "input" });
  flushSync();
  eq(textOf("title"), "Hi Cara", "component forwarded model signal");
  eq(document.getElementById("name-input").value, "Cara");

  name.set("Dan");
  flushSync();
  eq(document.getElementById("name-input").value, "Dan", "external signal update writes DOM value");
  eq(textOf("title"), "Hi Dan");

  document.getElementById("inc").dispatchEvent({ type: "click", button: 0 });
  flushSync();
  eq(textOf("count"), "1", "click handler updates count");
  eq(textOf("memo"), "3", "useMemo recomputes when deps change");
  eq(document.getElementById("box").className, "box", "class object toggles");
  eq(textOf("scoped"), "10", "useSignal persists across renders");

  const toggle = document.getElementById("toggle");
  toggle.checked = true;
  toggle.dispatchEvent({ type: "change" });
  flushSync();
  eq(enabled(), true, "checkbox model updates signal");
  eq(document.getElementById("toggle").checked, true, "checkbox stays checked");

  root.unmount();
  eq(document.getElementById("app").childNodes.length, 0, "unmount removes root nodes");
}

function assertEffectLifecycle() {
  resetApp();
  let runs = 0;
  let cleanups = 0;
  const App = () => {
    useEffect(() => {
      runs += 1;
      return () => { cleanups += 1; };
    }, []);
    return html.span({ id: "fx" }, "fx");
  };
  const root = createRoot("#app").render(App);
  eq(runs, 1, "effect runs after mount");
  eq(cleanups, 0);
  root.unmount();
  eq(cleanups, 1, "effect cleanup runs on unmount");
}

function assertKeyedListAndFragment() {
  resetApp();
  const items = signal([
    { id: "a", text: "A" },
    { id: "b", text: "B" },
    { id: "c", text: "C" }
  ]);
  const List = () => html.ul({ id: "list" }, () => {
    for (const item of items()) {
      html.li({ key: item.id, id: "li-" + item.id }, item.text);
    }
    html.fragment({ key: "extra" }, () => {
      html.span({ id: "extra" }, "X");
    });
  });
  createRoot("#app").render(List);
  const list = document.getElementById("list");
  function liTexts() {
    const result = [];
    for (let i = 0; i < list.childNodes.length; i++) {
      const node = list.childNodes[i];
      if (node.nodeType === 1 && node.localName === "li") {
        result.push(node.textContent);
      }
    }
    return result.join(",");
  }
  eq(liTexts(), "A,B,C");
  const nodeB = document.getElementById("li-b");
  items.set([
    { id: "c", text: "C" },
    { id: "a", text: "A" },
    { id: "b", text: "B2" }
  ]);
  flushSync();
  eq(liTexts(), "C,A,B2", "keyed list reorder");
  eq(document.getElementById("li-b") === nodeB, true, "keyed list reuses DOM node");
  eq(nodeB.textContent, "B2", "reused node text updated");
  eq(textOf("extra"), "X", "keyed fragment sibling preserved");
  items.set([
    { id: "c", text: "C" },
    { id: "a", text: "A" }
  ]);
  flushSync();
  eq(liTexts(), "C,A", "keyed list removal");
  eq(document.getElementById("li-b"), null, "removed keyed node detached");
}

function assertRouterAndNavigation() {
  resetApp();
  const routes = {
    "/": () => html.div({ id: "route" }, "home"),
    "/about/:id": (props) => html.div({ id: "route" }, () => {
      html.text("about=");
      html.text(props.params.id);
      html.text(",q=");
      html.text(props.query.q || "");
      html.text(",who=");
      html.text(props.who);
    }),
    "*": () => html.div({ id: "route" }, "missing")
  };
  const App = (props) => html.div(() => {
    html.nav(() => {
      link("/about/7?q=hi", { id: "about-link" }, "About");
      link("/", { id: "home-link" }, "Home");
    });
    html.main(() => {
      html.text(router(routes, props));
    });
  });
  createRoot("#app").render(App, { who: "Bob" });
  eq(textOf("route"), "home");
  const aboutLink = document.getElementById("about-link");
  eq(aboutLink.getAttribute("href"), "/about/7?q=hi");
  eq(document.getElementById("home-link").getAttribute("href"), "/");

  const clickEvent = { type: "click", button: 0, target: aboutLink };
  aboutLink.dispatchEvent(clickEvent);
  flushSync();
  eq(clickEvent.defaultPrevented, true, "internal anchor click prevented");
  eq(location.pathname, "/about/7");
  eq(location.search, "?q=hi");
  eq(textOf("route"), "about=7,q=hi,who=Bob");

  navigate("/nope");
  flushSync();
  eq(textOf("route"), "missing", "wildcard route");
  navigate("/", { replace: true });
  flushSync();
  eq(textOf("route"), "home");
  eq(location.pathname, "/");
}

function hydrationComponent(props) {
  const count = useSignal(5);
  const label = useSignal("hello");
  useEffect(() => {
    globalThis.__hydrate_effect_runs = (globalThis.__hydrate_effect_runs || 0) + 1;
    return () => {
      globalThis.__hydrate_cleanups = (globalThis.__hydrate_cleanups || 0) + 1;
    };
  }, []);
  return html.div({ id: "hydrated" }, () => {
    html.h2({ id: "heading" }, () => {
      html.text("About ");
      html.text(props.params.id);
      html.text(" q=");
      html.text(props.query.q || "");
      html.text(" who=");
      html.text(props.who);
    });
    html.p({ id: "num" }, count);
    html.button({ id: "bump", onClick: () => count.set(count() + 1) }, "+");
    html.input({ id: "label-input", model: label });
    html.p({ id: "label" }, label);
    link("/", { id: "back-link" }, "Home");
  });
}

const hydrationRoutes = {
  "/": () => html.div({ id: "home5" }, "home"),
  "/about/:id": hydrationComponent
};

function HydrationApp(props) {
  return html.div({ id: "root5" }, () => {
    html.main(() => {
      html.text(router(hydrationRoutes, props));
    });
  });
}

function assertHydrationReusesDomAndState() {
  document.__reset("/site/about/7", "?q=hi", "");
  const app = document.createElement("div");
  app.setAttribute("id", "app");
  document.body.appendChild(app);
  globalThis.__hydrate_effect_runs = 0;
  globalThis.__hydrate_cleanups = 0;
  const server = renderToString(HydrationApp, { who: "Bob" }, {
    path: "/about/7",
    query: { q: "hi" },
    basePath: "/site"
  });
  eq(globalThis.__hydrate_effect_runs, 0, "SSR must not run effects");
  eq(server.html.indexOf("About 7 q=hi who=Bob") !== -1, true, "SSR heading rendered");
  eq(server.state.length, 2, "root + route component hook records");
  eq(server.state[1][0], 5, "SSR useSignal state captured");
  eq(server.state[1][1], "hello", "SSR second useSignal captured");

  app.innerHTML = server.html;
  appendData({ mode: "ssr", props: { who: "Bob" }, state: server.state, basePath: "/site" });
  const headingBefore = document.getElementById("heading");
  const numBefore = document.getElementById("num");
  const inputBefore = document.getElementById("label-input");

  start(HydrationApp);
  eq(document.getElementById("heading") === headingBefore, true, "hydrate reuses heading DOM node");
  eq(document.getElementById("num") === numBefore, true, "hydrate reuses paragraph DOM node");
  eq(document.getElementById("label-input") === inputBefore, true, "hydrate reuses input DOM node");
  eq(textOf("heading"), "About 7 q=hi who=Bob");
  eq(textOf("num"), "5", "hydrate restores hook state");
  eq(document.getElementById("label-input").value, "hello", "hydrate restores model value");
  eq(textOf("label"), "hello");
  eq(globalThis.__hydrate_effect_runs, 1, "effect runs once after hydration");
  eq(document.getElementById("back-link").getAttribute("href"), "/site/", "link respects basePath");

  document.getElementById("bump").dispatchEvent({ type: "click", button: 0 });
  flushSync();
  eq(textOf("num"), "6", "hydrated hook state updates");

  const input = document.getElementById("label-input");
  input.value = "world";
  input.dispatchEvent({ type: "input" });
  flushSync();
  eq(textOf("label"), "world", "hydrated model binding updates");

  const backLink = document.getElementById("back-link");
  const clickEvent = { type: "click", button: 0, target: backLink };
  backLink.dispatchEvent(clickEvent);
  flushSync();
  eq(clickEvent.defaultPrevented, true, "basePath anchor click intercepted");
  eq(location.pathname, "/site/", "history updated with basePath");
  eq(textOf("home5"), "home", "router strips basePath");
}

function assertHydrationMismatchFallsBackToMount() {
  document.__reset("/site/about/7", "?q=hi", "");
  const app = document.createElement("div");
  app.setAttribute("id", "app");
  document.body.appendChild(app);
  app.innerHTML = "<p id=\"broken\">broken</p>";
  appendData({
    mode: "ssr",
    props: { who: "Bob" },
    state: [[], [5, "hello", null]],
    basePath: "/site"
  });
  start(HydrationApp);
  eq(textOf("heading"), "About 7 q=hi who=Bob", "mismatch falls back to client mount");
  eq(textOf("num"), "5");
  eq(document.getElementById("broken"), null, "old broken markup cleared");
  const bump = document.getElementById("bump");
  bump.dispatchEvent({ type: "click", button: 0 });
  flushSync();
  eq(textOf("num"), "6", "fallback mount remains interactive");
}

function assertConditionalSiblingPropsCleanup() {
  resetApp();
  const showNotice = signal(false);
  const App = () => html.div({ id: "host" }, () => {
    if (showNotice()) {
      html.div(
        { class: "alert alert-ok", style: { color: "red", marginTop: 4 } },
        "notice"
      );
    }
    html.div({ id: "view" }, "view");
  });
  const root = createRoot("#app").render(App);
  const initialView = document.getElementById("view");
  eq(initialView.className, "", "initial view has no stale class");
  eq(initialView.getAttribute("style") === null || initialView.getAttribute("style") === "", true, "initial view has no stale style");

  showNotice.set(true);
  flushSync();
  eq(document.getElementById("view").className, "", "view created after notice has no stale class");
  eq(document.querySelector(".alert-ok") !== null, true, "notice rendered");

  showNotice.set(false);
  flushSync();
  const viewAfter = document.getElementById("view");
  eq(viewAfter.className, "", "reused conditional sibling class cleared");
  eq(viewAfter.getAttribute("style") === null || viewAfter.getAttribute("style") === "", true, "reused conditional sibling style cleared");
  eq(viewAfter.textContent, "view");
  root.unmount();
}

function assertCsrMount() {
  document.__reset("/", "", "");
  const app = document.createElement("div");
  app.setAttribute("id", "app");
  document.body.appendChild(app);
  app.innerHTML = "stale";
  const App = () => html.div({ id: "csr" }, "mounted");
  const root = createRoot("#app").render(App);
  eq(textOf("csr"), "mounted");
  eq(document.getElementById("app").childNodes[0].nodeType, 8, "root component starts with marker");
  root.unmount();
  eq(document.getElementById("app").childNodes.length, 0);

  // mount/hydrate convenience exports.
  document.__reset("/", "", "");
  const target = document.createElement("div");
  target.setAttribute("id", "target");
  document.body.appendChild(target);
  mount(App, "#target");
  eq(textOf("csr"), "mounted");
  eq(document.getElementById("target").childNodes.length > 0, true);
  hydrate(App, "#target");
  eq(textOf("csr"), "mounted");
}

try {
  assertSignalReactivity();
  assertClosureBuilderSyntax();
  assertMountAndTwoWayBinding();
  assertEffectLifecycle();
  assertKeyedListAndFragment();
  assertRouterAndNavigation();
  assertHydrationReusesDomAndState();
  assertHydrationMismatchFallsBackToMount();
  assertConditionalSiblingPropsCleanup();
  assertCsrMount();
  globalThis.__tessera_test_result = "ok";
} catch (err) {
  globalThis.__tessera_test_result = "failed";
  var message = err && err.message ? String(err.message) : String(err);
  var stack = err && err.stack ? String(err.stack) : "";
  globalThis.__tessera_test_error = message + "\n" + stack;
}
globalThis.__tessera_test_done = true;
