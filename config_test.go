package main

import (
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

func TestLoadConfigFileWildcard(t *testing.T) {
	path := writeTempConfig(t, `
[acme]
email = "admin@example.com"
region = "cn-hangzhou"
directory = ""

[alb]
listener_id = "lsn-test"

[[certificates]]
name = "wildcard"
domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
`)
	cfg, err := loadConfigFile(path)
	if err != nil {
		t.Fatalf("loadConfigFile: %v", err)
	}
	if cfg.Email != "admin@example.com" || cfg.Region != "cn-hangzhou" || cfg.ACMEDirectory != "" || cfg.ALBListenerID != "lsn-test" {
		t.Fatalf("global config = %#v", cfg)
	}
	wantTargets := []SSLCertTarget{{
		Name:    "wildcard",
		Domains: []string{"guizhouxinfu.com", "*.guizhouxinfu.com"},
		DNSZone: "guizhouxinfu.com",
		Default: true,
	}}
	if !reflect.DeepEqual(cfg.Certificates, wantTargets) {
		t.Fatalf("certificates = %#v, want %#v", cfg.Certificates, wantTargets)
	}
}

func TestLoadConfigFileSharedAndSeparate(t *testing.T) {
	t.Run("shared-and-default-region", func(t *testing.T) {
		path := writeTempConfig(t, `
[alb]
listener_id = "lsn-test"

[[certificates]]
name = "shared"
domains = ["guizhouxinfu.com", "www.guizhouxinfu.com", "api.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
`)
		cfg, err := loadConfigFile(path)
		if err != nil {
			t.Fatalf("loadConfigFile: %v", err)
		}
		if cfg.Region != "cn-hangzhou" {
			t.Fatalf("region = %q, want cn-hangzhou", cfg.Region)
		}
		if len(cfg.Certificates) != 1 || len(cfg.Certificates[0].Domains) != 3 {
			t.Fatalf("certificates = %#v", cfg.Certificates)
		}
	})
	t.Run("separate", func(t *testing.T) {
		path := writeTempConfig(t, `
[alb]
listener_id = "lsn-test"

[[certificates]]
name = "website"
domains = ["guizhouxinfu.com", "www.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true

[[certificates]]
name = "api"
domains = ["api.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = false
`)
		cfg, err := loadConfigFile(path)
		if err != nil {
			t.Fatalf("loadConfigFile: %v", err)
		}
		if len(cfg.Certificates) != 2 {
			t.Fatalf("certificates = %#v", cfg.Certificates)
		}
		if !cfg.Certificates[0].Default || cfg.Certificates[1].Default || cfg.Certificates[1].Name != "api" {
			t.Fatalf("certificates = %#v", cfg.Certificates)
		}
	})
	t.Run("no-listener-no-default-required", func(t *testing.T) {
		path := writeTempConfig(t, `
[[certificates]]
name = "api"
domains = ["api.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = false
`)
		cfg, err := loadConfigFile(path)
		if err != nil {
			t.Fatalf("loadConfigFile: %v", err)
		}
		if cfg.ALBListenerID != "" || cfg.Certificates[0].Default {
			t.Fatalf("config = %#v", cfg)
		}
	})
}

func TestLoadConfigFileInvalid(t *testing.T) {
	manyDomains := make([]string, 0, 101)
	for i := 0; i < 101; i++ {
		manyDomains = append(manyDomains, `"d`+strconv.Itoa(i)+`.guizhouxinfu.com"`)
	}
	longDomain := strings.Repeat("a", 63) + "." + strings.Repeat("b", 63) + "." + strings.Repeat("c", 63) + "." + strings.Repeat("d", 60) + ".guizhouxinfu.com"

	cases := []struct {
		name    string
		content string
	}{
		{"syntax", `not toml = [`},
		{"missing-name", "[[certificates]]\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"missing-domains", "[[certificates]]\nname = \"x\"\nzone = \"guizhouxinfu.com\"\n"},
		{"missing-zone", "[[certificates]]\nname = \"x\"\ndomains = [\"guizhouxinfu.com\"]\n"},
		{"duplicate-name", "[[certificates]]\nname = \"dup\"\ndomains = [\"a.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n[[certificates]]\nname = \"dup\"\ndomains = [\"b.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"duplicate-domain", "[[certificates]]\nname = \"a\"\ndomains = [\"guizhouxinfu.com\", \"api.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n[[certificates]]\nname = \"b\"\ndomains = [\"api.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"empty-domains", "[[certificates]]\nname = \"x\"\ndomains = []\nzone = \"guizhouxinfu.com\"\n"},
		{"too-many-domains", "[[certificates]]\nname = \"x\"\ndomains = [" + strings.Join(manyDomains, ", ") + "]\nzone = \"guizhouxinfu.com\"\n"},
		{"invalid-name-space", "[[certificates]]\nname = \"bad name\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"invalid-name-dot", "[[certificates]]\nname = \"bad.name\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"invalid-name-long", "[[certificates]]\nname = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"wildcard-double", "[[certificates]]\nname = \"x\"\ndomains = [\"*.*.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"wildcard-middle", "[[certificates]]\nname = \"x\"\ndomains = [\"api.*.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"wildcard-alone", "[[certificates]]\nname = \"x\"\ndomains = [\"*\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"outside-zone", "[[certificates]]\nname = \"x\"\ndomains = [\"example.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"ip-domain", "[[certificates]]\nname = \"x\"\ndomains = [\"1.2.3.4\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"too-long-domain", "[[certificates]]\nname = \"x\"\ndomains = [\"" + longDomain + "\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"listener-no-default", "[alb]\nlistener_id = \"lsn-test\"\n[[certificates]]\nname = \"x\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\ndefault = false\n"},
		{"listener-two-defaults", "[alb]\nlistener_id = \"lsn-test\"\n[[certificates]]\nname = \"a\"\ndomains = [\"a.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\ndefault = true\n[[certificates]]\nname = \"b\"\ndomains = [\"b.guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\ndefault = true\n"},
		{"unknown-acme-key", "[acme]\nemial = \"admin@example.com\"\n[[certificates]]\nname = \"x\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\n"},
		{"unknown-alb-key", "[alb]\nlistenerId = \"lsn-test\"\n[[certificates]]\nname = \"x\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\ndefault = true\n"},
		{"unknown-cert-key", "[[certificates]]\nname = \"x\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\ndefautl = true\n"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			path := writeTempConfig(t, tc.content)
			if _, err := loadConfigFile(path); err == nil {
				t.Fatalf("expected error for %s", tc.name)
			}
		})
	}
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

func TestLegacyConfig(t *testing.T) {
	cfg, err := legacyConfig("guizhouxinfu.com", "", "lsn-test", "", "")
	if err != nil {
		t.Fatalf("legacyConfig: %v", err)
	}
	if cfg.Region != "cn-hangzhou" || cfg.ALBListenerID != "lsn-test" || len(cfg.Certificates) != 1 {
		t.Fatalf("legacy config = %#v", cfg)
	}
	want := SSLCertTarget{
		Name:    "default",
		Domains: []string{"guizhouxinfu.com", "www.guizhouxinfu.com"},
		DNSZone: "guizhouxinfu.com",
		Default: true,
	}
	if !reflect.DeepEqual(cfg.Certificates[0], want) {
		t.Fatalf("legacy target = %#v, want %#v", cfg.Certificates[0], want)
	}
	if _, err := legacyConfig("https://guizhouxinfu.com", "", "", "", ""); err == nil {
		t.Fatal("expected error for invalid legacy domain")
	}
}

const wildcardConfigTOML = `
[alb]
listener_id = "lsn-test"

[[certificates]]
name = "wildcard"
domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
`

func TestResolveSSLConfigConfigWinsOverLegacy(t *testing.T) {
	exeDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(exeDir, "config.toml"), []byte(wildcardConfigTOML), 0o600); err != nil {
		t.Fatalf("write config: %v", err)
	}
	cfg, source, err := resolveSSLConfig(SSLStartupOptions{
		ExecutablePath: filepath.Join(exeDir, "xinfu-site"),
		LegacyDomain:   "guizhouxinfu.com",
		DataDir:        "/data",
		Version:        "1.2.3",
	})
	if err != nil {
		t.Fatalf("resolveSSLConfig: %v", err)
	}
	if source != "config" {
		t.Fatalf("source = %q, want config", source)
	}
	if len(cfg.Certificates) != 1 || cfg.Certificates[0].Name != "wildcard" || !reflect.DeepEqual(cfg.Certificates[0].Domains, []string{"guizhouxinfu.com", "*.guizhouxinfu.com"}) {
		t.Fatalf("certificates = %#v", cfg.Certificates)
	}
	if cfg.ALBListenerID != "lsn-test" || cfg.DataDir != "/data" || cfg.Version != "1.2.3" {
		t.Fatalf("cfg = %#v", cfg)
	}
}

func TestResolveSSLConfigExplicitPath(t *testing.T) {
	path := writeTempConfig(t, wildcardConfigTOML)
	cfg, source, err := resolveSSLConfig(SSLStartupOptions{
		ExplicitConfigPath: path,
		DataDir:            "/data",
		Version:            "1.2.3",
	})
	if err != nil {
		t.Fatalf("resolveSSLConfig: %v", err)
	}
	if source != "config" || len(cfg.Certificates) != 1 || cfg.Certificates[0].Name != "wildcard" {
		t.Fatalf("source=%q cfg=%#v", source, cfg)
	}
	if _, _, err := resolveSSLConfig(SSLStartupOptions{ExplicitConfigPath: filepath.Join(t.TempDir(), "missing.toml")}); err == nil {
		t.Fatal("expected error for missing explicit config path")
	}
}

func TestResolveSSLConfigLegacyFallback(t *testing.T) {
	exeDir := t.TempDir()
	cfg, source, err := resolveSSLConfig(SSLStartupOptions{
		ExecutablePath: filepath.Join(exeDir, "xinfu-site"),
		LegacyDomain:   "guizhouxinfu.com",
		Email:          "admin@example.com",
		ListenerID:     "lsn-legacy",
		Region:         "",
		ACMEDirectory:  "",
		DataDir:        "/data",
		Version:        "1.2.3",
	})
	if err != nil {
		t.Fatalf("resolveSSLConfig: %v", err)
	}
	if source != "legacy" {
		t.Fatalf("source = %q, want legacy", source)
	}
	if cfg.Email != "admin@example.com" || cfg.Region != "cn-hangzhou" || cfg.ALBListenerID != "lsn-legacy" || cfg.DataDir != "/data" || cfg.Version != "1.2.3" {
		t.Fatalf("cfg = %#v", cfg)
	}
	if len(cfg.Certificates) != 1 || !cfg.Certificates[0].Default || !reflect.DeepEqual(cfg.Certificates[0].Domains, []string{"guizhouxinfu.com", "www.guizhouxinfu.com"}) {
		t.Fatalf("certificates = %#v", cfg.Certificates)
	}
}

func TestResolveSSLConfigDisabled(t *testing.T) {
	cfg, source, err := resolveSSLConfig(SSLStartupOptions{
		ExecutablePath: filepath.Join(t.TempDir(), "xinfu-site"),
	})
	if err != nil || source != "" || !reflect.DeepEqual(cfg, SSLConfig{}) {
		t.Fatalf("cfg=%#v source=%q err=%v; want zero, empty, nil", cfg, source, err)
	}
}

func TestResolveSSLConfigInvalidFileError(t *testing.T) {
	exeDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(exeDir, "config.toml"), []byte("[acme]\nunknown_field = true\n"), 0o600); err != nil {
		t.Fatalf("write invalid config: %v", err)
	}
	_, _, err := resolveSSLConfig(SSLStartupOptions{ExecutablePath: filepath.Join(exeDir, "xinfu-site")})
	if err == nil {
		t.Fatal("expected error for invalid config file")
	}
}

func TestLoadAppConfigSitesRoot(t *testing.T) {
	path := writeTempConfig(t, `
[sites]
root = "custom"

[[certificates]]
name = "wildcard"
domains = ["guizhouxinfu.com", "*.guizhouxinfu.com"]
zone = "guizhouxinfu.com"
default = true
`)
	cfg, err := loadAppConfig(path)
	if err != nil {
		t.Fatalf("loadAppConfig: %v", err)
	}
	if cfg.Sites.Root != "custom" {
		t.Fatalf("Sites.Root = %q, want custom", cfg.Sites.Root)
	}
	if len(cfg.SSL.Certificates) != 1 {
		t.Fatalf("certificates = %#v", cfg.SSL.Certificates)
	}

	noSites := writeTempConfig(t, wildcardConfigTOML)
	cfg, err = loadAppConfig(noSites)
	if err != nil {
		t.Fatalf("loadAppConfig(no sites): %v", err)
	}
	if cfg.Sites.Root != "sites" {
		t.Fatalf("default Sites.Root = %q, want sites", cfg.Sites.Root)
	}

	trimmed := writeTempConfig(t, "[sites]\nroot = \"  \"\n")
	cfg, err = loadAppConfig(trimmed)
	if err != nil {
		t.Fatalf("loadAppConfig(blank root): %v", err)
	}
	if cfg.Sites.Root != "sites" {
		t.Fatalf("blank Sites.Root = %q, want sites", cfg.Sites.Root)
	}
}

func TestLoadAppConfigNoCertificates(t *testing.T) {
	path := writeTempConfig(t, `
[sites]
root = "sites"
`)
	cfg, err := loadAppConfig(path)
	if err != nil {
		t.Fatalf("loadAppConfig no certificates: %v", err)
	}
	if len(cfg.SSL.Certificates) != 0 || cfg.Sites.Root != "sites" {
		t.Fatalf("cfg = %#v", cfg)
	}
	if sslCfg, err := loadConfigFile(path); err != nil || len(sslCfg.Certificates) != 0 {
		t.Fatalf("loadConfigFile no certificates = %#v, %v", sslCfg, err)
	}

	withListener := writeTempConfig(t, `
[alb]
listener_id = "lsn-test"
`)
	cfg, err = loadAppConfig(withListener)
	if err != nil {
		t.Fatalf("loadAppConfig listener without certificates: %v", err)
	}
	if len(cfg.SSL.Certificates) != 0 {
		t.Fatalf("certificates = %#v, want empty", cfg.SSL.Certificates)
	}
	if configWithListener, source, err := resolveSSLConfig(SSLStartupOptions{ExplicitConfigPath: withListener}); err != nil || source != "config" || len(configWithListener.Certificates) != 0 {
		t.Fatalf("resolveSSLConfig listener without certs = %#v source=%q err=%v", configWithListener, source, err)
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
