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

type SiteMeta struct {
	ID      string   `toml:"id"`
	Hosts   []string `toml:"hosts"`
	BaseURL string   `toml:"base_url"`
	Default bool     `toml:"default"`
}

type SiteDatabaseConfig struct {
	Driver          string   `json:"driver" toml:"driver"`
	DSNEnv          string   `json:"dsn_env" toml:"dsn_env"`
	ReadDSNEnvs     []string `json:"read_dsn_envs,omitempty" toml:"read_dsn_envs"`
	Default         bool     `json:"default,omitempty" toml:"default"`
	MaxOpenConns    int      `json:"max_open_conns" toml:"max_open_conns"`
	MaxIdleConns    int      `json:"max_idle_conns" toml:"max_idle_conns"`
	ConnMaxLifetime string   `json:"conn_max_lifetime" toml:"conn_max_lifetime"`
	ConnMaxIdleTime string   `json:"conn_max_idle_time" toml:"conn_max_idle_time"`
}

type SiteSource struct {
	Site      SiteMeta
	Data      map[string]any
	Databases map[string]*SiteDatabaseConfig
}

type SiteRuntimeMeta struct {
	ID           string                         `json:"id"`
	Hosts        []string                       `json:"hosts"`
	Default      bool                           `json:"default"`
	BaseURL      string                         `json:"base_url,omitempty"`
	AssetVersion string                         `json:"asset_version,omitempty"`
	Data         map[string]any                 `json:"data,omitempty"`
	Databases    map[string]*SiteDatabaseConfig `json:"databases,omitempty"`
	Database     *SiteDatabaseConfig            `json:"database,omitempty"`
}

var siteIDRe = regexp.MustCompile(`^[a-z0-9][a-z0-9_-]{0,31}$`)

var reservedPageFields = map[string]bool{
	"Title": true, "Desc": true, "Path": true, "Canonical": true, "BaseURL": true,
	"AssetVersion": true, "BodyClass": true, "JSONLD": true, "Year": true, "OGImage": true,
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
	for key := range siteRaw {
		switch key {
		case "id", "hosts", "base_url", "default":
		default:
			return nil, fmt.Errorf("%s [site] 包含未知字段 %q", tomlPath, key)
		}
	}
	id, err := rawString(siteRaw, "id", true)
	if err != nil || !siteIDRe.MatchString(id) {
		return nil, fmt.Errorf("%s [site].id 无效（需匹配 %s）", tomlPath, siteIDRe.String())
	}
	hostsRaw, err := rawStrings(siteRaw, "hosts")
	if err != nil || len(hostsRaw) == 0 {
		return nil, fmt.Errorf("%s [site].hosts 必须是非空字符串数组", tomlPath)
	}
	hosts := make([]string, 0, len(hostsRaw))
	seenHosts := map[string]bool{}
	for _, rawHost := range hostsRaw {
		host := strings.TrimSpace(rawHost)
		if strings.ContainsAny(host, ":/\\*?[]@") || strings.Contains(host, "://") {
			return nil, fmt.Errorf("%s [site].hosts 中的 %q 无效", tomlPath, rawHost)
		}
		normalized, err := normalizeCertDomain(host)
		if err != nil {
			return nil, fmt.Errorf("%s [site].hosts 中的 %q 无效: %w", tomlPath, rawHost, err)
		}
		if seenHosts[normalized] {
			return nil, fmt.Errorf("%s [site].hosts 中 %q 重复", tomlPath, normalized)
		}
		seenHosts[normalized] = true
		hosts = append(hosts, normalized)
	}
	baseURL, err := rawString(siteRaw, "base_url", true)
	if err != nil {
		return nil, fmt.Errorf("%s [site].base_url 缺失", tomlPath)
	}
	if err := validateBaseURL(baseURL); err != nil {
		return nil, fmt.Errorf("%s [site].base_url %q 无效: %w", tomlPath, baseURL, err)
	}
	defaultSite, err := rawBool(siteRaw, "default")
	if err != nil {
		return nil, fmt.Errorf("%s [site].default 必须是布尔值", tomlPath)
	}
	if _, exists := raw["pages"]; exists {
		return nil, fmt.Errorf("%s 不再支持 [[pages]]；请在站点 index.js 中注册路由并渲染模板", tomlPath)
	}

	databases, err := parseSiteDatabases(tomlPath, raw)
	if err != nil {
		return nil, err
	}

	data := make(map[string]any, len(raw))
	for key, value := range raw {
		if key == "site" || key == "database" || key == "databases" {
			continue
		}
		if reservedPageFields[key] {
			return nil, fmt.Errorf("%s 顶层字段 %q 与模板保留字段冲突", tomlPath, key)
		}
		data[key] = value
	}

	return &SiteSource{
		Site: SiteMeta{
			ID:      id,
			Hosts:   hosts,
			BaseURL: baseURL,
			Default: defaultSite,
		},
		Data:      data,
		Databases: databases,
	}, nil
}

var (
	databaseDSNEnvRe      = regexp.MustCompile(`^[A-Za-z_][A-Za-z0-9_]*$`)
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
		"driver": true, "dsn_env": true, "read_dsn_envs": true, "max_open_conns": true,
		"max_idle_conns": true, "conn_max_lifetime": true, "conn_max_idle_time": true,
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

	dsnEnv, err := rawString(dbMap, "dsn_env", false)
	if err != nil {
		return nil, fmt.Errorf("%s %s.%v", tomlPath, label, err)
	}
	if dsnEnv == "" {
		dsnEnv = "XINFU_DB_DSN"
	}
	if !databaseDSNEnvRe.MatchString(dsnEnv) {
		return nil, fmt.Errorf("%s %s.dsn_env %q 无效", tomlPath, label, dsnEnv)
	}

	readEnvs, err := rawOptionalEnvList(dbMap, "read_dsn_envs")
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
		DSNEnv:          dsnEnv,
		ReadDSNEnvs:     readEnvs,
		Default:         def,
		MaxOpenConns:    maxOpen,
		MaxIdleConns:    maxIdle,
		ConnMaxLifetime: lifetime,
		ConnMaxIdleTime: idleTime,
	}, nil
}

func rawOptionalEnvList(m map[string]any, key string) ([]string, error) {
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
	for _, rawEnv := range list {
		env := strings.TrimSpace(rawEnv)
		if !databaseDSNEnvRe.MatchString(env) {
			return nil, fmt.Errorf("%s 中的环境变量名 %q 无效", key, rawEnv)
		}
		if seen[env] {
			return nil, fmt.Errorf("%s 中的环境变量名 %q 重复", key, env)
		}
		seen[env] = true
		out = append(out, env)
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

	src, err := loadSiteSource(absSite)
	if err != nil {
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
	assetVersion, err := hashPublicDir(publicDir)
	if err != nil {
		return err
	}
	if err := copyTemplates(filepath.Join(absSite, "templates"), filepath.Join(stage, "templates")); err != nil {
		return err
	}
	if err := copyJSModules(absSite, stage); err != nil {
		return err
	}

	metaBytes, err := json.MarshalIndent(SiteRuntimeMeta{
		ID:           src.Site.ID,
		Hosts:        src.Site.Hosts,
		Default:      src.Site.Default,
		BaseURL:      src.Site.BaseURL,
		AssetVersion: assetVersion,
		Data:         src.Data,
		Databases:    src.Databases,
	}, "", "  ")
	if err != nil {
		return err
	}
	metaBytes = append(metaBytes, '\n')
	if err := os.WriteFile(filepath.Join(stage, "site.json"), metaBytes, 0o644); err != nil {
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
