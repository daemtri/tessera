package main

import (
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"testing"
)

func writeTempConfig(t *testing.T, content string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "config.toml")
	if err := os.WriteFile(path, []byte(content), 0o600); err != nil {
		t.Fatalf("write config: %v", err)
	}
	return path
}

func writeSiteMetaJSON(t *testing.T, root, dir string, meta SiteRuntimeMeta) {
	t.Helper()
	raw, err := json.MarshalIndent(meta, "", "  ")
	if err != nil {
		t.Fatalf("marshal site meta: %v", err)
	}
	writeRawSiteJSON(t, root, dir, string(raw))
}

func writeRawSiteJSON(t *testing.T, root, dir, raw string) {
	t.Helper()
	full := filepath.Join(root, dir)
	if err := os.MkdirAll(full, 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", dir, err)
	}
	if err := os.WriteFile(filepath.Join(full, "site.json"), []byte(raw), 0o644); err != nil {
		t.Fatalf("write site.json: %v", err)
	}
}

func TestLoadAppConfig(t *testing.T) {
	t.Run("valid", func(t *testing.T) {
		path := writeTempConfig(t, `
[sites]
root = "custom"

[acme]
email = "admin@example.com"
region = "cn-beijing"
directory = "https://acme.example/dir"

[alb]
listener_id = "lsn-test"
`)
		cfg, err := loadAppConfig(path)
		if err != nil {
			t.Fatalf("loadAppConfig: %v", err)
		}
		if cfg.Sites.Root != "custom" || cfg.SSL.Email != "admin@example.com" || cfg.SSL.Region != "cn-beijing" ||
			cfg.SSL.ACMEDirectory != "https://acme.example/dir" || cfg.SSL.ALBListenerID != "lsn-test" {
			t.Fatalf("config = %#v", cfg)
		}
		sslCfg, err := loadConfigFile(path)
		if err != nil || sslCfg != cfg.SSL {
			t.Fatalf("loadConfigFile = %#v, %v; want %#v", sslCfg, err, cfg.SSL)
		}
	})

	t.Run("defaults", func(t *testing.T) {
		path := writeTempConfig(t, "[sites]\nroot = \"  \"\n")
		cfg, err := loadAppConfig(path)
		if err != nil {
			t.Fatalf("loadAppConfig defaults: %v", err)
		}
		if cfg.Sites.Root != "sites" || cfg.SSL.Region != "cn-hangzhou" {
			t.Fatalf("defaults = %#v", cfg)
		}
	})

	t.Run("certificates-rejected", func(t *testing.T) {
		path := writeTempConfig(t, `
[acme]
region = "cn-hangzhou"

[[certificates]]
name = "website"
domains = ["guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
`)
		_, err := loadAppConfig(path)
		if err == nil {
			t.Fatal("expected error for config.toml [[certificates]]")
		}
		if !strings.Contains(err.Error(), "site.toml") || !strings.Contains(err.Error(), "site.domains") || !strings.Contains(err.Error(), "site.certificates") {
			t.Fatalf("migration error = %v", err)
		}
	})

	t.Run("unknown-fields", func(t *testing.T) {
		cases := []string{
			"[acme]\nemial = \"admin@example.com\"\n",
			"[alb]\nlistenerId = \"lsn-test\"\n",
			"[sites]\nroot = \"sites\"\nunknown = true\n",
			"top_level = true\n",
			"not toml = [",
		}
		for _, content := range cases {
			path := writeTempConfig(t, content)
			if _, err := loadAppConfig(path); err == nil {
				t.Fatalf("expected error for %q", content)
			}
		}
	})
}

func TestLoadSiteCertTargets(t *testing.T) {
	root := t.TempDir()
	writeSiteMetaJSON(t, root, "site-a", SiteRuntimeMeta{
		ID: "sitea",
		Certificates: []SiteCertificateMeta{{
			Name:       "website",
			Zone:       "example.com",
			Domains:    []string{"example.com", "www.example.com", "*.example.com"},
			ALBDefault: true,
		}},
	})
	writeSiteMetaJSON(t, root, "site-b", SiteRuntimeMeta{
		ID: "siteb",
		Certificates: []SiteCertificateMeta{{
			Name:    "api",
			Zone:    "example.com",
			Domains: []string{"api.example.com"},
		}},
	})
	writeSiteMetaJSON(t, root, "plain", SiteRuntimeMeta{ID: "plain"})

	targets, err := loadSiteCertTargets(root, "lsn-test")
	if err != nil {
		t.Fatalf("loadSiteCertTargets: %v", err)
	}
	want := []SSLCertTarget{
		{
			SiteID:  "sitea",
			Name:    "website",
			Domains: []string{"example.com", "www.example.com", "*.example.com"},
			DNSZone: "example.com",
			Default: true,
		},
		{
			SiteID:  "siteb",
			Name:    "api",
			Domains: []string{"api.example.com"},
			DNSZone: "example.com",
		},
	}
	if !reflect.DeepEqual(targets, want) {
		t.Fatalf("targets = %#v, want %#v", targets, want)
	}

	// No listener allows no default (or exactly one default).
	noDefaultRoot := t.TempDir()
	writeSiteMetaJSON(t, noDefaultRoot, "api", SiteRuntimeMeta{
		ID: "siteapi",
		Certificates: []SiteCertificateMeta{{
			Name:    "api",
			Zone:    "example.com",
			Domains: []string{"api.example.com"},
		}},
	})
	targets, err = loadSiteCertTargets(noDefaultRoot, "")
	if err != nil || len(targets) != 1 || targets[0].SiteID != "siteapi" || targets[0].Name != "api" {
		t.Fatalf("targets no listener = %#v, %v", targets, err)
	}

	// Listener with no certificate targets stays disabled without error.
	if targets, err := loadSiteCertTargets(t.TempDir(), "lsn-test"); err != nil || len(targets) != 0 {
		t.Fatalf("no targets = %#v, %v; want empty, nil", targets, err)
	}
}

func TestLoadSiteCertTargetsInvalid(t *testing.T) {
	oneTarget := func(siteID, certName, zone string, domains []string, albDefault bool) SiteRuntimeMeta {
		return SiteRuntimeMeta{
			ID: siteID,
			Certificates: []SiteCertificateMeta{{
				Name:       certName,
				Zone:       zone,
				Domains:    domains,
				ALBDefault: albDefault,
			}},
		}
	}
	manyDomains := make([]string, 0, 101)
	for i := 0; i < 101; i++ {
		manyDomains = append(manyDomains, "d"+strconv.Itoa(i)+".example.com")
	}
	cases := []struct {
		name     string
		listener string
		setup    func(t *testing.T, root string)
	}{
		{
			name:     "listener-no-default",
			listener: "lsn-test",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "website", "example.com", []string{"example.com"}, false))
			},
		},
		{
			name:     "two-defaults-with-listener",
			listener: "lsn-test",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, true))
				writeSiteMetaJSON(t, root, "b", oneTarget("siteb", "b", "example.com", []string{"b.example.com"}, true))
			},
		},
		{
			name: "two-defaults-without-listener",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, true))
				writeSiteMetaJSON(t, root, "b", oneTarget("siteb", "b", "example.com", []string{"b.example.com"}, true))
			},
		},
		{
			name: "duplicate-domain-across-sites",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"example.com"}, false))
				writeSiteMetaJSON(t, root, "b", oneTarget("siteb", "b", "example.com", []string{"example.com"}, false))
			},
		},
		{
			name: "duplicate-domain-within-cert",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"example.com", "example.com"}, false))
			},
		},
		{
			name: "duplicate-site-id",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("dup", "a", "example.com", []string{"a.example.com"}, false))
				writeSiteMetaJSON(t, root, "b", oneTarget("dup", "b", "example.com", []string{"b.example.com"}, false))
			},
		},
		{
			name: "invalid-site-id",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("Bad ID", "a", "example.com", []string{"a.example.com"}, false))
			},
		},
		{
			name: "invalid-cert-name",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "Bad", "example.com", []string{"a.example.com"}, false))
			},
		},
		{
			name: "duplicate-cert-name-within-site",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", SiteRuntimeMeta{
					ID: "sitea",
					Certificates: []SiteCertificateMeta{
						{Name: "api", Zone: "example.com", Domains: []string{"api.example.com"}},
						{Name: "api", Zone: "example.com", Domains: []string{"admin.example.com"}},
					},
				})
			},
		},
		{
			name: "empty-domains",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", nil, false))
			},
		},
		{
			name: "too-many-domains",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", manyDomains, false))
			},
		},
		{
			name: "outside-zone",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"other.com"}, false))
			},
		},
		{
			name: "wildcard-zone",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "*.example.com", []string{"a.example.com"}, false))
			},
		},
		{
			name: "invalid-domain",
			setup: func(t *testing.T, root string) {
				writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"https://example.com"}, false))
			},
		},
		{
			name: "malformed-site-json",
			setup: func(t *testing.T, root string) {
				writeRawSiteJSON(t, root, "a", "{bad")
			},
		},
		{
			name: "missing-site-json",
			setup: func(t *testing.T, root string) {
				if err := os.MkdirAll(filepath.Join(root, "empty"), 0o755); err != nil {
					t.Fatal(err)
				}
			},
		},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			tc.setup(t, root)
			if _, err := loadSiteCertTargets(root, tc.listener); err == nil {
				t.Fatalf("expected error for %s", tc.name)
			}
		})
	}
}

func TestResolveSSLConfig(t *testing.T) {
	t.Run("explicit-config-and-site-target", func(t *testing.T) {
		cfgPath := writeTempConfig(t, `
[sites]
root = "sites"

[acme]
email = "admin@example.com"
region = "cn-beijing"

[alb]
listener_id = "lsn-test"
`)
		root := t.TempDir()
		writeSiteMetaJSON(t, root, "sitea", SiteRuntimeMeta{
			ID: "sitea",
			Certificates: []SiteCertificateMeta{{
				Name:       "website",
				Zone:       "example.com",
				Domains:    []string{"example.com", "*.example.com"},
				ALBDefault: true,
			}},
		})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExplicitConfigPath: cfgPath,
			SitesRoot:          root,
			DataDir:            "/data",
			Version:            "1.8.0",
		})
		if err != nil {
			t.Fatalf("resolveSSLConfig: %v", err)
		}
		if cfg.Email != "admin@example.com" || cfg.Region != "cn-beijing" || cfg.ALBListenerID != "lsn-test" ||
			cfg.DataDir != "/data" || cfg.Version != "1.8.0" || len(cfg.Certificates) != 1 {
			t.Fatalf("cfg = %#v", cfg)
		}
		if cfg.Certificates[0].SiteID != "sitea" || cfg.Certificates[0].Name != "website" || !cfg.Certificates[0].Default {
			t.Fatalf("target = %#v", cfg.Certificates[0])
		}
	})

	t.Run("auto-discovered-config-relative-sites-root", func(t *testing.T) {
		exeDir := t.TempDir()
		if err := os.WriteFile(filepath.Join(exeDir, "config.toml"), []byte("[sites]\nroot = \"custom\"\n[alb]\nlistener_id = \"lsn-test\"\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		siteRoot := filepath.Join(exeDir, "custom")
		writeSiteMetaJSON(t, siteRoot, "sitea", SiteRuntimeMeta{
			ID: "sitea",
			Certificates: []SiteCertificateMeta{{
				Name:       "website",
				Zone:       "example.com",
				Domains:    []string{"example.com"},
				ALBDefault: true,
			}},
		})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExecutablePath: filepath.Join(exeDir, "xinfu-site"),
			DataDir:        "/data",
			Version:        "1.8.0",
		})
		if err != nil || len(cfg.Certificates) != 1 || cfg.ALBListenerID != "lsn-test" {
			t.Fatalf("cfg = %#v, err = %v", cfg, err)
		}
	})

	t.Run("app-level-flags-without-config", func(t *testing.T) {
		root := t.TempDir()
		writeSiteMetaJSON(t, root, "sitea", SiteRuntimeMeta{
			ID: "sitea",
			Certificates: []SiteCertificateMeta{{
				Name:       "website",
				Zone:       "example.com",
				Domains:    []string{"example.com"},
				ALBDefault: true,
			}},
		})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExecutablePath: filepath.Join(t.TempDir(), "xinfu-site"),
			SitesRoot:      root,
			Email:          "ops@example.com",
			ListenerID:     "lsn-flags",
			ACMEDirectory:  "https://acme.example/dir",
			DataDir:        "/data",
			Version:        "1.8.0",
		})
		if err != nil {
			t.Fatalf("resolveSSLConfig flags: %v", err)
		}
		if cfg.Email != "ops@example.com" || cfg.Region != "cn-hangzhou" || cfg.ALBListenerID != "lsn-flags" ||
			cfg.ACMEDirectory != "https://acme.example/dir" || len(cfg.Certificates) != 1 {
			t.Fatalf("cfg = %#v", cfg)
		}
	})

	t.Run("invalid-site-metadata-errors", func(t *testing.T) {
		root := t.TempDir()
		writeRawSiteJSON(t, root, "bad", "{bad")
		_, err := resolveSSLConfig(SSLStartupOptions{
			ExecutablePath: filepath.Join(t.TempDir(), "xinfu-site"),
			SitesRoot:      root,
			DataDir:        "/data",
			Version:        "1.8.0",
		})
		if err == nil {
			t.Fatal("expected error for invalid site metadata")
		}
	})

	t.Run("no-certificates-disabled", func(t *testing.T) {
		root := t.TempDir()
		writeSiteMetaJSON(t, root, "plain", SiteRuntimeMeta{ID: "plain"})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExecutablePath: filepath.Join(t.TempDir(), "xinfu-site"),
			SitesRoot:      root,
			ListenerID:     "lsn-test",
			DataDir:        "/data",
			Version:        "1.8.0",
		})
		if err != nil || !reflect.DeepEqual(cfg, SSLConfig{}) {
			t.Fatalf("cfg = %#v, err = %v; want zero, nil", cfg, err)
		}
	})

	t.Run("missing-explicit-config-errors", func(t *testing.T) {
		if _, err := resolveSSLConfig(SSLStartupOptions{
			ExplicitConfigPath: filepath.Join(t.TempDir(), "missing.toml"),
			SitesRoot:          t.TempDir(),
		}); err == nil {
			t.Fatal("expected error for missing explicit config path")
		}
	})

	t.Run("invalid-config-errors", func(t *testing.T) {
		cfgPath := writeTempConfig(t, "[acme]\nunknown_field = true\n")
		if _, err := resolveSSLConfig(SSLStartupOptions{
			ExplicitConfigPath: cfgPath,
			SitesRoot:          t.TempDir(),
		}); err == nil {
			t.Fatal("expected error for invalid config file")
		}
	})
}

func TestNormalizeCertDomain(t *testing.T) {
	valid := map[string]string{
		" API.GuiZhouXinFu.com. ": "api.guizhouxinfu.com",
		"*.guizhouxinfu.com":      "*.guizhouxinfu.com",
		"*.GUIZHOUXINFU.COM.":     "*.guizhouxinfu.com",
		"www.guizhouxinfu.com":    "www.guizhouxinfu.com",
	}
	for raw, want := range valid {
		got, err := normalizeCertDomain(raw)
		if err != nil || got != want {
			t.Fatalf("normalizeCertDomain(%q) = %q, %v; want %q", raw, got, err, want)
		}
	}
	invalid := []string{"1.2.3.4", "*.com", "a.*.com", "https://guizhouxinfu.com", "*", "", "localhost", "a..b.com", "-bad.com"}
	for _, raw := range invalid {
		if got, err := normalizeCertDomain(raw); err == nil {
			t.Fatalf("normalizeCertDomain(%q) = %q, want error", raw, got)
		}
	}
}

func TestFindConfigFile(t *testing.T) {
	dir := t.TempDir()
	explicit := filepath.Join(dir, "explicit.toml")
	if err := os.WriteFile(explicit, []byte("[sites]\nroot = \"explicit\"\n"), 0o600); err != nil {
		t.Fatalf("write explicit: %v", err)
	}
	got, isExplicit, found, err := findConfigFile(explicit, "")
	if err != nil || !isExplicit || !found || got != explicit {
		t.Fatalf("explicit => %q explicit=%v found=%v err=%v", got, isExplicit, found, err)
	}

	if _, _, _, err := findConfigFile(filepath.Join(dir, "missing.toml"), ""); err == nil {
		t.Fatal("expected error for missing explicit config")
	}
	if _, _, _, err := findConfigFile(dir, ""); err == nil {
		t.Fatal("expected error when explicit config path is a directory")
	}

	exeDir := t.TempDir()
	if _, isExplicit, found, err := findConfigFile("", filepath.Join(exeDir, "xinfu-site")); err != nil || isExplicit || found {
		t.Fatalf("no config => explicit=%v found=%v err=%v", isExplicit, found, err)
	}
	autoPath := filepath.Join(exeDir, "config.toml")
	if err := os.WriteFile(autoPath, []byte("[sites]\nroot = \"auto\"\n"), 0o600); err != nil {
		t.Fatalf("write auto config: %v", err)
	}
	got, isExplicit, found, err = findConfigFile("", filepath.Join(exeDir, "xinfu-site"))
	if err != nil || isExplicit || !found || got != autoPath {
		t.Fatalf("auto => %q explicit=%v found=%v err=%v", got, isExplicit, found, err)
	}
}

func TestResolveSitesRoot(t *testing.T) {
	t.Run("override-wins", func(t *testing.T) {
		overrideDir := t.TempDir()
		got, err := resolveSitesRoot(filepath.Join(t.TempDir(), "missing.toml"), "", overrideDir)
		if err != nil {
			t.Fatalf("resolveSitesRoot override: %v", err)
		}
		want, _ := filepath.Abs(filepath.Clean(overrideDir))
		if got != want {
			t.Fatalf("override root = %q, want %q", got, want)
		}
	})

	t.Run("explicit-config-relative-root", func(t *testing.T) {
		dir := t.TempDir()
		cfgDir := filepath.Join(dir, "cfg")
		if err := os.MkdirAll(cfgDir, 0o755); err != nil {
			t.Fatal(err)
		}
		cfgPath := filepath.Join(cfgDir, "config.toml")
		if err := os.WriteFile(cfgPath, []byte("[sites]\nroot = \"custom/sites\"\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		got, err := resolveSitesRoot(cfgPath, "", "")
		if err != nil {
			t.Fatalf("resolveSitesRoot config: %v", err)
		}
		want := filepath.Join(cfgDir, "custom", "sites")
		if got != want {
			t.Fatalf("config root = %q, want %q", got, want)
		}
	})

	t.Run("exe-config-root", func(t *testing.T) {
		exeDir := t.TempDir()
		if err := os.WriteFile(filepath.Join(exeDir, "config.toml"), []byte("[sites]\nroot = \"www\"\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		got, err := resolveSitesRoot("", filepath.Join(exeDir, "xinfu-site"), "")
		if err != nil {
			t.Fatalf("resolveSitesRoot exe config: %v", err)
		}
		if want := filepath.Join(exeDir, "www"); got != want {
			t.Fatalf("exe config root = %q, want %q", got, want)
		}
	})

	t.Run("no-config-defaults", func(t *testing.T) {
		exeDir := t.TempDir()
		got, err := resolveSitesRoot("", filepath.Join(exeDir, "xinfu-site"), "")
		if err != nil {
			t.Fatalf("resolveSitesRoot default: %v", err)
		}
		if want := filepath.Join(exeDir, "sites"); got != want {
			t.Fatalf("default root = %q, want %q", got, want)
		}
		got, err = resolveSitesRoot("", "", "")
		if err != nil || got != "sites" {
			t.Fatalf("root without exe = %q, %v; want sites", got, err)
		}
	})

	t.Run("explicit-config-missing", func(t *testing.T) {
		if _, err := resolveSitesRoot(filepath.Join(t.TempDir(), "missing.toml"), "", ""); err == nil {
			t.Fatal("expected error for missing explicit config")
		}
	})

	t.Run("invalid-config", func(t *testing.T) {
		path := writeTempConfig(t, "not toml = [")
		if _, err := resolveSitesRoot(path, "", ""); err == nil {
			t.Fatal("expected error for invalid config")
		}
	})
}
