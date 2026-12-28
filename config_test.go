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

func writeSiteMetaJSON(t *testing.T, root, dir string, meta SiteRuntimeMeta) {
	t.Helper()
	if len(meta.Hosts) == 0 && len(meta.Certificates) == 0 {
		meta.Hosts = []string{"example.com"}
	}
	meta = prepareTestSiteMeta(meta, dir)
	writeSiteTOMLMeta(t, filepath.Join(root, dir), meta)
}

func writeRawSiteJSON(t *testing.T, root, dir, raw string) {
	t.Helper()
	full := filepath.Join(root, dir)
	if err := os.MkdirAll(full, 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", dir, err)
	}
	if err := os.WriteFile(filepath.Join(full, "site.toml"), []byte(raw), 0o644); err != nil {
		t.Fatalf("write site.toml: %v", err)
	}
}

func TestLoadAppConfig(t *testing.T) {
	t.Run("valid", func(t *testing.T) {
		path := writeTempConfig(t, `
[sites]
root = "custom"

[acme]
email = "admin@example.com"
directory = "https://acme.example/dir"
`)
		cfg, err := loadAppConfig(path)
		if err != nil {
			t.Fatalf("loadAppConfig: %v", err)
		}
		if cfg.Sites.Root != "custom" || cfg.SSL.Email != "admin@example.com" || cfg.SSL.ACMEDirectory != "https://acme.example/dir" {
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
		if cfg.Sites.Root != "sites" || cfg.SSL.Email != "" || cfg.SSL.ACMEDirectory != "" {
			t.Fatalf("defaults = %#v", cfg)
		}
	})

	t.Run("migrated-or-unknown-fields-rejected", func(t *testing.T) {
		cases := []struct {
			name    string
			content string
			want    []string
		}{
			{"certificates", "[[certificates]]\nname = \"website\"\ndomains = [\"guizhouxinfu.com\"]\nzone = \"guizhouxinfu.com\"\ndefault = true\n", []string{"site.toml", "site.domains", "site.certificates"}},
			{"alb", "[alb]\nlistener_id = \"lsn-test\"\n", []string{"site.toml", "deploy", "listener_id"}},
			{"acme-region", "[acme]\nregion = \"cn-hangzhou\"\n", []string{"site.toml", "deploy", "region"}},
			{"unknown-acme", "[acme]\nemial = \"admin@example.com\"\n", nil},
			{"unknown-sites", "[sites]\nroot = \"sites\"\nunknown = true\n", nil},
			{"top-level", "top_level = true\n", nil},
			{"syntax", "not toml = [", nil},
		}
		for _, tc := range cases {
			t.Run(tc.name, func(t *testing.T) {
				path := writeTempConfig(t, tc.content)
				_, err := loadAppConfig(path)
				if err == nil {
					t.Fatalf("expected error for %s", tc.name)
				}
				for _, want := range tc.want {
					if !strings.Contains(err.Error(), want) {
						t.Fatalf("error %q missing %q", err.Error(), want)
					}
				}
			})
		}
	})
}

func TestLoadSiteCertTargets(t *testing.T) {
	root := t.TempDir()
	writeSiteMetaJSON(t, root, "site-a", SiteRuntimeMeta{
		ID: "sitea",
		Certificates: []SiteCertificateMeta{{
			Name:    "website",
			Zone:    "example.com",
			Domains: []string{"example.com", "www.example.com", "*.example.com"},
			DNS:     SSLCertDNS{Type: "aliyun"},
			Deploy: SiteCertificateDeployMeta{
				Driver:     "aliyun-alb",
				ListenerID: "lsn-a",
				Region:     "cn-hangzhou",
				Default:    true,
			},
		}},
	})
	writeSiteMetaJSON(t, root, "site-b", SiteRuntimeMeta{
		ID: "siteb",
		Certificates: []SiteCertificateMeta{{
			Name:    "api",
			Zone:    "example.com",
			Domains: []string{"api.example.com"},
			DNS:     SSLCertDNS{Type: "aliyun"},
			Deploy: SiteCertificateDeployMeta{
				Driver:     "aliyun-alb",
				ListenerID: "lsn-a",
				Region:     "cn-beijing",
			},
		}},
	})
	writeSiteMetaJSON(t, root, "site-c", SiteRuntimeMeta{
		ID: "sitec",
		Certificates: []SiteCertificateMeta{{
			Name:    "local",
			Zone:    "example.com",
			Domains: []string{"local.example.com"},
			DNS:     SSLCertDNS{Type: "dnspod"},
			Deploy:  SiteCertificateDeployMeta{Driver: "local"},
		}},
	})
	writeSiteMetaJSON(t, root, "plain", SiteRuntimeMeta{ID: "plain"})

	targets, err := loadSiteCertTargets(root)
	if err != nil {
		t.Fatalf("loadSiteCertTargets: %v", err)
	}
	want := []SSLCertTarget{
		{
			SiteID:  "sitea",
			Name:    "website",
			Domains: []string{"example.com", "www.example.com", "*.example.com"},
			DNSZone: "example.com",
			DNS:     mustTestDNS(t, "aliyun"),
			Deploy:  SSLCertDeploy{Driver: "aliyun-alb", ListenerID: "lsn-a", Region: "cn-hangzhou", Default: true},
		},
		{
			SiteID:  "siteb",
			Name:    "api",
			Domains: []string{"api.example.com"},
			DNSZone: "example.com",
			DNS:     mustTestDNS(t, "aliyun"),
			Deploy:  SSLCertDeploy{Driver: "aliyun-alb", ListenerID: "lsn-a", Region: "cn-beijing"},
		},
		{
			SiteID:  "sitec",
			Name:    "local",
			Domains: []string{"local.example.com"},
			DNSZone: "example.com",
			DNS:     mustTestDNS(t, "dnspod"),
			Deploy:  SSLCertDeploy{Driver: "local"},
		},
	}
	if !reflect.DeepEqual(targets, want) {
		t.Fatalf("targets = %#v, want %#v", targets, want)
	}

	// Different listeners each have their own default rule; region defaults to cn-hangzhou.
	multiListenerRoot := t.TempDir()
	writeSiteMetaJSON(t, multiListenerRoot, "a", SiteRuntimeMeta{
		ID: "multia",
		Certificates: []SiteCertificateMeta{
			{Name: "one", Zone: "example.com", Domains: []string{"one.example.com"}, DNS: SSLCertDNS{Type: "aliyun"}, Deploy: SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: "lsn-1", Default: true}},
		},
	})
	writeSiteMetaJSON(t, multiListenerRoot, "b", SiteRuntimeMeta{
		ID: "multib",
		Certificates: []SiteCertificateMeta{
			{Name: "two", Zone: "example.com", Domains: []string{"two.example.com"}, DNS: SSLCertDNS{Type: "dnspod"}, Deploy: SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: "lsn-2", Default: true}},
		},
	})
	targets, err = loadSiteCertTargets(multiListenerRoot)
	if err != nil || len(targets) != 2 || targets[0].Deploy.Region != "cn-hangzhou" || targets[1].Deploy.Region != "cn-hangzhou" {
		t.Fatalf("multi listener targets = %#v, %v", targets, err)
	}

	// No certificate targets stays disabled without error.
	if targets, err := loadSiteCertTargets(t.TempDir()); err != nil || len(targets) != 0 {
		t.Fatalf("no targets = %#v, %v; want empty, nil", targets, err)
	}
}

func TestLoadSiteCertTargetsInvalid(t *testing.T) {
	oneTarget := func(siteID, certName, zone string, domains []string, provider string, deploy SiteCertificateDeployMeta) SiteRuntimeMeta {
		return SiteRuntimeMeta{
			ID: siteID,
			Certificates: []SiteCertificateMeta{{
				Name:    certName,
				Zone:    zone,
				Domains: domains,
				DNS:     SSLCertDNS{Type: provider},
				Deploy:  deploy,
			}},
		}
	}
	albDefault := func(listener string) SiteCertificateDeployMeta {
		return SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: listener, Region: "cn-hangzhou", Default: true}
	}
	albSecondary := func(listener string) SiteCertificateDeployMeta {
		return SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: listener, Region: "cn-hangzhou"}
	}
	manyDomains := make([]string, 0, 101)
	for i := 0; i < 101; i++ {
		manyDomains = append(manyDomains, "d"+strconv.Itoa(i)+".example.com")
	}
	cases := []struct {
		name  string
		setup func(t *testing.T, root string)
	}{
		{"listener-no-default", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "website", "example.com", []string{"example.com"}, "aliyun", albSecondary("lsn-a")))
		}},
		{"listener-two-defaults", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "aliyun", albDefault("lsn-a")))
			writeSiteMetaJSON(t, root, "b", oneTarget("siteb", "b", "example.com", []string{"b.example.com"}, "aliyun", albDefault("lsn-a")))
		}},
		{"local-with-default", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local", Default: true}))
		}},
		{"local-with-listener", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local", ListenerID: "lsn-a"}))
		}},
		{"local-with-region", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local", Region: "cn-hangzhou"}))
		}},
		{"unknown-provider", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "cloudflare", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"missing-provider", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"unknown-driver", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "nginx"}))
		}},
		{"alb-missing-listener", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "aliyun-alb"}))
		}},
		{"duplicate-domain-across-sites", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
			writeSiteMetaJSON(t, root, "b", oneTarget("siteb", "b", "example.com", []string{"example.com"}, "dnspod", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"duplicate-domain-within-cert", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"example.com", "example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"duplicate-site-id", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("dup", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
			writeSiteMetaJSON(t, root, "b", oneTarget("dup", "b", "example.com", []string{"b.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"invalid-site-id", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("Bad ID", "a", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"invalid-cert-name", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "Bad", "example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"duplicate-cert-name-within-site", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", SiteRuntimeMeta{
				ID: "sitea",
				Certificates: []SiteCertificateMeta{
					{Name: "api", Zone: "example.com", Domains: []string{"api.example.com"}, DNS: SSLCertDNS{Type: "aliyun"}, Deploy: SiteCertificateDeployMeta{Driver: "local"}},
					{Name: "api", Zone: "example.com", Domains: []string{"admin.example.com"}, DNS: SSLCertDNS{Type: "aliyun"}, Deploy: SiteCertificateDeployMeta{Driver: "local"}},
				},
			})
		}},
		{"empty-domains", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", nil, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"too-many-domains", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", manyDomains, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"outside-zone", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"other.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"wildcard-zone", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "*.example.com", []string{"a.example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"invalid-domain", func(t *testing.T, root string) {
			writeSiteMetaJSON(t, root, "a", oneTarget("sitea", "a", "example.com", []string{"https://example.com"}, "aliyun", SiteCertificateDeployMeta{Driver: "local"}))
		}},
		{"malformed-site-json", func(t *testing.T, root string) {
			writeRawSiteJSON(t, root, "a", "{bad")
		}},
		{"missing-site-json", func(t *testing.T, root string) {
			if err := os.MkdirAll(filepath.Join(root, "empty"), 0o755); err != nil {
				t.Fatal(err)
			}
		}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			root := t.TempDir()
			tc.setup(t, root)
			if _, err := loadSiteCertTargets(root); err == nil {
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
directory = "https://acme.example/dir"
`)
		root := t.TempDir()
		writeSiteMetaJSON(t, root, "sitea", SiteRuntimeMeta{
			ID: "sitea",
			Certificates: []SiteCertificateMeta{{
				Name:    "website",
				Zone:    "example.com",
				Domains: []string{"example.com", "*.example.com"},
				DNS:     SSLCertDNS{Type: "aliyun"},
				Deploy:  SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: "lsn-test", Region: "cn-hangzhou", Default: true},
			}},
		})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExplicitConfigPath: cfgPath,
			SitesRoot:          root,
			DataDir:            "/data",
			Version:            "1.9.0",
		})
		if err != nil {
			t.Fatalf("resolveSSLConfig: %v", err)
		}
		if cfg.Email != "admin@example.com" || cfg.ACMEDirectory != "https://acme.example/dir" ||
			cfg.DataDir != "/data" || cfg.Version != "1.9.0" || len(cfg.Certificates) != 1 {
			t.Fatalf("cfg = %#v", cfg)
		}
		if cfg.Certificates[0].SiteID != "sitea" || cfg.Certificates[0].Name != "website" || cfg.Certificates[0].DNS.Type != "aliyun" {
			t.Fatalf("target = %#v", cfg.Certificates[0])
		}
	})

	t.Run("auto-discovered-config-relative-sites-root", func(t *testing.T) {
		exeDir := t.TempDir()
		if err := os.WriteFile(filepath.Join(exeDir, "config.toml"), []byte("[sites]\nroot = \"custom\"\n[acme]\nemail = \"ops@example.com\"\n"), 0o600); err != nil {
			t.Fatal(err)
		}
		siteRoot := filepath.Join(exeDir, "custom")
		writeSiteMetaJSON(t, siteRoot, "sitea", SiteRuntimeMeta{
			ID: "sitea",
			Certificates: []SiteCertificateMeta{{
				Name:    "website",
				Zone:    "example.com",
				Domains: []string{"example.com"},
				DNS:     SSLCertDNS{Type: "aliyun"},
				Deploy:  SiteCertificateDeployMeta{Driver: "aliyun-alb", ListenerID: "lsn-test", Default: true},
			}},
		})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExecutablePath: filepath.Join(exeDir, "xinfu-site"),
			DataDir:        "/data",
			Version:        "1.9.0",
		})
		if err != nil || len(cfg.Certificates) != 1 || cfg.Email != "ops@example.com" || cfg.Certificates[0].Deploy.Region != "cn-hangzhou" {
			t.Fatalf("cfg = %#v, err = %v", cfg, err)
		}
	})

	t.Run("no-config-uses-acme-defaults", func(t *testing.T) {
		root := t.TempDir()
		writeSiteMetaJSON(t, root, "sitea", SiteRuntimeMeta{
			ID: "sitea",
			Certificates: []SiteCertificateMeta{{
				Name:    "website",
				Zone:    "example.com",
				Domains: []string{"example.com"},
				DNS:     SSLCertDNS{Type: "dnspod"},
				Deploy:  SiteCertificateDeployMeta{Driver: "local"},
			}},
		})
		cfg, err := resolveSSLConfig(SSLStartupOptions{
			ExecutablePath: filepath.Join(t.TempDir(), "xinfu-site"),
			SitesRoot:      root,
			DataDir:        "/data",
			Version:        "1.9.0",
		})
		if err != nil {
			t.Fatalf("resolveSSLConfig no config: %v", err)
		}
		if cfg.Email != "" || cfg.ACMEDirectory != "" || len(cfg.Certificates) != 1 {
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
			Version:        "1.9.0",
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
			DataDir:        "/data",
			Version:        "1.9.0",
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
