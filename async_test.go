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
	// The host must ignore the timed-out operation's settlement and keep the loop healthy;
	// the timed-out request has already received 504 and must not be affected by the late release.
	if rec := runtimeRequest(rt, http.MethodGet, "/api/state", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("/api/state => %d %q", rec.Code, rec.Body.String())
	}

	rec := runtimeRequest(rt, http.MethodGet, "/api/spin", "", "")
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("/api/spin => %d, want 504", rec.Code)
	}
	rec = runtimeRequest(rt, http.MethodGet, "/api/ok", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("/api/ok after timeouts => %d %q", rec.Code, rec.Body.String())
	}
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
