package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"os"
	"path/filepath"
	"strings"

	"github.com/BurntSushi/toml"
)

const (
	defaultSSLRegion = "cn-hangzhou"
	maxCertDomains   = 100
	maxDomainLength  = 253
)

type SSLCertTarget struct {
	SiteID  string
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

func (c AppSSLConfig) toSSLConfig(dataDir, version string, targets []SSLCertTarget) SSLConfig {
	return SSLConfig{
		Email:         c.Email,
		Region:        c.Region,
		ACMEDirectory: c.ACMEDirectory,
		ALBListenerID: c.ALBListenerID,
		DataDir:       dataDir,
		Version:       version,
		Certificates:  append([]SSLCertTarget(nil), targets...),
	}
}

type fileConfig struct {
	ACME  acmeFileConfig  `toml:"acme"`
	ALB   albFileConfig   `toml:"alb"`
	Sites sitesFileConfig `toml:"sites"`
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
			ks := key.String()
			if ks == "certificates" || strings.HasPrefix(ks, "certificates.") {
				return AppConfig{}, fmt.Errorf("配置 %s 的 [[certificates]] 已移除；请将域名与证书配置迁移到站点 site.toml 的 [[site.domains]] 与 [site.certificates.<name>]", path)
			}
			keys = append(keys, ks)
		}
		return AppConfig{}, fmt.Errorf("配置 %s 包含未知字段: %s", path, strings.Join(keys, ", "))
	}
	region := strings.TrimSpace(fc.ACME.Region)
	if region == "" {
		region = defaultSSLRegion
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
			ALBListenerID: strings.TrimSpace(fc.ALB.ListenerID),
		},
		Sites: SitesConfig{Root: sitesRoot},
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
	ids := make(map[string]bool, len(targets))
	seenDomains := make(map[string]string)
	defaults := 0
	for _, target := range targets {
		if !siteIDRe.MatchString(target.SiteID) {
			return fmt.Errorf("证书目标的站点 id %q 无效", target.SiteID)
		}
		if !siteCertNameRe.MatchString(target.Name) {
			return fmt.Errorf("证书名称 %q 无效（需匹配 %s）", target.Name, siteCertNameRe.String())
		}
		id := target.SiteID + "/" + target.Name
		if ids[id] {
			return fmt.Errorf("证书标识 %q 重复", id)
		}
		ids[id] = true
		zone, err := normalizeZone(target.DNSZone)
		if err != nil || zone != target.DNSZone {
			return fmt.Errorf("证书 %s 的 zone %q 无效", id, target.DNSZone)
		}
		if len(target.Domains) == 0 {
			return fmt.Errorf("证书 %s 的 domains 不能为空", id)
		}
		if len(target.Domains) > maxCertDomains {
			return fmt.Errorf("证书 %s 的域名数 %d 超过上限 %d", id, len(target.Domains), maxCertDomains)
		}
		for _, domain := range target.Domains {
			norm, err := normalizeCertDomain(domain)
			if err != nil || norm != domain {
				return fmt.Errorf("证书 %s 的域名 %q 无效", id, domain)
			}
			if !certDomainInZone(domain, zone) {
				return fmt.Errorf("证书 %s 的域名 %q 不在 zone %q 内", id, domain, zone)
			}
			if prev, exists := seenDomains[domain]; exists {
				return fmt.Errorf("域名 %q 同时在证书 %s 与 %s 中配置", domain, prev, id)
			}
			seenDomains[domain] = id
		}
		if target.Default {
			defaults++
		}
	}
	if defaults > 1 {
		return fmt.Errorf("全局最多只能有一个 alb_default = true 的证书（当前 %d 个）", defaults)
	}
	if strings.TrimSpace(listenerID) != "" && defaults != 1 {
		return fmt.Errorf("配置了 ALB 监听时必须有且仅有一个 alb_default = true 的证书（当前 %d 个）", defaults)
	}
	return nil
}

func loadSiteCertTargets(sitesRoot, listenerID string) ([]SSLCertTarget, error) {
	sitesRoot = strings.TrimSpace(sitesRoot)
	if sitesRoot == "" {
		return nil, errors.New("站点根目录不能为空")
	}
	entries, err := os.ReadDir(sitesRoot)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("扫描站点目录 %s 失败: %w", sitesRoot, err)
	}
	seenSiteIDs := map[string]string{}
	var targets []SSLCertTarget
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		raw, err := os.ReadFile(filepath.Join(sitesRoot, entry.Name(), "site.json"))
		if err != nil {
			return nil, fmt.Errorf("读取站点元数据 %s/site.json 失败: %w", entry.Name(), err)
		}
		var meta SiteRuntimeMeta
		if err := json.Unmarshal(raw, &meta); err != nil {
			return nil, fmt.Errorf("解析站点元数据 %s/site.json 失败: %w", entry.Name(), err)
		}
		meta.ID = strings.TrimSpace(meta.ID)
		if meta.ID == "" {
			meta.ID = entry.Name()
		}
		if !siteIDRe.MatchString(meta.ID) {
			return nil, fmt.Errorf("站点 %s 的 id %q 无效", entry.Name(), meta.ID)
		}
		if prev, exists := seenSiteIDs[meta.ID]; exists {
			return nil, fmt.Errorf("站点 id %q 在目录 %s 与 %s 中重复", meta.ID, prev, entry.Name())
		}
		seenSiteIDs[meta.ID] = entry.Name()
		seenCertNames := map[string]bool{}
		for _, cert := range meta.Certificates {
			name := strings.TrimSpace(cert.Name)
			if !siteCertNameRe.MatchString(name) {
				return nil, fmt.Errorf("站点 %s 的证书名称 %q 无效", meta.ID, cert.Name)
			}
			if seenCertNames[name] {
				return nil, fmt.Errorf("站点 %s 的证书名称 %q 重复", meta.ID, name)
			}
			seenCertNames[name] = true
			zoneRaw := strings.TrimSpace(cert.Zone)
			zone, err := normalizeZone(zoneRaw)
			if err != nil || zone != zoneRaw {
				return nil, fmt.Errorf("站点 %s 的证书 %s zone %q 无效", meta.ID, name, cert.Zone)
			}
			if len(cert.Domains) == 0 {
				return nil, fmt.Errorf("站点 %s 的证书 %s domains 不能为空", meta.ID, name)
			}
			if len(cert.Domains) > maxCertDomains {
				return nil, fmt.Errorf("站点 %s 的证书 %s 域名数超过上限 %d", meta.ID, name, maxCertDomains)
			}
			seenDomains := map[string]bool{}
			domains := make([]string, 0, len(cert.Domains))
			for _, rawDomain := range cert.Domains {
				domain, err := normalizeCertDomain(rawDomain)
				if err != nil {
					return nil, fmt.Errorf("站点 %s 的证书 %s 域名 %q 无效: %w", meta.ID, name, rawDomain, err)
				}
				if seenDomains[domain] {
					return nil, fmt.Errorf("站点 %s 的证书 %s 域名 %q 重复", meta.ID, name, domain)
				}
				seenDomains[domain] = true
				if !certDomainInZone(domain, zone) {
					return nil, fmt.Errorf("站点 %s 的证书 %s 域名 %q 不在 zone %q 内", meta.ID, name, domain, zone)
				}
				domains = append(domains, domain)
			}
			targets = append(targets, SSLCertTarget{
				SiteID:  meta.ID,
				Name:    name,
				Domains: domains,
				DNSZone: zone,
				Default: cert.ALBDefault,
			})
		}
	}
	if err := validateCertTargets(targets, listenerID); err != nil {
		return nil, fmt.Errorf("校验站点证书配置失败: %w", err)
	}
	return targets, nil
}

type SSLStartupOptions struct {
	ExplicitConfigPath string
	ExecutablePath     string
	SitesRoot          string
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

func resolveSSLConfig(opts SSLStartupOptions) (SSLConfig, error) {
	dataDir := strings.TrimSpace(opts.DataDir)
	if dataDir == "" {
		dataDir = "data"
	}
	cfgPath, _, found, err := findConfigFile(opts.ExplicitConfigPath, opts.ExecutablePath)
	if err != nil {
		return SSLConfig{}, err
	}
	var appCfg AppSSLConfig
	if found {
		appCfg, err = loadConfigFile(cfgPath)
		if err != nil {
			return SSLConfig{}, err
		}
	} else {
		region := strings.TrimSpace(opts.Region)
		if region == "" {
			region = defaultSSLRegion
		}
		appCfg = AppSSLConfig{
			Email:         strings.TrimSpace(opts.Email),
			Region:        region,
			ACMEDirectory: strings.TrimSpace(opts.ACMEDirectory),
			ALBListenerID: strings.TrimSpace(opts.ListenerID),
		}
	}
	sitesRoot := strings.TrimSpace(opts.SitesRoot)
	if sitesRoot == "" {
		sitesRoot, err = resolveSitesRoot(opts.ExplicitConfigPath, opts.ExecutablePath, "")
		if err != nil {
			return SSLConfig{}, err
		}
	}
	targets, err := loadSiteCertTargets(sitesRoot, appCfg.ALBListenerID)
	if err != nil {
		return SSLConfig{}, err
	}
	if len(targets) == 0 {
		return SSLConfig{}, nil
	}
	return appCfg.toSSLConfig(dataDir, opts.Version, targets), nil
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
