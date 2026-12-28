package main

import (
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"
)

func TestGenerateSiteRuntimeSettingsAndTimeout(t *testing.T) {
	siteTOML := `
[site]
id = "testsite"
base_url = "https://test.example.com"
runtime_timeout = "75ms"

[[site.domains]]
host = "test.example.com"

[site.settings]
apiBase = "https://api.example.com"
enabled = true
list = ["a", "b"]
nested = { timeoutMs = 3000 }
`
	dir := t.TempDir()
	files := map[string]string{"site.toml": siteTOML}
	for k, v := range validTestSiteFiles {
		files[k] = v
	}
	writeFiles(t, dir, files)
	outDir := filepath.Join(t.TempDir(), "out")
	if err := generateSite(dir, outDir); err != nil {
		t.Fatalf("generateSite: %v", err)
	}
	var meta SiteRuntimeMeta
	if err := json.Unmarshal([]byte(readFile(t, filepath.Join(outDir, "site.json"))), &meta); err != nil {
		t.Fatalf("parse site.json: %v", err)
	}
	if meta.RuntimeTimeoutMs != 75 {
		t.Fatalf("runtime_timeout_ms = %d, want 75", meta.RuntimeTimeoutMs)
	}
	wantSettings := map[string]any{
		"apiBase": "https://api.example.com",
		"enabled": true,
		"list":    []any{"a", "b"},
		"nested":  map[string]any{"timeoutMs": float64(3000)},
	}
	if !reflect.DeepEqual(meta.Settings, wantSettings) {
		t.Fatalf("settings = %#v, want %#v", meta.Settings, wantSettings)
	}
}

func TestServerRegistryRebuildsOnSettingsAndTimeoutChange(t *testing.T) {
	root := t.TempDir()
	script := `
app.get("/settings", function () { return { v: app.settings.v }; });
app.get("/hang", function () { while (true) {} });
`
	meta := SiteRuntimeMeta{
		ID:       "site-a",
		Hosts:    []string{"a.com"},
		Settings: map[string]any{"v": "one"},
	}
	writeSite(t, root, "site-a", meta, map[string]string{"index.js": script})
	srv := newTestServer(t, root)
	h := srv.Handler()
	rec := doRequest(h, http.MethodGet, "a.com", "/settings", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"v":"one"`) {
		t.Fatalf("initial settings => %d %q", rec.Code, rec.Body.String())
	}
	oldRT := srv.registry.sites["site-a"].rt
	if oldRT == nil {
		t.Fatal("missing runtime")
	}
	// Unchanged meta keeps runtime.
	srv.registry.mu.Lock()
	srv.registry.lastScan = time.Time{}
	srv.registry.mu.Unlock()
	_ = doRequest(h, http.MethodGet, "unknown.local", "/", nil)
	if got := srv.registry.sites["site-a"].rt; got != oldRT {
		t.Fatal("unchanged settings/timeout should keep runtime")
	}
	meta.Settings = map[string]any{"v": "two"}
	meta.RuntimeTimeoutMs = 50
	writeSite(t, root, "site-a", meta, map[string]string{"index.js": script})
	srv.registry.mu.Lock()
	srv.registry.lastScan = time.Time{}
	srv.registry.mu.Unlock()
	_ = doRequest(h, http.MethodGet, "unknown.local", "/", nil)
	newRT := srv.registry.sites["site-a"].rt
	if newRT == nil || newRT == oldRT {
		t.Fatal("changed settings/timeout should recreate runtime")
	}
	rec = doRequest(h, http.MethodGet, "a.com", "/settings", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"v":"two"`) {
		t.Fatalf("reloaded settings => %d %q", rec.Code, rec.Body.String())
	}
	start := time.Now()
	rec = doRequest(h, http.MethodGet, "a.com", "/hang", nil)
	if rec.Code != http.StatusGatewayTimeout || time.Since(start) > time.Second {
		t.Fatalf("reloaded timeout => %d elapsed=%v", rec.Code, time.Since(start))
	}
}

func TestServerRegistryKeepsOldRuntimeOnReloadFailure(t *testing.T) {
	root := t.TempDir()
	goodScript := `app.get("/api/settings", function () { return { v: app.settings.v }; });`
	meta := SiteRuntimeMeta{
		ID:       "site-a",
		Hosts:    []string{"a.com"},
		Settings: map[string]any{"v": "one"},
	}
	writeSite(t, root, "site-a", meta, map[string]string{"index.js": goodScript})
	srv := newTestServer(t, root)
	h := srv.Handler()
	rec := doRequest(h, http.MethodGet, "a.com", "/api/settings", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"v":"one"`) {
		t.Fatalf("initial settings => %d %q", rec.Code, rec.Body.String())
	}
	oldRT := srv.registry.sites["site-a"].rt
	triggerRescan := func() {
		srv.registry.mu.Lock()
		srv.registry.lastScan = time.Time{}
		srv.registry.mu.Unlock()
		_ = doRequest(h, http.MethodGet, "unknown.local", "/", nil)
	}
	// Config change triggers rebuild, but invalid proxy config fails; keep old runtime/settings.
	meta.Settings = map[string]any{"v": "two"}
	writeSite(t, root, "site-a", meta, map[string]string{
		"index.js": `app.proxy("/api", { upstreams: [function () {}] });`,
	})
	triggerRescan()
	if got := srv.registry.sites["site-a"].rt; got != oldRT {
		t.Fatal("failed rebuild replaced old runtime")
	}
	rec = doRequest(h, http.MethodGet, "a.com", "/api/settings", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"v":"one"`) {
		t.Fatalf("failed rebuild lost old settings => %d %q", rec.Code, rec.Body.String())
	}
	// Transient malformed site.json should preserve old runtime instead of dropping site.
	if err := os.WriteFile(filepath.Join(root, "site-a", "site.json"), []byte("{broken"), 0o644); err != nil {
		t.Fatal(err)
	}
	triggerRescan()
	if got := srv.registry.sites["site-a"].rt; got != oldRT {
		t.Fatal("malformed site.json dropped old runtime")
	}
	rec = doRequest(h, http.MethodGet, "a.com", "/api/settings", nil)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"v":"one"`) {
		t.Fatalf("malformed site.json lost old service => %d %q", rec.Code, rec.Body.String())
	}
}

func TestGenerateSiteRuntimeTimeoutInvalid(t *testing.T) {
	for _, value := range []string{"5ms", "11m", "abc", "-1s", "0s"} {
		siteTOML := "[site]\nid = \"testsite\"\nbase_url = \"https://test.example.com\"\nruntime_timeout = \"" + value + "\"\n\n[[site.domains]]\nhost = \"test.example.com\"\n"
		dir := t.TempDir()
		files := map[string]string{"site.toml": siteTOML}
		for k, v := range validTestSiteFiles {
			files[k] = v
		}
		writeFiles(t, dir, files)
		if err := generateSite(dir, filepath.Join(t.TempDir(), "out")); err == nil {
			t.Fatalf("expected error for runtime_timeout %q", value)
		}
	}
}

func TestRuntimeSettingsFrozenAndTimeoutOverride(t *testing.T) {
	metaRaw, _ := json.Marshal(SiteRuntimeMeta{
		ID:               "testsite",
		Hosts:            []string{"test.local"},
		BaseURL:          "https://test.example.com",
		AssetVersion:     "v1",
		RuntimeTimeoutMs: 60,
		Settings: map[string]any{
			"apiBase": "https://api.example.com",
			"nested":  map[string]any{"n": 1},
			"list":    []any{"a", "b"},
		},
	})
	script := `
app.get("/settings", function () {
  var before = app.settings.apiBase + "|" + app.settings.nested.n + "|" + app.settings.list.join(",");
  try { app.settings.apiBase = "changed"; } catch (e) {}
  try { app.settings.nested.n = 99; } catch (e) {}
  try { app.settings.list[0] = "z"; } catch (e) {}
  try { app.settings = { apiBase: "replaced" }; } catch (e) {}
  var strictAssign = false;
  try { (function () { "use strict"; app.settings = {}; })(); } catch (e) { strictAssign = true; }
  var desc = Object.getOwnPropertyDescriptor(app, "settings");
  return {
    before: before,
    after: app.settings.apiBase + "|" + app.settings.nested.n + "|" + app.settings.list.join(","),
    frozen: Object.isFrozen(app.settings) && Object.isFrozen(app.settings.nested) && Object.isFrozen(app.settings.list),
    settingsWritable: desc ? desc.writable : true,
    strictAssign: strictAssign
  };
});
app.get("/hang", function () { while (true) {} });
`
	rt := loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js":  script,
		"site.json": string(metaRaw),
	}))
	rec := runtimeRequest(rt, http.MethodGet, "/settings", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("settings => %d %q", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["before"] != "https://api.example.com|1|a,b" || got["after"] != got["before"] || got["frozen"] != true || got["settingsWritable"] != false || got["strictAssign"] != true {
		t.Fatalf("settings response = %#v", got)
	}
	start := time.Now()
	rec = runtimeRequest(rt, http.MethodGet, "/hang", "", "")
	elapsed := time.Since(start)
	if rec.Code != http.StatusGatewayTimeout {
		t.Fatalf("hang => %d %q", rec.Code, rec.Body.String())
	}
	if elapsed > time.Second {
		t.Fatalf("runtime_timeout override not applied, elapsed %v", elapsed)
	}
}
