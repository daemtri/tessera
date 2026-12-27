package main

import (
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"regexp"
	"strings"

	"github.com/BurntSushi/toml"
)

const (
	defaultSSLRegion = "cn-hangzhou"
	maxCertDomains   = 100
	maxDomainLength  = 253
)

type SSLCertTarget struct {
	Name    string
	Domains []string
	DNSZone string
	Default bool
}

type AppSSLConfig struct {
	Email         string
	Region        string
	ACMEDirectory string
	ALBListenerID string
	Certificates  []SSLCertTarget
}

type SitesConfig struct {
	Root string
}

type AppConfig struct {
	SSL   AppSSLConfig
	Sites SitesConfig
}

type SSLConfig struct {
	Email         string
	Region        string
	ACMEDirectory string
	ALBListenerID string
	DataDir       string
	Version       string
	Certificates  []SSLCertTarget
}

func (c AppSSLConfig) toSSLConfig(dataDir, version string) SSLConfig {
	return SSLConfig{
		Email:         c.Email,
		Region:        c.Region,
		ACMEDirectory: c.ACMEDirectory,
		ALBListenerID: c.ALBListenerID,
		DataDir:       dataDir,
		Version:       version,
		Certificates:  append([]SSLCertTarget(nil), c.Certificates...),
	}
}

type fileConfig struct {
	ACME         acmeFileConfig   `toml:"acme"`
	ALB          albFileConfig    `toml:"alb"`
	Sites        sitesFileConfig  `toml:"sites"`
	Certificates []certFileConfig `toml:"certificates"`
}

type sitesFileConfig struct {
	Root string `toml:"root"`
}

type acmeFileConfig struct {
	Email     string `toml:"email"`
	Directory string `toml:"directory"`
	Region    string `toml:"region"`
}

type albFileConfig struct {
	ListenerID string `toml:"listener_id"`
}

type certFileConfig struct {
	Name    string   `toml:"name"`
	Domains []string `toml:"domains"`
	Zone    string   `toml:"zone"`
	Default bool     `toml:"default"`
}

var certNameRe = regexp.MustCompile(`^[A-Za-z0-9_-]{1,32}$`)

func loadConfigFile(path string) (AppSSLConfig, error) {
	cfg, err := loadAppConfig(path)
	if err != nil {
		return AppSSLConfig{}, err
	}
	return cfg.SSL, nil
}

func loadAppConfig(path string) (AppConfig, error) {
	var fc fileConfig
	md, err := toml.DecodeFile(path, &fc)
	if err != nil {
		return AppConfig{}, fmt.Errorf("解析配置文件 %s: %w", path, err)
	}
	if undecoded := md.Undecoded(); len(undecoded) > 0 {
		keys := make([]string, 0, len(undecoded))
		for _, key := range undecoded {
			keys = append(keys, key.String())
		}
		return AppConfig{}, fmt.Errorf("配置 %s 包含未知字段: %s", path, strings.Join(keys, ", "))
	}
	region := strings.TrimSpace(fc.ACME.Region)
	if region == "" {
		region = defaultSSLRegion
	}
	listenerID := strings.TrimSpace(fc.ALB.ListenerID)
	targets := make([]SSLCertTarget, 0, len(fc.Certificates))
	for idx, c := range fc.Certificates {
		name := strings.TrimSpace(c.Name)
		if !certNameRe.MatchString(name) {
			return AppConfig{}, fmt.Errorf("配置 %s 第 %d 个证书的 name %q 无效（仅允许字母、数字、下划线、短横线，1-32 位）", path, idx+1, c.Name)
		}
		zone, err := normalizeZone(c.Zone)
		if err != nil {
			return AppConfig{}, fmt.Errorf("配置 %s 证书 %s 的 zone %q 无效: %w", path, name, c.Zone, err)
		}
		domains := make([]string, 0, len(c.Domains))
		for _, raw := range c.Domains {
			d, err := normalizeCertDomain(raw)
			if err != nil {
				return AppConfig{}, fmt.Errorf("配置 %s 证书 %s 的域名 %q 无效: %w", path, name, raw, err)
			}
			domains = append(domains, d)
		}
		targets = append(targets, SSLCertTarget{Name: name, Domains: domains, DNSZone: zone, Default: c.Default})
	}
	if err := validateCertTargets(targets, listenerID); err != nil {
		return AppConfig{}, fmt.Errorf("配置 %s 校验失败: %w", path, err)
	}
	sitesRoot := strings.TrimSpace(fc.Sites.Root)
	if sitesRoot == "" {
		sitesRoot = "sites"
	}
	return AppConfig{
		SSL: AppSSLConfig{
			Email:         strings.TrimSpace(fc.ACME.Email),
			Region:        region,
			ACMEDirectory: strings.TrimSpace(fc.ACME.Directory),
			ALBListenerID: listenerID,
			Certificates:  targets,
		},
		Sites: SitesConfig{Root: sitesRoot},
	}, nil
}

func legacyConfig(domain, email, listenerID, region, acmeDirectory string) (AppSSLConfig, error) {
	d, err := normalizeDomain(domain)
	if err != nil {
		return AppSSLConfig{}, err
	}
	region = strings.TrimSpace(region)
	if region == "" {
		region = defaultSSLRegion
	}
	listenerID = strings.TrimSpace(listenerID)
	targets := []SSLCertTarget{{
		Name:    "default",
		Domains: sslDomains(d),
		DNSZone: d,
		Default: true,
	}}
	if err := validateCertTargets(targets, listenerID); err != nil {
		return AppSSLConfig{}, err
	}
	return AppSSLConfig{
		Email:         strings.TrimSpace(email),
		Region:        region,
		ACMEDirectory: strings.TrimSpace(acmeDirectory),
		ALBListenerID: listenerID,
		Certificates:  targets,
	}, nil
}

func normalizeCertDomain(raw string) (string, error) {
	d := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(raw)), ".")
	if d == "" {
		return "", errors.New("域名不能为空")
	}
	if len(d) > maxDomainLength {
		return "", fmt.Errorf("域名 %q 超过 %d 字符", raw, maxDomainLength)
	}
	wildcard := ""
	if strings.HasPrefix(d, "*.") {
		wildcard = "*."
		d = d[2:]
	}
	if strings.Contains(d, "*") {
		return "", fmt.Errorf("域名 %q 无效：通配符只能位于最左标签", raw)
	}
	if strings.Contains(d, "://") || strings.ContainsAny(d, " /\\:?#") {
		return "", fmt.Errorf("域名 %q 无效", raw)
	}
	if net.ParseIP(d) != nil {
		return "", fmt.Errorf("域名 %q 不能是 IP 地址", raw)
	}
	labels := strings.Split(d, ".")
	if len(labels) < 2 {
		return "", fmt.Errorf("域名 %q 无效", raw)
	}
	for _, label := range labels {
		if len(label) < 1 || len(label) > 63 {
			return "", fmt.Errorf("域名 %q 无效", raw)
		}
		if strings.HasPrefix(label, "-") || strings.HasSuffix(label, "-") {
			return "", fmt.Errorf("域名 %q 无效", raw)
		}
		for _, r := range label {
			if !(r >= 'a' && r <= 'z') && !(r >= '0' && r <= '9') && r != '-' {
				return "", fmt.Errorf("域名 %q 无效", raw)
			}
		}
	}
	return wildcard + d, nil
}

func normalizeZone(raw string) (string, error) {
	zone, err := normalizeCertDomain(raw)
	if err != nil {
		return "", err
	}
	if strings.HasPrefix(zone, "*.") {
		return "", errors.New("zone 不能是通配符域名")
	}
	return zone, nil
}

func validateCertTargets(targets []SSLCertTarget, listenerID string) error {
	if len(targets) == 0 {
		return nil
	}
	names := make(map[string]bool, len(targets))
	seenDomains := make(map[string]string)
	defaults := 0
	for _, target := range targets {
		if !certNameRe.MatchString(target.Name) {
			return fmt.Errorf("证书名称 %q 无效（仅允许字母、数字、下划线、短横线，1-32 位）", target.Name)
		}
		if names[target.Name] {
			return fmt.Errorf("证书名称 %q 重复", target.Name)
		}
		names[target.Name] = true
		if len(target.Domains) == 0 {
			return fmt.Errorf("证书 %s 的 domains 不能为空", target.Name)
		}
		if len(target.Domains) > maxCertDomains {
			return fmt.Errorf("证书 %s 的域名数量 %d 超过上限 %d", target.Name, len(target.Domains), maxCertDomains)
		}
		if target.DNSZone == "" {
			return fmt.Errorf("证书 %s 缺少 zone", target.Name)
		}
		for _, domain := range target.Domains {
			base := strings.TrimPrefix(domain, "*.")
			if base != target.DNSZone && !strings.HasSuffix(base, "."+target.DNSZone) {
				return fmt.Errorf("证书 %s 的域名 %q 不在 zone %q 内", target.Name, domain, target.DNSZone)
			}
			if prev, exists := seenDomains[domain]; exists {
				return fmt.Errorf("域名 %q 同时在证书 %s 与 %s 中配置", domain, prev, target.Name)
			}
			seenDomains[domain] = target.Name
		}
		if target.Default {
			defaults++
		}
	}
	if strings.TrimSpace(listenerID) != "" && defaults != 1 {
		return fmt.Errorf("配置了 ALB 监听时必须有且仅有一个 default = true 的证书（当前 %d 个）", defaults)
	}
	return nil
}

type SSLStartupOptions struct {
	ExplicitConfigPath string
	ExecutablePath     string
	LegacyDomain       string
	Email              string
	ListenerID         string
	Region             string
	ACMEDirectory      string
	DataDir            string
	Version            string
}

func findConfigFile(explicitPath, executablePath string) (path string, explicit, found bool, err error) {
	explicitPath = strings.TrimSpace(explicitPath)
	if explicitPath != "" {
		info, statErr := os.Stat(explicitPath)
		if statErr != nil {
			return "", true, false, fmt.Errorf("配置文件 %s 无法访问: %w", explicitPath, statErr)
		}
		if info.IsDir() {
			return "", true, false, fmt.Errorf("配置路径 %s 不是文件", explicitPath)
		}
		return explicitPath, true, true, nil
	}
	exe := strings.TrimSpace(executablePath)
	if exe != "" {
		candidate := filepath.Join(filepath.Dir(exe), "config.toml")
		info, statErr := os.Stat(candidate)
		if statErr != nil {
			if errors.Is(statErr, os.ErrNotExist) {
				return "", false, false, nil
			}
			return "", false, false, fmt.Errorf("检查配置文件 %s 失败: %w", candidate, statErr)
		}
		if !info.IsDir() {
			return candidate, false, true, nil
		}
	}
	return "", false, false, nil
}

func resolveSSLConfig(opts SSLStartupOptions) (SSLConfig, string, error) {
	dataDir := strings.TrimSpace(opts.DataDir)
	if dataDir == "" {
		dataDir = "data"
	}
	cfgPath, _, found, err := findConfigFile(opts.ExplicitConfigPath, opts.ExecutablePath)
	if err != nil {
		return SSLConfig{}, "", err
	}
	if found {
		cfg, err := loadConfigFile(cfgPath)
		if err != nil {
			return SSLConfig{}, "", err
		}
		return cfg.toSSLConfig(dataDir, opts.Version), "config", nil
	}
	if strings.TrimSpace(opts.LegacyDomain) != "" {
		cfg, err := legacyConfig(opts.LegacyDomain, opts.Email, opts.ListenerID, opts.Region, opts.ACMEDirectory)
		if err != nil {
			return SSLConfig{}, "", err
		}
		return cfg.toSSLConfig(dataDir, opts.Version), "legacy", nil
	}
	return SSLConfig{}, "", nil
}

func resolveSitesRoot(explicitConfigPath, executablePath, sitesDirOverride string) (string, error) {
	if override := strings.TrimSpace(sitesDirOverride); override != "" {
		abs, err := filepath.Abs(filepath.Clean(override))
		if err != nil {
			return "", err
		}
		return abs, nil
	}
	cfgPath, _, found, err := findConfigFile(explicitConfigPath, executablePath)
	if err != nil {
		return "", err
	}
	if found {
		cfg, err := loadAppConfig(cfgPath)
		if err != nil {
			return "", err
		}
		root := strings.TrimSpace(cfg.Sites.Root)
		if root == "" {
			root = "sites"
		}
		if !filepath.IsAbs(root) {
			root = filepath.Join(filepath.Dir(cfgPath), root)
		}
		abs, err := filepath.Abs(root)
		if err != nil {
			return "", err
		}
		return filepath.Clean(abs), nil
	}
	if exe := strings.TrimSpace(executablePath); exe != "" {
		exeAbs, err := filepath.Abs(exe)
		if err != nil {
			return "", err
		}
		return filepath.Join(filepath.Dir(exeAbs), "sites"), nil
	}
	return "sites", nil
}
