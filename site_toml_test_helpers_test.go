package main

import (
	"encoding/json"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"testing"
)

var siteTOMLBareKeyRe = regexp.MustCompile(`^[A-Za-z0-9_-]+$`)

func siteTOMLQuote(s string) string {
	return strconv.Quote(s)
}

func siteTOMLKey(key string) string {
	if siteTOMLBareKeyRe.MatchString(key) {
		return key
	}
	return siteTOMLQuote(key)
}

func siteTOMLInlineValue(v any) string {
	switch x := v.(type) {
	case nil:
		return `""`
	case string:
		return siteTOMLQuote(x)
	case bool:
		if x {
			return "true"
		}
		return "false"
	case int:
		return strconv.Itoa(x)
	case int32:
		return strconv.FormatInt(int64(x), 10)
	case int64:
		return strconv.FormatInt(x, 10)
	case float64:
		return strconv.FormatFloat(x, 'g', -1, 64)
	case json.Number:
		return x.String()
	case []any:
		parts := make([]string, 0, len(x))
		for _, item := range x {
			parts = append(parts, siteTOMLInlineValue(item))
		}
		return "[" + strings.Join(parts, ", ") + "]"
	case []string:
		parts := make([]string, 0, len(x))
		for _, item := range x {
			parts = append(parts, siteTOMLQuote(item))
		}
		return "[" + strings.Join(parts, ", ") + "]"
	case map[string]any:
		keys := make([]string, 0, len(x))
		for k := range x {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		parts := make([]string, 0, len(keys))
		for _, k := range keys {
			parts = append(parts, siteTOMLKey(k)+" = "+siteTOMLInlineValue(x[k]))
		}
		return "{ " + strings.Join(parts, ", ") + " }"
	default:
		return siteTOMLQuote(fmt.Sprint(x))
	}
}

func siteMetaTOML(meta SiteRuntimeMeta) string {
	var b strings.Builder
	baseURL := meta.BaseURL
	if baseURL == "" {
		if len(meta.Hosts) > 0 && !strings.Contains(meta.Hosts[0], "*") {
			baseURL = "https://" + meta.Hosts[0]
		} else if len(meta.Certificates) > 0 {
			for _, d := range meta.Certificates[0].Domains {
				if !strings.Contains(d, "*") && !strings.Contains(d, "://") {
					baseURL = "https://" + d
					break
				}
			}
		}
		if baseURL == "" {
			baseURL = "https://example.com"
		}
	}
	b.WriteString("[site]\n")
	fmt.Fprintf(&b, "id = %s\n", siteTOMLQuote(meta.ID))
	fmt.Fprintf(&b, "base_url = %s\n", siteTOMLQuote(baseURL))
	fmt.Fprintf(&b, "default = %t\n", meta.Default)
	if meta.RuntimeTimeoutMs > 0 {
		fmt.Fprintf(&b, "runtime_timeout = %s\n", siteTOMLQuote(fmt.Sprintf("%dms", meta.RuntimeTimeoutMs)))
	}
	if meta.Settings != nil {
		b.WriteString("\n[site.settings]\n")
		keys := make([]string, 0, len(meta.Settings))
		for k := range meta.Settings {
			keys = append(keys, k)
		}
		sort.Strings(keys)
		for _, k := range keys {
			fmt.Fprintf(&b, "%s = %s\n", siteTOMLKey(k), siteTOMLInlineValue(meta.Settings[k]))
		}
	}

	type domEntry struct {
		host string
		cert string
	}
	var domains []domEntry
	if len(meta.Certificates) == 0 {
		for _, host := range meta.Hosts {
			domains = append(domains, domEntry{host: host})
		}
	} else {
		used := map[string]bool{}
		for _, cert := range meta.Certificates {
			for _, domain := range cert.Domains {
				if strings.Contains(domain, "*") {
					continue
				}
				domains = append(domains, domEntry{host: domain, cert: cert.Name})
				used[domain] = true
			}
		}
		for _, host := range meta.Hosts {
			if used[host] {
				continue
			}
			domains = append(domains, domEntry{host: host})
		}
	}
	for _, d := range domains {
		b.WriteString("\n[[site.domains]]\n")
		fmt.Fprintf(&b, "host = %s\n", siteTOMLQuote(d.host))
		if d.cert != "" {
			fmt.Fprintf(&b, "certificate = %s\n", siteTOMLQuote(d.cert))
		}
	}

	for _, cert := range meta.Certificates {
		fmt.Fprintf(&b, "\n[site.certificates.%s]\n", cert.Name)
		fmt.Fprintf(&b, "zone = %s\n", siteTOMLQuote(cert.Zone))
		var extras []string
		for _, domain := range cert.Domains {
			if strings.Contains(domain, "*") {
				extras = append(extras, domain)
			}
		}
		if len(extras) > 0 {
			fmt.Fprintf(&b, "extra_domains = %s\n", siteTOMLInlineValue(extras))
		}
		b.WriteString("\n")
		fmt.Fprintf(&b, "[site.certificates.%s.dns]\n", cert.Name)
		fmt.Fprintf(&b, "type = %s\n", siteTOMLQuote(cert.DNS.Type))
		if cert.DNS.AccessKeyID != "" {
			fmt.Fprintf(&b, "access_key_id = %s\n", siteTOMLQuote(cert.DNS.AccessKeyID))
		}
		if cert.DNS.AccessKeySecret != "" {
			fmt.Fprintf(&b, "access_key_secret = %s\n", siteTOMLQuote(cert.DNS.AccessKeySecret))
		}
		if cert.DNS.SecretID != "" {
			fmt.Fprintf(&b, "secret_id = %s\n", siteTOMLQuote(cert.DNS.SecretID))
		}
		if cert.DNS.SecretKey != "" {
			fmt.Fprintf(&b, "secret_key = %s\n", siteTOMLQuote(cert.DNS.SecretKey))
		}
		if cert.DNS.Endpoint != "" {
			fmt.Fprintf(&b, "endpoint = %s\n", siteTOMLQuote(cert.DNS.Endpoint))
		}
		if cert.DNS.TTL != 0 {
			fmt.Fprintf(&b, "ttl = %d\n", cert.DNS.TTL)
		}
		b.WriteString("\n")
		fmt.Fprintf(&b, "[site.certificates.%s.deploy]\n", cert.Name)
		fmt.Fprintf(&b, "driver = %s\n", siteTOMLQuote(cert.Deploy.Driver))
		if cert.Deploy.ListenerID != "" {
			fmt.Fprintf(&b, "listener_id = %s\n", siteTOMLQuote(cert.Deploy.ListenerID))
		}
		if cert.Deploy.Region != "" {
			fmt.Fprintf(&b, "region = %s\n", siteTOMLQuote(cert.Deploy.Region))
		}
		if cert.Deploy.Default {
			b.WriteString("default = true\n")
		}
		if cert.Deploy.AccessKeyID != "" {
			fmt.Fprintf(&b, "access_key_id = %s\n", siteTOMLQuote(cert.Deploy.AccessKeyID))
		}
		if cert.Deploy.AccessKeySecret != "" {
			fmt.Fprintf(&b, "access_key_secret = %s\n", siteTOMLQuote(cert.Deploy.AccessKeySecret))
		}
	}

	writeDB := func(header string, cfg *SiteDatabaseConfig, allowDefault bool) {
		if cfg == nil {
			return
		}
		fmt.Fprintf(&b, "\n[%s]\n", header)
		if cfg.Driver != "" {
			fmt.Fprintf(&b, "driver = %s\n", siteTOMLQuote(cfg.Driver))
		}
		if cfg.DSN != "" {
			fmt.Fprintf(&b, "dsn = %s\n", siteTOMLQuote(cfg.DSN))
		}
		if len(cfg.ReadDSNs) > 0 {
			fmt.Fprintf(&b, "read_dsns = %s\n", siteTOMLInlineValue(cfg.ReadDSNs))
		}
		if allowDefault && cfg.Default {
			b.WriteString("default = true\n")
		}
		if cfg.MaxOpenConns != 0 {
			fmt.Fprintf(&b, "max_open_conns = %d\n", cfg.MaxOpenConns)
		}
		if cfg.MaxIdleConns != 0 {
			fmt.Fprintf(&b, "max_idle_conns = %d\n", cfg.MaxIdleConns)
		}
		if cfg.ConnMaxLifetime != "" {
			fmt.Fprintf(&b, "conn_max_lifetime = %s\n", siteTOMLQuote(cfg.ConnMaxLifetime))
		}
		if cfg.ConnMaxIdleTime != "" {
			fmt.Fprintf(&b, "conn_max_idle_time = %s\n", siteTOMLQuote(cfg.ConnMaxIdleTime))
		}
	}
	if len(meta.Databases) > 0 {
		names := make([]string, 0, len(meta.Databases))
		for name := range meta.Databases {
			names = append(names, name)
		}
		sort.Strings(names)
		for _, name := range names {
			writeDB("databases."+name, meta.Databases[name], true)
		}
	} else if meta.Database != nil {
		writeDB("database", meta.Database, false)
	}
	return b.String()
}

func writeSiteTOMLMeta(t *testing.T, dir string, meta SiteRuntimeMeta) {
	t.Helper()
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatalf("mkdir %s: %v", dir, err)
	}
	if err := os.WriteFile(filepath.Join(dir, "site.toml"), []byte(siteMetaTOML(meta)), 0o644); err != nil {
		t.Fatalf("write site.toml: %v", err)
	}
	_ = os.Remove(filepath.Join(dir, "site.json"))
}

func mustLoadSiteMeta(t *testing.T, dir string) SiteRuntimeMeta {
	t.Helper()
	meta, err := loadSiteRuntimeMeta(dir)
	if err != nil {
		t.Fatalf("loadSiteRuntimeMeta(%s): %v", dir, err)
	}
	return meta
}

func runtimeBaseURLHost(raw string) string {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil {
		return ""
	}
	return strings.ToLower(strings.TrimSuffix(u.Hostname(), "."))
}

func prepareTestSiteMeta(meta SiteRuntimeMeta, dirName string) SiteRuntimeMeta {
	if meta.ID == "" {
		meta.ID = dirName
	}
	if baseHost := runtimeBaseURLHost(meta.BaseURL); baseHost != "" && !strings.Contains(baseHost, "*") {
		found := false
		for _, h := range meta.Hosts {
			if strings.EqualFold(strings.TrimSuffix(h, "."), baseHost) {
				found = true
				break
			}
		}
		if !found {
			for _, cert := range meta.Certificates {
				for _, d := range cert.Domains {
					if strings.EqualFold(strings.TrimSuffix(d, "."), baseHost) {
						found = true
						break
					}
				}
				if found {
					break
				}
			}
		}
		if !found {
			meta.Hosts = append(meta.Hosts, baseHost)
		}
	}
	if meta.BaseURL == "" {
		if len(meta.Hosts) > 0 && !strings.Contains(meta.Hosts[0], "*") {
			meta.BaseURL = "https://" + meta.Hosts[0]
		} else if len(meta.Certificates) > 0 {
			for _, cert := range meta.Certificates {
				for _, d := range cert.Domains {
					if !strings.Contains(d, "*") && !strings.Contains(d, "://") {
						meta.BaseURL = "https://" + d
						break
					}
				}
				if meta.BaseURL != "" {
					break
				}
			}
		}
		if meta.BaseURL == "" {
			meta.BaseURL = "https://example.com"
		}
	}
	return meta
}
