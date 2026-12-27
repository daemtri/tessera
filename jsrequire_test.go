package main

import (
	"io"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"testing"
)

func TestRequireRelativeModules(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var a = require("./lib/counter");
var b = require("./lib/counter.js");
var entry = require("./lib/entry");
var cycleA = require("./lib/cycleA");
var starts = 0;
starts++;
app.get("/api/state", function (ctx) {
  return {
    starts: starts,
    aStarts: a.starts(),
    same: a === b,
    aInc: a.inc(),
    entryValue: entry.value,
    entryInc: entry.count(),
    cycleBName: cycleA.bName,
    cycleSaw: cycleA.bSaw
  };
});`,
		"lib/counter.js": `
var starts = 0;
starts++;
var n = 0;
module.exports = {
  starts: function () { return starts; },
  inc: function () { n += 1; return n; }
};`,
		"lib/entry.js": `
exports.value = "entry";
var count = 0;
exports.count = function () { count += 1; return count; };`,
		"lib/cycleA.js": `
exports.name = "a";
var b = require("./cycleB");
exports.bName = b.name;
exports.bSaw = b.saw;`,
		"lib/cycleB.js": `
var a = require("./cycleA");
exports.name = "b";
exports.saw = { name: a.name };`,
	})
	rt := loadTestRuntime(t, dir)

	rec := runtimeRequest(rt, http.MethodGet, "/api/state", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /api/state => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["starts"] != float64(1) || got["aStarts"] != float64(1) || got["same"] != true {
		t.Fatalf("first request module state = %#v", got)
	}
	if got["aInc"] != float64(1) || got["entryValue"] != "entry" || got["entryInc"] != float64(1) {
		t.Fatalf("first request module counters = %#v", got)
	}
	if got["cycleBName"] != "b" {
		t.Fatalf("cycle result = %#v", got)
	}
	saw, ok := got["cycleSaw"].(map[string]any)
	if !ok || saw["name"] != "a" {
		t.Fatalf("cycle partial exports = %#v", got["cycleSaw"])
	}

	got = decodeRuntimeJSON(t, runtimeRequest(rt, http.MethodGet, "/api/state", "", ""))
	if got["starts"] != float64(1) || got["aStarts"] != float64(1) || got["same"] != true {
		t.Fatalf("second request top-level state = %#v", got)
	}
	if got["aInc"] != float64(2) || got["entryInc"] != float64(2) {
		t.Fatalf("second request should reuse module cache: %#v", got)
	}
}

func TestRequireRejectsEscapeAndBuiltins(t *testing.T) {
	base := t.TempDir()
	outside := filepath.Join(base, "outside.js")
	if err := os.WriteFile(outside, []byte("module.exports = { secret: true };"), 0o644); err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		name string
		js   string
	}{
		{"parent-escape", `require("../outside");`},
		{"absolute", `require("/etc/passwd");`},
		{"builtin-fs", `require("fs");`},
		{"builtin-process", `require("process");`},
		{"missing", `require("./nope");`},
		{"non-js-extension", `require("./bad.txt");`},
		{"global-process", `var p = process;`},
		{"global-fs", `var f = fs;`},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			site := filepath.Join(base, tc.name)
			writeRuntimeSiteAt(t, site, map[string]string{
				"index.js":  tc.js,
				"bad.txt":   "not a js module",
				"lib/ok.js": "module.exports = {};",
			})
			rt := newSiteRuntime(runtimeConfig{
				SiteID:  "testsite",
				SiteDir: site,
				Logger:  slog.New(slog.NewTextHandler(io.Discard, nil)),
			})
			t.Cleanup(rt.Stop)
			if err := rt.Load(); err == nil {
				t.Fatalf("%s: Load succeeded, want error", tc.name)
			}
		})
	}
}

func TestRequireOnlyDuringLoad(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `
var counter = require("./lib/counter");
app.get("/api/ok", function () { return { n: counter.inc() }; });
app.get("/api/bad", function () {
  var c = require("./lib/counter");
  return { n: c.inc() };
});`,
		"lib/counter.js": `var n = 0; module.exports = { inc: function () { n += 1; return n; } };`,
	})
	rt := loadTestRuntime(t, dir)
	if rec := runtimeRequest(rt, http.MethodGet, "/api/ok", "", ""); rec.Code != http.StatusOK {
		t.Fatalf("load-phase require route => %d %q", rec.Code, rec.Body.String())
	}
	rec := runtimeRequest(rt, http.MethodGet, "/api/bad", "", "")
	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("runtime require => %d, want 500 (body %q)", rec.Code, rec.Body.String())
	}
	if body := decodeRuntimeJSON(t, rec); body["ok"] != false || body["error"] != "接口处理失败" {
		t.Fatalf("runtime require error body = %#v", body)
	}
}
