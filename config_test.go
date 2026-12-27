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
		{"no-certificates", `[acme]` + "\n" + `region = "cn-hangzhou"`},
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
	if err := os.WriteFile(filepath.Join(exeDir, "config.toml"), []byte("[acme]\nregion = \"cn-hangzhou\"\n"), 0o600); err != nil {
		t.Fatalf("write invalid config: %v", err)
	}
	_, _, err := resolveSSLConfig(SSLStartupOptions{ExecutablePath: filepath.Join(exeDir, "xinfu-site")})
	if err == nil {
		t.Fatal("expected error for invalid config file")
	}
}
