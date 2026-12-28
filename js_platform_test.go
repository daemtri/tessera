package main

import (
	"encoding/json"
	"net/http"
	"path/filepath"
	"reflect"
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
  return {
    before: before,
    after: app.settings.apiBase + "|" + app.settings.nested.n + "|" + app.settings.list.join(","),
    frozen: Object.isFrozen(app.settings) && Object.isFrozen(app.settings.nested) && Object.isFrozen(app.settings.list)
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
	if got["before"] != "https://api.example.com|1|a,b" || got["after"] != got["before"] || got["frozen"] != true {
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
