package main

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"net/url"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"time"

	"github.com/BurntSushi/toml"
)

type SiteCertificateDeployMeta struct {
	Driver          string `json:"driver"`
	ListenerID      string `json:"listener_id,omitempty"`
	Region          string `json:"region,omitempty"`
	Default         bool   `json:"default,omitempty"`
	AccessKeyID     string `json:"access_key_id,omitempty"`
	AccessKeySecret string `json:"access_key_secret,omitempty"`
}

type SiteCertificateMeta struct {
	Name    string                    `json:"name"`
	Zone    string                    `json:"zone"`
	Domains []string                  `json:"domains"`
	DNS     SSLCertDNS                `json:"dns"`
	Deploy  SiteCertificateDeployMeta `json:"deploy"`
}

type SiteMeta struct {
	ID               string                `toml:"id"`
	Hosts            []string              `toml:"hosts"`
	BaseURL          string                `toml:"base_url"`
	Default          bool                  `toml:"default"`
	Certificates     []SiteCertificateMeta `toml:"-"`
	RuntimeTimeoutMs int64                 `toml:"-"`
	Settings         map[string]any        `toml:"-"`
}

type SiteDatabaseConfig struct {
	Driver          string   `json:"driver" toml:"driver"`
	DSN             string   `json:"dsn,omitempty" toml:"dsn"`
	ReadDSNs        []string `json:"read_dsns,omitempty" toml:"read_dsns"`
	Default         bool     `json:"default,omitempty" toml:"default"`
	MaxOpenConns    int      `json:"max_open_conns" toml:"max_open_conns"`
	MaxIdleConns    int      `json:"max_idle_conns" toml:"max_idle_conns"`
	ConnMaxLifetime string   `json:"conn_max_lifetime" toml:"conn_max_lifetime"`
	ConnMaxIdleTime string   `json:"conn_max_idle_time" toml:"conn_max_idle_time"`
}

type SiteSource struct {
	Site      SiteMeta
	Databases map[string]*SiteDatabaseConfig
}

// SiteRuntimeMeta is the runtime metadata derived from a site's site.toml
// (plus the runtime-computed asset version). It is never serialized to disk.
type SiteRuntimeMeta struct {
	ID               string
	Hosts            []string
	Default          bool
	BaseURL          string
	AssetVersion     string
	RuntimeTimeoutMs int64
	Settings         map[string]any
	Databases        map[string]*SiteDatabaseConfig
	Database         *SiteDatabaseConfig
	Certificates     []SiteCertificateMeta
}

// loadSiteRuntimeMeta loads the site's single configuration source site.toml
// and derives runtime metadata from it.
func loadSiteRuntimeMeta(siteDir string) (SiteRuntimeMeta, error) {
	src, err := loadSiteSource(siteDir)
	if err != nil {
		return SiteRuntimeMeta{}, err
	}
	assetVersion, err := hashPublicDir(filepath.Join(siteDir, "public"))
	if err != nil {
		return SiteRuntimeMeta{}, fmt.Errorf("计算站点资源版本失败: %w", err)
	}
	return SiteRuntimeMeta{
		ID:               src.Site.ID,
		Hosts:            src.Site.Hosts,
		Default:          src.Site.Default,
		BaseURL:          src.Site.BaseURL,
		AssetVersion:     assetVersion,
		RuntimeTimeoutMs: src.Site.RuntimeTimeoutMs,
		Settings:         src.Site.Settings,
		Databases:        src.Databases,
		Certificates:     src.Site.Certificates,
	}, nil
}

var (
	siteIDRe       = regexp.MustCompile(`^[a-z0-9][a-z0-9_-]{0,31}$`)
	siteCertNameRe = regexp.MustCompile(`^[a-z][a-z0-9_-]{0,31}$`)
)

type siteDomainSource struct {
	Host        string
	Certificate string
}

type siteCertSource struct {
	Name         string
	Zone         string
	ExtraDomains []string
	DNS          SSLCertDNS
	Deploy       SiteCertificateDeployMeta
}

func parseSiteDNSTable(tomlPath, certName string, raw any) (SSLCertDNS, error) {
	table, ok := raw.(map[string]any)
	if !ok {
		return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns 必须是表", tomlPath, certName)
	}
	allowed := map[string]bool{
		"type": true, "access_key_id": true, "access_key_secret": true,
		"secret_id": true, "secret_key": true, "endpoint": true, "ttl": true,
	}
	keys := make([]string, 0, len(table))
	for key := range table {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	for _, key := range keys {
		if !allowed[key] {
			return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns 包含未知字段 %q", tomlPath, certName, key)
		}
	}
	typRaw, err := rawString(table, "type", true)
	if err != nil {
		return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns.%v", tomlPath, certName, err)
	}
	dns := SSLCertDNS{Type: typRaw}
	readSecret := func(key string, dst *string) error {
		if _, exists := table[key]; !exists {
			return nil
		}
		v, err := rawString(table, key, true)
		if err != nil {
			return fmt.Errorf("%s [site.certificates.%s].dns.%v", tomlPath, certName, err)
		}
		v, err = validateSecretText(v)
		if err != nil {
			return fmt.Errorf("%s [site.certificates.%s].dns.%s 无效", tomlPath, certName, key)
		}
		*dst = v
		return nil
	}
	if err := readSecret("access_key_id", &dns.AccessKeyID); err != nil {
		return SSLCertDNS{}, err
	}
	if err := readSecret("access_key_secret", &dns.AccessKeySecret); err != nil {
		return SSLCertDNS{}, err
	}
	if err := readSecret("secret_id", &dns.SecretID); err != nil {
		return SSLCertDNS{}, err
	}
	if err := readSecret("secret_key", &dns.SecretKey); err != nil {
		return SSLCertDNS{}, err
	}
	if _, exists := table["endpoint"]; exists {
		v, err := rawString(table, "endpoint", true)
		if err != nil {
			return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns.%v", tomlPath, certName, err)
		}
		if strings.TrimSpace(v) == "" {
			return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns.endpoint 不能为空", tomlPath, certName)
		}
		dns.Endpoint = v
	}
	if ttl, ok, err := rawOptionalInt(table, "ttl"); err != nil {
		return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns.%v", tomlPath, certName, err)
	} else if ok {
		if ttl < 60 || ttl > 86400 {
			return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns.ttl %d 必须在 60–86400 之间", tomlPath, certName, ttl)
		}
		dns.TTL = int64(ttl)
	}
	normalized, err := normalizeSSLCertDNSConfig(dns)
	if err != nil {
		return SSLCertDNS{}, fmt.Errorf("%s [site.certificates.%s].dns 无效: %w", tomlPath, certName, err)
	}
	return normalized, nil
}

func parseSiteDeploy(tomlPath, certName string, raw any) (SiteCertificateDeployMeta, error) {
	table, ok := raw.(map[string]any)
	if !ok {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy 必须是表", tomlPath, certName)
	}
	driverRaw, err := rawString(table, "driver", true)
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.%v", tomlPath, certName, err)
	}
	driver := strings.ToLower(strings.TrimSpace(driverRaw))
	allowed := map[string]bool{"driver": true}
	switch driver {
	case "aliyun-alb":
		allowed["listener_id"] = true
		allowed["region"] = true
		allowed["default"] = true
		allowed["access_key_id"] = true
		allowed["access_key_secret"] = true
	case "local":
	default:
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.driver %q 无效（支持 aliyun-alb、local）", tomlPath, certName, driverRaw)
	}
	keys := make([]string, 0, len(table))
	for key := range table {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	for _, key := range keys {
		if !allowed[key] {
			return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy 包含未知或不适用于 %s 的字段 %q", tomlPath, certName, driver, key)
		}
	}
	if driver == "local" {
		return SiteCertificateDeployMeta{Driver: "local"}, nil
	}
	listenerID, err := rawString(table, "listener_id", true)
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.%v", tomlPath, certName, err)
	}
	region := "cn-hangzhou"
	if _, exists := table["region"]; exists {
		regionRaw, err := rawString(table, "region", true)
		if err != nil {
			return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.%v", tomlPath, certName, err)
		}
		region = regionRaw
	}
	def, err := rawBool(table, "default")
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.%v", tomlPath, certName, err)
	}
	accessKeyID, err := rawString(table, "access_key_id", false)
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.%v", tomlPath, certName, err)
	}
	accessKeyID, err = validateSecretText(accessKeyID)
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.access_key_id 无效", tomlPath, certName)
	}
	accessKeySecret, err := rawString(table, "access_key_secret", false)
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.%v", tomlPath, certName, err)
	}
	accessKeySecret, err = validateSecretText(accessKeySecret)
	if err != nil {
		return SiteCertificateDeployMeta{}, fmt.Errorf("%s [site.certificates.%s].deploy.access_key_secret 无效", tomlPath, certName)
	}
	return SiteCertificateDeployMeta{Driver: driver, ListenerID: listenerID, Region: region, Default: def, AccessKeyID: accessKeyID, AccessKeySecret: accessKeySecret}, nil
}

func rawTableArray(m map[string]any, key string) ([]map[string]any, error) {
	v, ok := m[key]
	if !ok || v == nil {
		return nil, fmt.Errorf("缺少 %s", key)
	}
	switch list := v.(type) {
	case []map[string]any:
		return list, nil
	case []any:
		out := make([]map[string]any, 0, len(list))
		for _, item := range list {
			table, ok := item.(map[string]any)
			if !ok {
				return nil, fmt.Errorf("%s 必须是表数组", key)
			}
			out = append(out, table)
		}
		return out, nil
	default:
		return nil, fmt.Errorf("%s 必须是表数组", key)
	}
}

func parseSiteDomains(tomlPath string, siteRaw map[string]any) ([]siteDomainSource, []string, map[string]bool, error) {
	tables, err := rawTableArray(siteRaw, "domains")
	if err != nil || len(tables) == 0 {
		return nil, nil, nil, fmt.Errorf("%s [site].domains 必须是非空表数组", tomlPath)
	}
	domains := make([]siteDomainSource, 0, len(tables))
	hosts := make([]string, 0, len(tables))
	seenHosts := make(map[string]bool, len(tables))
	for idx, table := range tables {
		keys := make([]string, 0, len(table))
		for key := range table {
			keys = append(keys, key)
		}
		sort.Strings(keys)
		for _, key := range keys {
			if key != "host" && key != "certificate" {
				return nil, nil, nil, fmt.Errorf("%s [site].domains[%d] 包含未知字段 %q", tomlPath, idx+1, key)
			}
		}
		hostRaw, err := rawString(table, "host", true)
		if err != nil {
			return nil, nil, nil, fmt.Errorf("%s [site].domains[%d].%v", tomlPath, idx+1, err)
		}
		host := strings.TrimSpace(hostRaw)
		if strings.Contains(host, "*") {
			return nil, nil, nil, fmt.Errorf("%s [site].domains[%d].host %q 不允许通配符", tomlPath, idx+1, hostRaw)
		}
		if strings.ContainsAny(host, ":/\\*?[]@") || strings.Contains(host, "://") {
			return nil, nil, nil, fmt.Errorf("%s [site].domains[%d].host %q 无效", tomlPath, idx+1, hostRaw)
		}
		normalized, err := normalizeCertDomain(host)
		if err != nil {
			return nil, nil, nil, fmt.Errorf("%s [site].domains[%d].host %q 无效: %w", tomlPath, idx+1, hostRaw, err)
		}
		if seenHosts[normalized] {
			return nil, nil, nil, fmt.Errorf("%s [site].domains 中域名 %q 重复", tomlPath, normalized)
		}
		seenHosts[normalized] = true
		certName := ""
		if _, exists := table["certificate"]; exists {
			certName, err = rawString(table, "certificate", true)
			if err != nil {
				return nil, nil, nil, fmt.Errorf("%s [site].domains[%d].%v", tomlPath, idx+1, err)
			}
		}
		domains = append(domains, siteDomainSource{Host: normalized, Certificate: certName})
		hosts = append(hosts, normalized)
	}
	return domains, hosts, seenHosts, nil
}

func parseSiteCertificates(tomlPath string, siteRaw map[string]any) (map[string]*siteCertSource, error) {
	rawCerts, exists := siteRaw["certificates"]
	if !exists || rawCerts == nil {
		return map[string]*siteCertSource{}, nil
	}
	certMap, ok := rawCerts.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s [site.certificates] 必须是表", tomlPath)
	}
	names := make([]string, 0, len(certMap))
	for name := range certMap {
		names = append(names, name)
	}
	sort.Strings(names)
	out := make(map[string]*siteCertSource, len(certMap))
	for _, name := range names {
		if !siteCertNameRe.MatchString(name) {
			return nil, fmt.Errorf("%s [site.certificates] 分组名 %q 无效（需匹配 %s）", tomlPath, name, siteCertNameRe.String())
		}
		table, ok := certMap[name].(map[string]any)
		if !ok {
			return nil, fmt.Errorf("%s [site.certificates.%s] 必须是表", tomlPath, name)
		}
		keys := make([]string, 0, len(table))
		for key := range table {
			keys = append(keys, key)
		}
		sort.Strings(keys)
		for _, key := range keys {
			if key == "alb_default" {
				return nil, fmt.Errorf("%s [site.certificates.%s].alb_default 已移除；请改用 [site.certificates.%s.deploy] 的 default 字段", tomlPath, name, name)
			}
			if key == "dns_provider" {
				return nil, fmt.Errorf("%s [site.certificates.%s].dns_provider 已移除；请改用 [site.certificates.%s.dns] 配置 type/凭证环境变量/endpoint/ttl", tomlPath, name, name)
			}
			if key != "zone" && key != "extra_domains" && key != "dns" && key != "deploy" {
				return nil, fmt.Errorf("%s [site.certificates.%s] 包含未知字段 %q", tomlPath, name, key)
			}
		}
		zoneRaw, err := rawString(table, "zone", true)
		if err != nil {
			return nil, fmt.Errorf("%s [site.certificates.%s].%v", tomlPath, name, err)
		}
		zone, err := normalizeZone(zoneRaw)
		if err != nil {
			return nil, fmt.Errorf("%s [site.certificates.%s].zone %q 无效: %w", tomlPath, name, zoneRaw, err)
		}
		var extras []string
		if _, hasExtras := table["extra_domains"]; hasExtras {
			rawExtras, err := rawStrings(table, "extra_domains")
			if err != nil {
				return nil, fmt.Errorf("%s [site.certificates.%s].%v", tomlPath, name, err)
			}
			if len(rawExtras) == 0 {
				return nil, fmt.Errorf("%s [site.certificates.%s].extra_domains 不能为空数组", tomlPath, name)
			}
			seenExtras := make(map[string]bool, len(rawExtras))
			extras = make([]string, 0, len(rawExtras))
			for _, rawExtra := range rawExtras {
				extra, err := normalizeCertDomain(rawExtra)
				if err != nil {
					return nil, fmt.Errorf("%s [site.certificates.%s].extra_domains 中的 %q 无效: %w", tomlPath, name, rawExtra, err)
				}
				if seenExtras[extra] {
					return nil, fmt.Errorf("%s [site.certificates.%s].extra_domains 中域名 %q 重复", tomlPath, name, extra)
				}
				seenExtras[extra] = true
				if !certDomainInZone(extra, zone) {
					return nil, fmt.Errorf("%s [site.certificates.%s] 的域名 %q 不在 zone %q 内", tomlPath, name, extra, zone)
				}
				extras = append(extras, extra)
			}
		}
		dnsRaw, exists := table["dns"]
		if !exists || dnsRaw == nil {
			return nil, fmt.Errorf("%s [site.certificates.%s] 缺少 dns 配置", tomlPath, name)
		}
		dns, err := parseSiteDNSTable(tomlPath, name, dnsRaw)
		if err != nil {
			return nil, err
		}
		deployRaw, exists := table["deploy"]
		if !exists || deployRaw == nil {
			return nil, fmt.Errorf("%s [site.certificates.%s] 缺少 deploy 配置", tomlPath, name)
		}
		deploy, err := parseSiteDeploy(tomlPath, name, deployRaw)
		if err != nil {
			return nil, err
		}
		out[name] = &siteCertSource{Name: name, Zone: zone, ExtraDomains: extras, DNS: dns, Deploy: deploy}
	}
	return out, nil
}

func certDomainInZone(domain, zone string) bool {
	base := strings.TrimPrefix(domain, "*.")
	return base == zone || strings.HasSuffix(base, "."+zone)
}

func buildSiteCertificates(tomlPath string, domains []siteDomainSource, certSources map[string]*siteCertSource) ([]SiteCertificateMeta, error) {
	bound := make(map[string][]string, len(certSources))
	for _, domain := range domains {
		if domain.Certificate == "" {
			continue
		}
		if _, ok := certSources[domain.Certificate]; !ok {
			return nil, fmt.Errorf("%s [site].domains 引用了未定义的证书分组 %q", tomlPath, domain.Certificate)
		}
		bound[domain.Certificate] = append(bound[domain.Certificate], domain.Host)
	}
	names := make([]string, 0, len(certSources))
	for name := range certSources {
		names = append(names, name)
	}
	sort.Strings(names)
	seenCertDomains := map[string]string{}
	defaultsByListener := map[string]int{}
	out := make([]SiteCertificateMeta, 0, len(names))
	for _, name := range names {
		src := certSources[name]
		hosts := bound[name]
		if len(hosts) == 0 {
			return nil, fmt.Errorf("%s [site.certificates.%s] 未关联任何 [[site.domains]]", tomlPath, name)
		}
		total := len(hosts) + len(src.ExtraDomains)
		if total > maxCertDomains {
			return nil, fmt.Errorf("%s [site.certificates.%s] 的域名数 %d 超过上限 %d", tomlPath, name, total, maxCertDomains)
		}
		sans := make([]string, 0, total)
		for _, host := range hosts {
			if !certDomainInZone(host, src.Zone) {
				return nil, fmt.Errorf("%s [site.certificates.%s] 的域名 %q 不在 zone %q 内", tomlPath, name, host, src.Zone)
			}
			if prev, exists := seenCertDomains[host]; exists {
				return nil, fmt.Errorf("%s 域名 %q 同时在证书分组 %q 与 %q 中配置", tomlPath, host, prev, name)
			}
			seenCertDomains[host] = name
			sans = append(sans, host)
		}
		for _, extra := range src.ExtraDomains {
			if prev, exists := seenCertDomains[extra]; exists {
				return nil, fmt.Errorf("%s 域名 %q 同时在证书分组 %q 与 %q 中配置", tomlPath, extra, prev, name)
			}
			seenCertDomains[extra] = name
			sans = append(sans, extra)
		}
		if src.Deploy.Driver == "aliyun-alb" && src.Deploy.Default {
			defaultsByListener[src.Deploy.ListenerID]++
			if defaultsByListener[src.Deploy.ListenerID] > 1 {
				return nil, fmt.Errorf("%s ALB 监听 %q 最多只能有一个证书设置 deploy.default = true", tomlPath, src.Deploy.ListenerID)
			}
		}
		out = append(out, SiteCertificateMeta{
			Name:    src.Name,
			Zone:    src.Zone,
			Domains: sans,
			DNS:     src.DNS,
			Deploy:  src.Deploy,
		})
	}
	return out, nil
}

func loadSiteSource(siteDir string) (*SiteSource, error) {
	tomlPath := filepath.Join(siteDir, "site.toml")
	raw := map[string]any{}
	if _, err := toml.DecodeFile(tomlPath, &raw); err != nil {
		return nil, fmt.Errorf("解析 %s: %w", tomlPath, err)
	}

	siteRaw, ok := raw["site"].(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s 缺少 [site] 配置", tomlPath)
	}
	if _, exists := siteRaw["hosts"]; exists {
		return nil, fmt.Errorf("%s [site].hosts 已移除；请改用 [[site.domains]] 配置路由域名及可选证书", tomlPath)
	}
	for key := range siteRaw {
		switch key {
		case "id", "base_url", "default", "domains", "certificates", "runtime_timeout", "settings":
		default:
			return nil, fmt.Errorf("%s [site] 包含未知字段 %q", tomlPath, key)
		}
	}
	var runtimeTimeoutMs int64
	if _, exists := siteRaw["runtime_timeout"]; exists {
		rawTimeout, err := rawString(siteRaw, "runtime_timeout", true)
		if err != nil {
			return nil, fmt.Errorf("%s [site].runtime_timeout 必须是字符串", tomlPath)
		}
		d, err := time.ParseDuration(rawTimeout)
		if err != nil || d < 10*time.Millisecond || d > 10*time.Minute {
			return nil, fmt.Errorf("%s [site].runtime_timeout %q 无效（需为 10ms–10m 的时长）", tomlPath, rawTimeout)
		}
		runtimeTimeoutMs = d.Milliseconds()
	}
	var settings map[string]any
	if rawSettings, exists := siteRaw["settings"]; exists {
		table, ok := rawSettings.(map[string]any)
		if !ok {
			return nil, fmt.Errorf("%s [site.settings] 必须是表", tomlPath)
		}
		encoded, err := json.Marshal(table)
		if err != nil {
			return nil, fmt.Errorf("%s [site.settings] 无法序列化为 JSON: %w", tomlPath, err)
		}
		if err := json.Unmarshal(encoded, &settings); err != nil {
			return nil, fmt.Errorf("%s [site.settings] 无效: %w", tomlPath, err)
		}
	}
	id, err := rawString(siteRaw, "id", true)
	if err != nil || !siteIDRe.MatchString(id) {
		return nil, fmt.Errorf("%s [site].id 无效（需匹配 %s）", tomlPath, siteIDRe.String())
	}
	domains, hosts, seenHosts, err := parseSiteDomains(tomlPath, siteRaw)
	if err != nil {
		return nil, err
	}
	baseURL, err := rawString(siteRaw, "base_url", true)
	if err != nil {
		return nil, fmt.Errorf("%s [site].base_url 缺失", tomlPath)
	}
	if err := validateBaseURL(baseURL); err != nil {
		return nil, fmt.Errorf("%s [site].base_url %q 无效: %w", tomlPath, baseURL, err)
	}
	parsedBase, err := url.Parse(baseURL)
	if err != nil {
		return nil, fmt.Errorf("%s [site].base_url %q 无效: %w", tomlPath, baseURL, err)
	}
	baseHost := strings.TrimSuffix(strings.ToLower(parsedBase.Hostname()), ".")
	if !seenHosts[baseHost] {
		return nil, fmt.Errorf("%s [site].base_url 的主机 %q 不在 [site].domains 中", tomlPath, parsedBase.Hostname())
	}
	defaultSite, err := rawBool(siteRaw, "default")
	if err != nil {
		return nil, fmt.Errorf("%s [site].default 必须是布尔值", tomlPath)
	}
	certSources, err := parseSiteCertificates(tomlPath, siteRaw)
	if err != nil {
		return nil, err
	}
	certificates, err := buildSiteCertificates(tomlPath, domains, certSources)
	if err != nil {
		return nil, err
	}
	if _, exists := raw["pages"]; exists {
		return nil, fmt.Errorf("%s 不再支持 [[pages]]；请在站点 index.js 中注册路由并渲染模板", tomlPath)
	}

	databases, err := parseSiteDatabases(tomlPath, raw)
	if err != nil {
		return nil, err
	}
	var extra []string
	for key := range raw {
		if key == "site" || key == "database" || key == "databases" {
			continue
		}
		extra = append(extra, key)
	}
	if len(extra) > 0 {
		sort.Strings(extra)
		return nil, fmt.Errorf("%s 不支持顶层站点数据 %q；site.toml 仅用于 Go 站点配置，内容数据请放在站点 JS 模块中（如 lib/site-data.js）", tomlPath, extra[0])
	}

	return &SiteSource{
		Site: SiteMeta{
			ID:               id,
			Hosts:            hosts,
			BaseURL:          baseURL,
			Default:          defaultSite,
			Certificates:     certificates,
			RuntimeTimeoutMs: runtimeTimeoutMs,
			Settings:         settings,
		},
		Databases: databases,
	}, nil
}

var (
	databaseNameRe        = regexp.MustCompile(`^[a-z][a-z0-9_]{0,31}$`)
	reservedDatabaseNames = map[string]bool{
		"table": true, "raw": true, "exec": true, "transaction": true, "read": true,
		"write": true, "connection": true, "name": true, "length": true, "prototype": true,
		"constructor": true, "call": true, "apply": true, "bind": true, "arguments": true,
		"caller": true, "toString": true, "valueOf": true, "hasOwnProperty": true, "__proto__": true,
	}
)

func parseSiteDatabases(tomlPath string, raw map[string]any) (map[string]*SiteDatabaseConfig, error) {
	rawLegacy, hasLegacy := raw["database"]
	rawMulti, hasMulti := raw["databases"]
	if hasLegacy && hasMulti {
		return nil, fmt.Errorf("%s 不能同时配置 [database] 与 [databases]", tomlPath)
	}
	if hasLegacy {
		cfg, err := parseSiteConnectionConfig(tomlPath, "[database]", rawLegacy, false)
		if err != nil {
			return nil, err
		}
		cfg.Default = true
		return map[string]*SiteDatabaseConfig{"default": cfg}, nil
	}
	if !hasMulti {
		return nil, nil
	}
	dbMap, ok := rawMulti.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s [databases] 必须是表", tomlPath)
	}
	if len(dbMap) == 0 {
		return nil, fmt.Errorf("%s [databases] 不能为空", tomlPath)
	}
	names := make([]string, 0, len(dbMap))
	for name := range dbMap {
		names = append(names, name)
	}
	sort.Strings(names)
	out := make(map[string]*SiteDatabaseConfig, len(dbMap))
	defaultCount := 0
	for _, name := range names {
		if !databaseNameRe.MatchString(name) || reservedDatabaseNames[name] {
			return nil, fmt.Errorf("%s [databases] 连接名 %q 无效或为保留名", tomlPath, name)
		}
		cfg, err := parseSiteConnectionConfig(tomlPath, "[databases."+name+"]", dbMap[name], true)
		if err != nil {
			return nil, err
		}
		if cfg.Default {
			defaultCount++
		}
		out[name] = cfg
	}
	if defaultCount > 1 {
		return nil, fmt.Errorf("%s [databases] 最多只能有一个 default = true", tomlPath)
	}
	if len(out) == 1 && defaultCount == 0 {
		if rawCfg, ok := dbMap[names[0]].(map[string]any); ok {
			if _, hasDefault := rawCfg["default"]; !hasDefault {
				out[names[0]].Default = true
			}
		}
	}
	return out, nil
}

func parseSiteConnectionConfig(tomlPath, label string, raw any, allowDefault bool) (*SiteDatabaseConfig, error) {
	dbMap, ok := raw.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s %s 必须是表", tomlPath, label)
	}
	allowed := map[string]bool{
		"driver": true, "dsn": true, "read_dsns": true,
		"max_open_conns": true, "max_idle_conns": true, "conn_max_lifetime": true, "conn_max_idle_time": true,
	}
	if allowDefault {
		allowed["default"] = true
	}
	keys := make([]string, 0, len(dbMap))
	for key := range dbMap {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	for _, key := range keys {
		if !allowed[key] {
			return nil, fmt.Errorf("%s %s 包含未知字段 %q", tomlPath, label, key)
		}
	}

	driver, err := rawString(dbMap, "driver", true)
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	driver = strings.ToLower(driver)
	switch driver {
	case "mysql", "postgres", "sqlite":
	default:
		return nil, fmt.Errorf("%s %s.driver %q 无效（支持 mysql、postgres、sqlite）", tomlPath, label, driver)
	}

	dsn, err := rawString(dbMap, "dsn", false)
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	dsn, err = validateSecretText(dsn)
	if err != nil {
		return nil, fmt.Errorf("%s %s.dsn 无效", tomlPath, label)
	}
	if _, exists := dbMap["dsn"]; exists && dsn == "" {
		return nil, fmt.Errorf("%s %s.dsn 不能为空", tomlPath, label)
	}
	readDSNs, err := rawOptionalDSNList(dbMap, "read_dsns")
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}

	maxOpen, ok, err := rawOptionalInt(dbMap, "max_open_conns")
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	if !ok {
		maxOpen = 10
	}
	if maxOpen <= 0 {
		return nil, fmt.Errorf("%s %s.max_open_conns 必须为正整数", tomlPath, label)
	}
	maxIdle, ok, err := rawOptionalInt(dbMap, "max_idle_conns")
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	if !ok {
		maxIdle = 5
	}
	if maxIdle < 0 {
		return nil, fmt.Errorf("%s %s.max_idle_conns 不能为负数", tomlPath, label)
	}
	if maxIdle > maxOpen {
		return nil, fmt.Errorf("%s %s.max_idle_conns 不能大于 max_open_conns", tomlPath, label)
	}

	lifetime, err := rawOptionalDuration(dbMap, "conn_max_lifetime", "30m")
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	idleTime, err := rawOptionalDuration(dbMap, "conn_max_idle_time", "5m")
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	def, err := rawBool(dbMap, "default")
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	return &SiteDatabaseConfig{
		Driver:          driver,
		DSN:             dsn,
		ReadDSNs:        readDSNs,
		Default:         def,
		MaxOpenConns:    maxOpen,
		MaxIdleConns:    maxIdle,
		ConnMaxLifetime: lifetime,
		ConnMaxIdleTime: idleTime,
	}, nil
}

func rawOptionalDSNList(m map[string]any, key string) ([]string, error) {
	v, ok := m[key]
	if !ok || v == nil {
		return nil, nil
	}
	list, err := rawStrings(m, key)
	if err != nil {
		return nil, err
	}
	if len(list) == 0 {
		return nil, fmt.Errorf("%s 不能为空数组", key)
	}
	out := make([]string, 0, len(list))
	seen := make(map[string]bool, len(list))
	for _, rawDSN := range list {
		dsn, err := validateSecretText(rawDSN)
		if err != nil || dsn == "" {
			return nil, fmt.Errorf("%s 包含无效 DSN", key)
		}
		if seen[dsn] {
			return nil, fmt.Errorf("%s 包含重复 DSN", key)
		}
		seen[dsn] = true
		out = append(out, dsn)
	}
	return out, nil
}

func rawOptionalInt(m map[string]any, key string) (int, bool, error) {
	v, ok := m[key]
	if !ok || v == nil {
		return 0, false, nil
	}
	switch n := v.(type) {
	case int64:
		return int(n), true, nil
	case int:
		return n, true, nil
	default:
		return 0, false, fmt.Errorf("%s 必须是整数", key)
	}
}

func rawOptionalDuration(m map[string]any, key, def string) (string, error) {
	v, ok := m[key]
	if !ok || v == nil {
		return def, nil
	}
	s, ok := v.(string)
	if !ok {
		return "", fmt.Errorf("%s 必须是字符串", key)
	}
	s = strings.TrimSpace(s)
	if s == "" {
		return def, nil
	}
	d, err := time.ParseDuration(s)
	if err != nil || d < 0 {
		return "", fmt.Errorf("%s %q 无效（需为非负时长，如 30m）", key, s)
	}
	return s, nil
}

func rawString(m map[string]any, key string, required bool) (string, error) {
	v, ok := m[key]
	if !ok || v == nil {
		if required {
			return "", fmt.Errorf("缺少 %s", key)
		}
		return "", nil
	}
	s, ok := v.(string)
	if !ok {
		return "", fmt.Errorf("%s 必须是字符串", key)
	}
	s = strings.TrimSpace(s)
	if required && s == "" {
		return "", fmt.Errorf("%s 不能为空", key)
	}
	return s, nil
}

func rawBool(m map[string]any, key string) (bool, error) {
	v, ok := m[key]
	if !ok || v == nil {
		return false, nil
	}
	b, ok := v.(bool)
	if !ok {
		return false, fmt.Errorf("%s 必须是布尔值", key)
	}
	return b, nil
}

func rawStrings(m map[string]any, key string) ([]string, error) {
	v, ok := m[key]
	if !ok || v == nil {
		return nil, fmt.Errorf("缺少 %s", key)
	}
	switch list := v.(type) {
	case []string:
		return list, nil
	case []any:
		out := make([]string, 0, len(list))
		for _, item := range list {
			s, ok := item.(string)
			if !ok {
				return nil, fmt.Errorf("%s 必须是字符串数组", key)
			}
			out = append(out, s)
		}
		return out, nil
	default:
		return nil, fmt.Errorf("%s 必须是字符串数组", key)
	}
}

func validateBaseURL(raw string) error {
	if strings.HasSuffix(raw, "/") {
		return errors.New("不能以 / 结尾")
	}
	u, err := url.Parse(raw)
	if err != nil {
		return err
	}
	if (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return errors.New("仅支持 http:// 或 https:// 且需包含主机名")
	}
	if u.User != nil || u.Path != "" || u.RawQuery != "" || u.Fragment != "" {
		return errors.New("不能包含路径、查询或锚点")
	}
	return nil
}

func isSubpath(parent, child string) bool {
	rel, err := filepath.Rel(parent, child)
	if err != nil {
		return false
	}
	return rel == "." || (!strings.HasPrefix(rel, ".."+string(filepath.Separator)) && rel != "..")
}

func generateSite(siteDir, outDir string) error {
	siteDir = strings.TrimSpace(siteDir)
	outDir = strings.TrimSpace(outDir)
	if siteDir == "" || outDir == "" {
		return errors.New("站点源目录与输出目录不能为空")
	}
	absSite, err := filepath.Abs(siteDir)
	if err != nil {
		return err
	}
	absOut, err := filepath.Abs(outDir)
	if err != nil {
		return err
	}
	if absSite == absOut || isSubpath(absSite, absOut) || isSubpath(absOut, absSite) {
		return errors.New("输出目录不能与站点源目录相同或互为父子目录")
	}

	if _, err := loadSiteSource(absSite); err != nil {
		return err
	}
	indexInfo, err := os.Stat(filepath.Join(absSite, "index.js"))
	if err != nil || !indexInfo.Mode().IsRegular() {
		return fmt.Errorf("站点缺少根目录 index.js: %s", absSite)
	}

	parent := filepath.Dir(absOut)
	if err := os.MkdirAll(parent, 0o755); err != nil {
		return err
	}
	stage, err := os.MkdirTemp(parent, ".sitegen-*")
	if err != nil {
		return err
	}
	if err := os.Chmod(stage, 0o755); err != nil {
		return err
	}
	ok := false
	defer func() {
		if !ok {
			_ = os.RemoveAll(stage)
		}
	}()

	publicDir := filepath.Join(stage, "public")
	if err := os.MkdirAll(publicDir, 0o755); err != nil {
		return err
	}
	seenPublic := map[string]bool{}
	if err := copyTreeTo(filepath.Join(absSite, "static"), publicDir, "static", seenPublic); err != nil {
		return err
	}
	if err := copyTreeTo(filepath.Join(absSite, "public"), publicDir, "", seenPublic); err != nil {
		return err
	}
	if err := copyTemplates(filepath.Join(absSite, "templates"), filepath.Join(stage, "templates")); err != nil {
		return err
	}
	if err := copyJSModules(absSite, stage); err != nil {
		return err
	}
	siteTOML, err := os.ReadFile(filepath.Join(absSite, "site.toml"))
	if err != nil {
		return fmt.Errorf("读取站点配置 site.toml 失败: %w", err)
	}
	if err := os.WriteFile(filepath.Join(stage, "site.toml"), siteTOML, 0o644); err != nil {
		return err
	}

	var backup string
	if _, err := os.Stat(absOut); err == nil {
		backup = absOut + ".sitegen-old"
		_ = os.RemoveAll(backup)
		if err := os.Rename(absOut, backup); err != nil {
			return err
		}
	} else if !errors.Is(err, os.ErrNotExist) {
		return err
	}
	if err := os.Rename(stage, absOut); err != nil {
		if backup != "" {
			_ = os.Rename(backup, absOut)
		}
		return err
	}
	if backup != "" {
		_ = os.RemoveAll(backup)
	}
	_ = os.Chmod(absOut, 0o755)
	ok = true
	return nil
}

func copyTreeTo(srcDir, dstRoot, prefix string, seen map[string]bool) error {
	info, err := os.Lstat(srcDir)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
		return fmt.Errorf("静态源路径必须是普通目录: %s", srcDir)
	}
	return filepath.WalkDir(srcDir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(srcDir, p)
		if err != nil {
			return err
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		if info.Mode()&os.ModeSymlink != 0 || !info.Mode().IsRegular() {
			return fmt.Errorf("静态文件不能是符号链接或特殊文件: %s", filepath.ToSlash(rel))
		}
		relSlash := filepath.ToSlash(rel)
		outRel := relSlash
		if prefix != "" {
			outRel = path.Join(prefix, relSlash)
		}
		if seen[outRel] {
			return fmt.Errorf("静态输出路径冲突: public/%s", outRel)
		}
		seen[outRel] = true
		data, err := os.ReadFile(p)
		if err != nil {
			return err
		}
		dst := filepath.Join(dstRoot, filepath.FromSlash(outRel))
		if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
			return err
		}
		return os.WriteFile(dst, data, 0o644)
	})
}

func runtimePublicListingKey(siteDir string) string {
	return "<public-list>:" + filepath.Clean(siteDir)
}

func runtimePublicListingSnapshot(siteDir string) string {
	dir := filepath.Join(siteDir, "public")
	info, err := os.Lstat(dir)
	if errors.Is(err, os.ErrNotExist) {
		return "missing"
	}
	if err != nil {
		return "error"
	}
	if info.Mode()&os.ModeSymlink != 0 {
		return "symlink"
	}
	if !info.IsDir() {
		return "not-directory"
	}
	var entries []string
	walkErr := filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(dir, p)
		if err != nil {
			return err
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		entries = append(entries, fmt.Sprintf("%s|%d|%d", filepath.ToSlash(rel), info.ModTime().UnixNano(), info.Size()))
		return nil
	})
	if walkErr != nil {
		return "error"
	}
	sort.Strings(entries)
	return "list:" + strings.Join(entries, "\x1f")
}

func hashPublicDir(publicDir string) (string, error) {
	h := sha256.New()
	if info, err := os.Stat(publicDir); err == nil && info.IsDir() {
		type pubFile struct {
			rel  string
			data []byte
		}
		var files []pubFile
		err := filepath.WalkDir(publicDir, func(p string, d fs.DirEntry, err error) error {
			if err != nil {
				return err
			}
			if d.IsDir() {
				return nil
			}
			rel, err := filepath.Rel(publicDir, p)
			if err != nil {
				return err
			}
			data, err := os.ReadFile(p)
			if err != nil {
				return err
			}
			files = append(files, pubFile{rel: filepath.ToSlash(rel), data: data})
			return nil
		})
		if err != nil {
			return "", err
		}
		sort.Slice(files, func(i, j int) bool { return files[i].rel < files[j].rel })
		for _, f := range files {
			_, _ = h.Write([]byte(f.rel))
			_, _ = h.Write([]byte{0})
			_, _ = h.Write(f.data)
		}
	}
	return hex.EncodeToString(h.Sum(nil))[:10], nil
}

func copyTemplates(srcDir, dstDir string) error {
	info, err := os.Lstat(srcDir)
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		return err
	}
	if info.Mode()&os.ModeSymlink != 0 || !info.IsDir() {
		return fmt.Errorf("模板源路径必须是普通目录: %s", srcDir)
	}
	return filepath.WalkDir(srcDir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(srcDir, p)
		if err != nil {
			return err
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		if info.Mode()&os.ModeSymlink != 0 || !info.Mode().IsRegular() || !strings.HasSuffix(d.Name(), ".html") {
			return fmt.Errorf("模板目录只允许普通 .html 文件: %s", filepath.ToSlash(rel))
		}
		data, err := os.ReadFile(p)
		if err != nil {
			return err
		}
		dst := filepath.Join(dstDir, rel)
		if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
			return err
		}
		return os.WriteFile(dst, data, 0o644)
	})
}

func copyJSModules(siteDir, stageDir string) error {
	return filepath.WalkDir(siteDir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(siteDir, p)
		if err != nil {
			return err
		}
		if rel == "." {
			return nil
		}
		slash := filepath.ToSlash(rel)
		first := strings.Split(slash, "/")[0]
		if d.IsDir() {
			if first == "templates" || first == "static" || first == "public" {
				return filepath.SkipDir
			}
			return nil
		}
		if first == "templates" || first == "static" || first == "public" || !strings.HasSuffix(strings.ToLower(d.Name()), ".js") {
			return nil
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() {
			return fmt.Errorf("服务端 JS 不能是符号链接或特殊文件: %s", slash)
		}
		data, err := os.ReadFile(p)
		if err != nil {
			return err
		}
		dst := filepath.Join(stageDir, rel)
		if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
			return err
		}
		return os.WriteFile(dst, data, 0o644)
	})
}
