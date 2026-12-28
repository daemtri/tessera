package main

import (
	"log/slog"
	"net/http"
	"strings"
	"testing"
	"time"
)

func TestRuntimeAsyncHandlers(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/async", async function () {
  await Promise.resolve();
  return { ok: true, v: 1 };
});
app.get("/api/ctx", async function (ctx) {
  await Promise.resolve();
  return ctx.json(201, { made: true });
});
app.get("/api/undefined", async function () {
  await Promise.resolve();
});
app.get("/api/reject", async function () {
  await Promise.resolve();
  throw new Error("boom");
});
app.get("/api/sync", function () {
  return { ok: true };
});
app.notFound(async function (ctx) {
  await Promise.resolve();
  return ctx.text(404, "async-nf");
});`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })

	rec := runtimeRequest(rt, http.MethodGet, "/api/async", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/async => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeRuntimeJSON(t, rec); got["ok"] != true || got["v"] != float64(1) {
		t.Fatalf("/api/async body = %#v", got)
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/ctx", "", "")
	if rec.Code != http.StatusCreated {
		t.Fatalf("/api/ctx => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeRuntimeJSON(t, rec); got["made"] != true {
		t.Fatalf("/api/ctx body = %#v", got)
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/undefined", "", "")
	if rec.Code != http.StatusNoContent || rec.Body.Len() != 0 {
		t.Fatalf("/api/undefined => %d %q", rec.Code, rec.Body.String())
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/reject", "", "")
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("/api/reject => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeRuntimeJSON(t, rec); got["ok"] != false || got["error"] != "接口处理失败" {
		t.Fatalf("/api/reject body = %#v", got)
	}
	out := logBuf.String()
	for _, want := range []string{"site=testsite", "route=/api/reject", "boom"} {
		if !strings.Contains(out, want) {
			t.Fatalf("async rejection log missing %q:\n%s", want, out)
		}
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/sync", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/sync => %d %q", rec.Code, rec.Body.String())
	}

	rec = runtimeRequest(rt, http.MethodGet, "/missing", "", "")
	if rec.Code != http.StatusNotFound || rec.Body.String() != "async-nf" {
		t.Fatalf("async notFound => %d %q", rec.Code, rec.Body.String())
	}
	rec = runtimeRequest(rt, http.MethodHead, "/missing", "", "")
	if rec.Code != http.StatusNotFound || rec.Body.Len() != 0 {
		t.Fatalf("async notFound HEAD => %d %q", rec.Code, rec.Body.String())
	}
}

func TestRuntimeAsyncTimeoutAndLatePromise(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var release = null;
var lateRan = false;
app.get("/api/hang", async function () {
  await new Promise(function (resolve) { release = resolve; });
  lateRan = true;
  return { ok: true };
});
app.get("/api/has-release", function () {
  return { has: typeof release === "function", lateRan: lateRan };
});
app.get("/api/release", function () {
  if (release) release();
  return { released: true };
});
app.get("/api/state", function () {
  return { lateRan: lateRan };
});
app.get("/api/spin", async function () {
  while (true) {}
});
app.get("/api/ok", function () {
  return { ok: true };
});`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Timeout = 80 * time.Millisecond })

	hangDone := make(chan int, 1)
	go func() {
		hangDone <- runtimeRequest(rt, http.MethodGet, "/api/hang", "", "").Code
	}()
	waitFor(t, time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/has-release", "", "")
		if rec.Code != http.StatusOK {
			return false
		}
		return decodeRuntimeJSON(t, rec)["has"] == true
	})
	select {
	case code := <-hangDone:
		if code != http.StatusGatewayTimeout {
			t.Fatalf("/api/hang timeout => %d, want 504", code)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("/api/hang did not time out")
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/release", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/release => %d %q", rec.Code, rec.Body.String())
	}
	// The host ignores the timed-out operation's settlement (no stale response), but a
	// JS-controlled inner promise may still run user continuations inside goja; the stale
	// operation cannot write a response or start new database work (see DB stale-op test).
	rec := runtimeRequest(rt, http.MethodGet, "/api/state", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/state => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeRuntimeJSON(t, rec); got["lateRan"] != true {
		t.Fatalf("expected JS-controlled late continuation side effect to be observable in state: %#v", got)
	}

	rec = runtimeRequest(rt, http.MethodGet, "/api/spin", "", "")
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("/api/spin => %d, want 504", rec.Code)
	}
	rec = runtimeRequest(rt, http.MethodGet, "/api/ok", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/ok after timeouts => %d %q", rec.Code, rec.Body.String())
	}
}

func TestRuntimeAsyncTimer(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.every(15, async function () {
  await Promise.resolve();
  console.log("async-tick");
});
app.get("/api/ok", function () { return { ok: true }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })
	waitFor(t, 2*time.Second, func() bool { return strings.Count(logBuf.String(), "async-tick") >= 2 })
	rt.Stop()
	before := strings.Count(logBuf.String(), "async-tick")
	time.Sleep(60 * time.Millisecond)
	if after := strings.Count(logBuf.String(), "async-tick"); after != before {
		t.Fatalf("timer kept firing after Stop: before=%d after=%d\n%s", before, after, logBuf.String())
	}
}

func TestRuntimeAsyncTimerFailureContinues(t *testing.T) {
	t.Run("rejection", func(t *testing.T) {
		var logBuf syncBuffer
		logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
		dir := writeRuntimeSite(t, map[string]string{
			"index.js": `
app.every(20, async function () {
  console.log("tick-fail");
  await Promise.reject(new Error("timer-boom"));
});
app.get("/api/ok", function () { return { ok: true }; });`,
		})
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })
		waitFor(t, 2*time.Second, func() bool {
			out := logBuf.String()
			return strings.Contains(out, "定时任务执行失败") && strings.Count(out, "tick-fail") >= 2
		})
		if out := logBuf.String(); !strings.Contains(out, "timer-boom") || !strings.Contains(out, "task=every(20ms)") {
			t.Fatalf("timer rejection log missing details:\n%s", out)
		}
		if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("/api/ok after timer rejection => %d", rec.Code)
		}
	})

	t.Run("timeout", func(t *testing.T) {
		var logBuf syncBuffer
		logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
		dir := writeRuntimeSite(t, map[string]string{
			"index.js": `
app.every(20, async function () {
  console.log("tick-timeout");
  await new Promise(function () {});
});
app.get("/api/ok", function () { return { ok: true }; });`,
		})
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
			c.Logger = logger
			c.Timeout = 80 * time.Millisecond
		})
		waitFor(t, 3*time.Second, func() bool {
			out := logBuf.String()
			return strings.Contains(out, "定时任务执行超时") && strings.Count(out, "tick-timeout") >= 2
		})
		if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("/api/ok after timer timeout => %d", rec.Code)
		}
	})
}

func TestRuntimeStopCancelsAsyncHandler(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/wait", async function () {
  console.log("waiting");
  await new Promise(function () {});
  return { ok: true };
});`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })
	done := make(chan int, 1)
	go func() {
		done <- runtimeRequest(rt, http.MethodGet, "/api/wait", "", "").Code
	}()
	waitFor(t, time.Second, func() bool { return strings.Contains(logBuf.String(), "waiting") })
	start := time.Now()
	rt.Stop()
	if elapsed := time.Since(start); elapsed > 800*time.Millisecond {
		t.Fatalf("Stop took too long: %v", elapsed)
	}
	select {
	case code := <-done:
		if code != http.StatusInternalServerError && code != http.StatusGatewayTimeout {
			t.Fatalf("cancelled async handler => %d", code)
		}
	case <-time.After(time.Second):
		t.Fatal("cancelled async handler request did not finish")
	}
}

func TestRuntimeReloadCancelsInFlightAsync(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/wait", async function () {
  console.log("old-waiting");
  await new Promise(function () {});
  return { v: 1 };
});
app.get("/api/v", function () { return { v: 1 }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) {
		c.Logger = logger
		c.WatchInterval = 20 * time.Millisecond
	})
	rt.StartWatcher()
	done := make(chan int, 1)
	go func() {
		done <- runtimeRequest(rt, http.MethodGet, "/api/wait", "", "").Code
	}()
	waitFor(t, time.Second, func() bool { return strings.Contains(logBuf.String(), "old-waiting") })
	writeRuntimeFileChanged(t, dir, "index.js", `app.get("/api/v", function () { return { v: 2 }; });`, 1)
	waitFor(t, 3*time.Second, func() bool {
		rec := runtimeRequest(rt, http.MethodGet, "/api/v", "", "")
		return rec.Code == http.StatusOK && strings.Contains(rec.Body.String(), `"v":2`)
	})
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("old in-flight async handler was not canceled on reload")
	}
}

func TestRuntimeAsyncThrowingRejectionReason(t *testing.T) {
	t.Run("handler", func(t *testing.T) {
		var logBuf syncBuffer
		logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
		dir := writeRuntimeSite(t, map[string]string{
			"index.js": `
app.get("/api/bad-reason", async function () {
  await Promise.resolve();
  throw {
    toString: function () { throw new Error("stringify-boom"); }
  };
});
app.get("/api/ok", function () { return { ok: true }; });`,
		})
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })
		start := time.Now()
		rec := runtimeRequest(rt, http.MethodGet, "/api/bad-reason", "", "")
		if rec.Code != http.StatusInternalServerError {
			t.Fatalf("/api/bad-reason => %d %q", rec.Code, rec.Body.String())
		}
		if elapsed := time.Since(start); elapsed > 500*time.Millisecond {
			t.Fatalf("throwing rejection reason delayed response: %v", elapsed)
		}
		if got := decodeRuntimeJSON(t, rec); got["error"] != "接口处理失败" {
			t.Fatalf("/api/bad-reason body = %#v", got)
		}
		out := logBuf.String()
		if !strings.Contains(out, "route=/api/bad-reason") {
			t.Fatalf("throwing rejection reason log missing route:\n%s", out)
		}
		if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("/api/ok after bad reason => %d", rec.Code)
		}
	})

	t.Run("timer", func(t *testing.T) {
		var logBuf syncBuffer
		logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
		dir := writeRuntimeSite(t, map[string]string{
			"index.js": `
app.every(20, async function () {
  console.log("tick-bad-reason");
  throw {
    toString: function () { throw new Error("stringify-boom"); }
  };
});
app.get("/api/ok", function () { return { ok: true }; });`,
		})
		rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })
		waitFor(t, 800*time.Millisecond, func() bool {
			out := logBuf.String()
			return strings.Contains(out, "定时任务执行失败") && strings.Contains(out, "task=every(20ms)")
		})
		if out := logBuf.String(); strings.Contains(out, "定时任务执行超时") {
			t.Fatalf("throwing rejection reason misclassified as timeout:\n%s", out)
		}
		if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
			t.Fatalf("/api/ok after timer bad reason => %d", rec.Code)
		}
	})
}

func TestRuntimeAsyncResponseGetterError(t *testing.T) {
	var logBuf syncBuffer
	logger := slog.New(slog.NewTextHandler(&logBuf, &slog.HandlerOptions{Level: slog.LevelInfo}))
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
app.get("/api/getter", async function () {
  await Promise.resolve();
  var obj = {};
  Object.defineProperty(obj, "bad", {
    enumerable: true,
    get: function () { throw new Error("getter-boom"); }
  });
  return obj;
});
app.get("/api/ok", function () { return { ok: true }; });`,
	})
	rt := loadTestRuntime(t, dir, func(c *runtimeConfig) { c.Logger = logger })

	rec := runtimeRequest(rt, http.MethodGet, "/api/getter", "", "")
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("/api/getter => %d %q", rec.Code, rec.Body.String())
	}
	if got := decodeRuntimeJSON(t, rec); got["ok"] != false || got["error"] != "接口处理失败" {
		t.Fatalf("/api/getter body = %#v", got)
	}
	out := logBuf.String()
	for _, want := range []string{"route=/api/getter", "getter-boom"} {
		if !strings.Contains(out, want) {
			t.Fatalf("getter error log missing %q:\n%s", want, out)
		}
	}
	if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/ok after getter error => %d %q", rec.Code, rec.Body.String())
	}
}
