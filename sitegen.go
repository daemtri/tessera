package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"encoding/xml"
	"errors"
	"fmt"
	"html/template"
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

type SitePage struct {
	Path        string `toml:"path"`
	Template    string `toml:"template"`
	Title       string `toml:"title"`
	Description string `toml:"description"`
	BodyClass   string `toml:"body_class"`
	JSONLD      string `toml:"jsonld"`
}

type SiteSource struct {
	Site  SiteMeta
	Pages []SitePage
	Data  map[string]any
}

type SiteRuntimeMeta struct {
	ID      string   `json:"id"`
	Hosts   []string `json:"hosts"`
	Default bool     `json:"default"`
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

	pagesRaw, ok := raw["pages"].([]map[string]any)
	if !ok || len(pagesRaw) == 0 {
		return nil, fmt.Errorf("%s 至少需要一个 [[pages]]", tomlPath)
	}
	pages := make([]SitePage, 0, len(pagesRaw))
	seenPaths := map[string]bool{}
	for idx, pageRaw := range pagesRaw {
		for key := range pageRaw {
			switch key {
			case "path", "template", "title", "description", "body_class", "jsonld":
			default:
				return nil, fmt.Errorf("%s [[pages]] 第 %d 项包含未知字段 %q", tomlPath, idx+1, key)
			}
		}
		pagePath, err := rawString(pageRaw, "path", true)
		if err != nil {
			return nil, fmt.Errorf("%s [[pages]] 第 %d 项缺少 path", tomlPath, idx+1)
		}
		if err := validatePagePath(pagePath); err != nil {
			return nil, fmt.Errorf("%s [[pages]] 第 %d 项 path %q 无效: %w", tomlPath, idx+1, pagePath, err)
		}
		if seenPaths[pagePath] {
			return nil, fmt.Errorf("%s [[pages]] path %q 重复", tomlPath, pagePath)
		}
		seenPaths[pagePath] = true
		templateName, _ := rawString(pageRaw, "template", false)
		if templateName == "" || !strings.HasSuffix(templateName, ".html") || strings.ContainsAny(templateName, "/\\") || strings.Contains(templateName, "..") {
			return nil, fmt.Errorf("%s [[pages]] path %q 的 template 无效", tomlPath, pagePath)
		}
		templatePath := filepath.Join(siteDir, "templates", templateName)
		if info, err := os.Stat(templatePath); err != nil || info.IsDir() {
			return nil, fmt.Errorf("%s [[pages]] path %q 的模板 %q 不存在", tomlPath, pagePath, templateName)
		}
		title, _ := rawString(pageRaw, "title", false)
		description, _ := rawString(pageRaw, "description", false)
		bodyClass, _ := rawString(pageRaw, "body_class", false)
		if title == "" || description == "" || bodyClass == "" {
			return nil, fmt.Errorf("%s [[pages]] path %q 需要填写 title/description/body_class", tomlPath, pagePath)
		}
		jsonld, _ := rawString(pageRaw, "jsonld", false)
		pages = append(pages, SitePage{
			Path:        pagePath,
			Template:    templateName,
			Title:       title,
			Description: description,
			BodyClass:   bodyClass,
			JSONLD:      jsonld,
		})
	}

	data := make(map[string]any, len(raw))
	for key, value := range raw {
		if key == "site" || key == "pages" {
			continue
		}
		if reservedPageFields[key] {
			return nil, fmt.Errorf("%s 顶层字段 %q 与生成器保留字段冲突", tomlPath, key)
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
		Pages: pages,
		Data:  data,
	}, nil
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

func validatePagePath(p string) error {
	if p == "" || !strings.HasPrefix(p, "/") {
		return errors.New("必须以 / 开头")
	}
	if p == "/api" || strings.HasPrefix(p, "/api/") {
		return errors.New("/api 路径保留给服务端接口")
	}
	if strings.Contains(p, "..") || strings.ContainsAny(p, "\\\x00?#") {
		return errors.New("包含非法字符")
	}
	if p != "/" && strings.HasSuffix(p, "/") {
		return errors.New("非根路径不能以 / 结尾")
	}
	if path.Clean(p) != p {
		return errors.New("路径未规范化")
	}
	return nil
}

func pageOutputPath(pagePath string) string {
	switch pagePath {
	case "/":
		return "index.html"
	case "/404":
		return "404.html"
	default:
		return strings.TrimPrefix(pagePath, "/") + "/index.html"
	}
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

	tplFiles, err := filepath.Glob(filepath.Join(absSite, "templates", "*.html"))
	if err != nil {
		return err
	}
	if len(tplFiles) == 0 {
		return fmt.Errorf("%s 下没有模板文件", filepath.Join(absSite, "templates"))
	}
	tpl, err := template.New("site").ParseFiles(tplFiles...)
	if err != nil {
		return fmt.Errorf("解析模板: %w", err)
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
	assetVersion, err := copyStaticAndHash(filepath.Join(absSite, "static"), filepath.Join(publicDir, "static"))
	if err != nil {
		return err
	}
	if err := copyJSModules(absSite, stage); err != nil {
		return err
	}

	now := time.Now()
	base := src.Site.BaseURL
	ogImage := base + "/static/img/og-cover.png"
	for _, page := range src.Pages {
		data := make(map[string]any, len(src.Data)+10)
		for k, v := range src.Data {
			data[k] = v
		}
		data["Title"] = page.Title
		data["Desc"] = page.Description
		data["Path"] = page.Path
		data["Canonical"] = base + page.Path
		data["BaseURL"] = base
		data["AssetVersion"] = assetVersion
		data["BodyClass"] = page.BodyClass
		data["JSONLD"] = template.JS(page.JSONLD)
		data["Year"] = now.Year()
		data["OGImage"] = ogImage

		var buf bytes.Buffer
		if err := tpl.ExecuteTemplate(&buf, page.Template, data); err != nil {
			return fmt.Errorf("渲染页面 %s（模板 %s）: %w", page.Path, page.Template, err)
		}
		outPath := filepath.Join(publicDir, filepath.FromSlash(pageOutputPath(page.Path)))
		if err := os.MkdirAll(filepath.Dir(outPath), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(outPath, buf.Bytes(), 0o644); err != nil {
			return err
		}
	}

	if err := writeSitemapAndRobots(publicDir, src, now); err != nil {
		return err
	}
	metaBytes, err := json.MarshalIndent(SiteRuntimeMeta{
		ID:      src.Site.ID,
		Hosts:   src.Site.Hosts,
		Default: src.Site.Default,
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

func copyStaticAndHash(srcDir, dstDir string) (string, error) {
	info, err := os.Stat(srcDir)
	if err != nil || !info.IsDir() {
		return "", fmt.Errorf("站点静态目录 %s 不存在", srcDir)
	}
	type staticFile struct {
		rel  string
		abs  string
		data []byte
	}
	var files []staticFile
	err = filepath.WalkDir(srcDir, func(p string, d fs.DirEntry, err error) error {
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
		data, err := os.ReadFile(p)
		if err != nil {
			return err
		}
		files = append(files, staticFile{rel: filepath.ToSlash(rel), abs: p, data: data})
		return nil
	})
	if err != nil {
		return "", err
	}
	sort.Slice(files, func(i, j int) bool { return files[i].rel < files[j].rel })
	h := sha256.New()
	for _, f := range files {
		_, _ = h.Write([]byte(f.rel))
		_, _ = h.Write([]byte{0})
		_, _ = h.Write(f.data)
		dst := filepath.Join(dstDir, filepath.FromSlash(f.rel))
		if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
			return "", err
		}
		if err := os.WriteFile(dst, f.data, 0o644); err != nil {
			return "", err
		}
	}
	return hex.EncodeToString(h.Sum(nil))[:10], nil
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
			if first == "templates" || first == "static" {
				return filepath.SkipDir
			}
			return nil
		}
		if first == "templates" || first == "static" || !strings.HasSuffix(strings.ToLower(d.Name()), ".js") {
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

func writeSitemapAndRobots(publicDir string, src *SiteSource, now time.Time) error {
	var b strings.Builder
	b.WriteString("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")
	b.WriteString("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n")
	lastmod := now.Format("2006-01-02")
	for _, page := range src.Pages {
		if page.Path == "/404" {
			continue
		}
		loc := src.Site.BaseURL + page.Path
		b.WriteString("  <url><loc>")
		_ = xml.EscapeText(&b, []byte(loc))
		b.WriteString("</loc><lastmod>")
		b.WriteString(lastmod)
		b.WriteString("</lastmod></url>\n")
	}
	b.WriteString("</urlset>\n")
	if err := os.WriteFile(filepath.Join(publicDir, "sitemap.xml"), []byte(b.String()), 0o644); err != nil {
		return err
	}
	robots := fmt.Sprintf("User-agent: *\nAllow: /\nDisallow: /api/\n\nSitemap: %s/sitemap.xml\n", src.Site.BaseURL)
	return os.WriteFile(filepath.Join(publicDir, "robots.txt"), []byte(robots), 0o644)
}
