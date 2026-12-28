package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/url"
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

type SSLCertDNS struct {
	Type               string `json:"type"`
	AccessKeyIDEnv     string `json:"access_key_id_env,omitempty"`
	AccessKeySecretEnv string `json:"access_key_secret_env,omitempty"`
	SecretIDEnv        string `json:"secret_id_env,omitempty"`
	SecretKeyEnv       string `json:"secret_key_env,omitempty"`
	Endpoint           string `json:"endpoint,omitempty"`
	TTL                int64  `json:"ttl,omitempty"`
}

func (d *SSLCertDNS) UnmarshalJSON(data []byte) error {
	var raw map[string]json.RawMessage
	if err := json.Unmarshal(data, &raw); err != nil {
		return err
	}
	if ttlRaw, ok := raw["ttl"]; ok {
		var ttl int64
		if err := json.Unmarshal(ttlRaw, &ttl); err != nil {
			return fmt.Errorf("dns.ttl 必须是整数")
		}
		if ttl < 60 || ttl > 86400 {
			return fmt.Errorf("dns.ttl %d 必须在 60–86400 之间", ttl)
		}
	}
	type plain SSLCertDNS
	var p plain
	if err := json.Unmarshal(data, &p); err != nil {
		return err
	}
	*d = SSLCertDNS(p)
	return nil
}

type SSLCertDeploy struct {
	Driver     string
	ListenerID string
	Region     string
	Default    bool
}

type SSLCertTarget struct {
	SiteID  string
	Name    string
	Domains []string
	DNSZone string
	DNS     SSLCertDNS
	Deploy  SSLCertDeploy
}

type AppSSLConfig struct {
	Email         string
	ACMEDirectory string
}

type SitesConfig struct {
	Root string
}

type AppConfig struct {
	SSL   AppSSLConfig
	Sites SitesConfig
}

func normalizeEndpoint(raw, fallback string) (string, error) {
	ep := strings.TrimSpace(raw)
	if ep == "" {
		ep = fallback
	}
	ep = strings.TrimRight(ep, "/")
	u, err := url.Parse(ep)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" || u.User != nil || u.RawQuery != "" || u.Fragment != "" {
		return "", errors.New("endpoint 必须是合法的 http(s) URL")
	}
	return ep, nil
}

func normalizeSSLCertDNSConfig(d SSLCertDNS) (SSLCertDNS, error) {
	typ := strings.ToLower(strings.TrimSpace(d.Type))
	validateEnv := func(label, raw, fallback string) (string, error) {
		env := strings.TrimSpace(raw)
		if env == "" {
			env = fallback
		}
		if !databaseDSNEnvRe.MatchString(env) {
			return "", fmt.Errorf("%s %q 无效", label, raw)
		}
		return env, nil
	}
	ttl := d.TTL
	if ttl == 0 {
		ttl = 600
	}
	if ttl < 60 || ttl > 86400 {
		return SSLCertDNS{}, fmt.Errorf("ttl %d 必须在 60–86400 之间", ttl)
	}
	switch typ {
	case "aliyun":
		if strings.TrimSpace(d.SecretIDEnv) != "" || strings.TrimSpace(d.SecretKeyEnv) != "" {
			return SSLCertDNS{}, errors.New("aliyun DNS provider 不支持 dnspod 字段 secret_id_env/secret_key_env")
		}
		idEnv, err := validateEnv("access_key_id_env", d.AccessKeyIDEnv, "ALIBABA_CLOUD_ACCESS_KEY_ID")
		if err != nil {
			return SSLCertDNS{}, err
		}
		secretEnv, err := validateEnv("access_key_secret_env", d.AccessKeySecretEnv, "ALIBABA_CLOUD_ACCESS_KEY_SECRET")
		if err != nil {
			return SSLCertDNS{}, err
		}
		endpoint, err := normalizeEndpoint(d.Endpoint, alidnsEndpoint)
		if err != nil {
			return SSLCertDNS{}, err
		}
		return SSLCertDNS{Type: "aliyun", AccessKeyIDEnv: idEnv, AccessKeySecretEnv: secretEnv, Endpoint: endpoint, TTL: ttl}, nil
	case "dnspod":
		if strings.TrimSpace(d.AccessKeyIDEnv) != "" || strings.TrimSpace(d.AccessKeySecretEnv) != "" {
			return SSLCertDNS{}, errors.New("dnspod DNS provider 不支持 aliyun 字段 access_key_id_env/access_key_secret_env")
		}
		idEnv, err := validateEnv("secret_id_env", d.SecretIDEnv, "TENCENTCLOUD_SECRET_ID")
		if err != nil {
			return SSLCertDNS{}, err
		}
		secretEnv, err := validateEnv("secret_key_env", d.SecretKeyEnv, "TENCENTCLOUD_SECRET_KEY")
		if err != nil {
			return SSLCertDNS{}, err
		}
		endpoint, err := normalizeEndpoint(d.Endpoint, dnspodEndpoint)
		if err != nil {
			return SSLCertDNS{}, err
		}
		return SSLCertDNS{Type: "dnspod", SecretIDEnv: idEnv, SecretKeyEnv: secretEnv, Endpoint: endpoint, TTL: ttl}, nil
	default:
		return SSLCertDNS{}, fmt.Errorf("dns.type %q 无效（支持 aliyun、dnspod）", d.Type)
	}
}

type SSLConfig struct {
	Email         string
	ACMEDirectory string
	DataDir       string
	Version       string
	Certificates  []SSLCertTarget
}

func (c AppSSLConfig) toSSLConfig(dataDir, version string, targets []SSLCertTarget) SSLConfig {
	return SSLConfig{
		Email:         c.Email,
		ACMEDirectory: c.ACMEDirectory,
		DataDir:       dataDir,
		Version:       version,
		Certificates:  append([]SSLCertTarget(nil), targets...),
	}
}

type fileConfig struct {
	ACME  acmeFileConfig  `toml:"acme"`
	Sites sitesFileConfig `toml:"sites"`
}

type sitesFileConfig struct {
	Root string `toml:"root"`
}

type acmeFileConfig struct {
	Email     string `toml:"email"`
	Directory string `toml:"directory"`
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
			switch {
			case ks == "certificates" || strings.HasPrefix(ks, "certificates."):
				return AppConfig{}, fmt.Errorf("配置 %s 的 [[certificates]] 已移除；请将域名与证书配置迁移到站点 site.toml 的 [[site.domains]] 与 [site.certificates.<name>]", path)
			case ks == "alb" || strings.HasPrefix(ks, "alb."):
				return AppConfig{}, fmt.Errorf("配置 %s 的 [alb] 已移除；请在站点 site.toml 的 [site.certificates.<name>.deploy] 中配置 listener_id 与 region", path)
			case ks == "acme.region":
				return AppConfig{}, fmt.Errorf("配置 %s 的 [acme].region 已移除；请在站点 site.toml 的 [site.certificates.<name>.deploy] 中配置 region", path)
			}
			keys = append(keys, ks)
		}
		return AppConfig{}, fmt.Errorf("配置 %s 包含未知字段: %s", path, strings.Join(keys, ", "))
	}
	sitesRoot := strings.TrimSpace(fc.Sites.Root)
	if sitesRoot == "" {
		sitesRoot = "sites"
	}
	return AppConfig{
		SSL: AppSSLConfig{
			Email:         strings.TrimSpace(fc.ACME.Email),
			ACMEDirectory: strings.TrimSpace(fc.ACME.Directory),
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

func validateCertTargets(targets []SSLCertTarget) error {
	if len(targets) == 0 {
		return nil
	}
	ids := make(map[string]bool, len(targets))
	seenDomains := make(map[string]string)
	defaultsByListener := map[string]int{}
	seenListeners := map[string]bool{}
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
		if normDNS, err := normalizeSSLCertDNSConfig(target.DNS); err != nil || normDNS != target.DNS {
			if err != nil {
				return fmt.Errorf("证书 %s 的 dns 配置无效: %w", id, err)
			}
			return fmt.Errorf("证书 %s 的 dns 配置未规范化", id)
		}
		switch target.Deploy.Driver {
		case "aliyun-alb":
			listenerID := strings.TrimSpace(target.Deploy.ListenerID)
			if listenerID == "" {
				return fmt.Errorf("证书 %s 使用 aliyun-alb 时必须配置 listener_id", id)
			}
			if strings.TrimSpace(target.Deploy.Region) == "" {
				return fmt.Errorf("证书 %s 使用 aliyun-alb 时必须配置 region", id)
			}
			seenListeners[listenerID] = true
			if target.Deploy.Default {
				defaultsByListener[listenerID]++
			}
		case "local":
			if target.Deploy.ListenerID != "" || target.Deploy.Region != "" || target.Deploy.Default {
				return fmt.Errorf("证书 %s 使用 local 部署时不能配置 listener_id/region/default", id)
			}
		default:
			return fmt.Errorf("证书 %s 的 deploy.driver %q 无效", id, target.Deploy.Driver)
		}
	}
	for listenerID := range seenListeners {
		if defaultsByListener[listenerID] != 1 {
			return fmt.Errorf("ALB 监听 %q 必须有且仅有一个 deploy.default = true 的证书（当前 %d 个）", listenerID, defaultsByListener[listenerID])
		}
	}
	return nil
}

func loadSiteCertTargets(sitesRoot string) ([]SSLCertTarget, error) {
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
			dns, err := normalizeSSLCertDNSConfig(cert.DNS)
			if err != nil {
				return nil, fmt.Errorf("站点 %s 的证书 %s dns 配置无效: %w", meta.ID, name, err)
			}
			deploy := SSLCertDeploy{
				Driver:     strings.ToLower(strings.TrimSpace(cert.Deploy.Driver)),
				ListenerID: strings.TrimSpace(cert.Deploy.ListenerID),
				Region:     strings.TrimSpace(cert.Deploy.Region),
				Default:    cert.Deploy.Default,
			}
			if deploy.Driver == "aliyun-alb" && deploy.Region == "" {
				deploy.Region = defaultSSLRegion
			}
			targets = append(targets, SSLCertTarget{
				SiteID:  meta.ID,
				Name:    name,
				Domains: domains,
				DNSZone: zone,
				DNS:     dns,
				Deploy:  deploy,
			})
		}
	}
	if err := validateCertTargets(targets); err != nil {
		return nil, fmt.Errorf("校验站点证书配置失败: %w", err)
	}
	return targets, nil
}

type SSLStartupOptions struct {
	ExplicitConfigPath string
	ExecutablePath     string
	SitesRoot          string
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
	}
	sitesRoot := strings.TrimSpace(opts.SitesRoot)
	if sitesRoot == "" {
		sitesRoot, err = resolveSitesRoot(opts.ExplicitConfigPath, opts.ExecutablePath, "")
		if err != nil {
			return SSLConfig{}, err
		}
	}
	targets, err := loadSiteCertTargets(sitesRoot)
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
