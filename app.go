package main

import (
	"bytes"
	"compress/gzip"
	"crypto/sha256"
	"embed"
	"encoding/hex"
	"encoding/json"
	"encoding/xml"
	"fmt"
	"html/template"
	"io"
	"io/fs"
	"log/slog"
	"net/http"
	"net/url"
	"path"
	"strings"
	"time"
)

// Config holds runtime options for the site.
type Config struct {
	DataDir    string
	BaseURL    string
	Version    string
	TrustProxy bool
	Logger     *slog.Logger
}

// CompanyView is the registered company information exposed to templates.
type CompanyView struct {
	Name           string
	Parent         string
	Brand          string
	BrandEn        string
	CreditCode     string
	ICP            string
	ICPURL         string
	Type           string
	Person         string
	Established    string
	EstablishedISO string
	RegAuthority   string
	Address        string
	AddressPlain   string
	AddressShort   string
	Tagline        string
}

// PageData is the single view model shared by all page templates.
type PageData struct {
	Title         string
	Desc          string
	Path          string
	Canonical     string
	BaseURL       string
	AssetVersion  string
	BodyClass     string
	JSONLD        template.JS
	Year          int
	Company       CompanyView
	Services      []Service
	Steps         []Step
	Principles    []Principle
	Values        []Principle
	BrandChars    []ValueItem
	ScopeGroups   []ScopeGroup
	Licensed      []string
	ScopeRaw      string
	GeneralCount  int
	LicensedCount int
	Interests     []string
	MapURL        string
	OGImage       string
}

// App wires templates, embedded assets, storage and HTTP handlers together.
type App struct {
	cfg          Config
	log          *slog.Logger
	tpl          *template.Template
	staticFS     fs.FS
	assetVersion string
	company      CompanyView
	scopeGroups  []ScopeGroup
	store        *LeadStore
	limiter      *rateLimiter
	mux          *http.ServeMux
	interests    []string
}

// NewApp initialises the application from the embedded filesystem.
func NewApp(fsys embed.FS, cfg Config) (*App, error) {
	if cfg.Logger == nil {
		cfg.Logger = slog.Default()
	}
	cfg.DataDir = strings.TrimSpace(cfg.DataDir)
	if cfg.DataDir == "" {
		cfg.DataDir = "data"
	}
	cfg.BaseURL = strings.TrimRight(strings.TrimSpace(cfg.BaseURL), "/")
	if cfg.BaseURL != "" && !strings.HasPrefix(cfg.BaseURL, "http://") && !strings.HasPrefix(cfg.BaseURL, "https://") {
		return nil, fmt.Errorf("base-url 必须以 http:// 或 https:// 开头")
	}
	if cfg.Version == "" {
		cfg.Version = "dev"
	}

	tpl, err := template.New("site").ParseFS(fsys, "web/templates/*.html")
	if err != nil {
		return nil, fmt.Errorf("解析页面模板: %w", err)
	}
	staticFS, err := fs.Sub(fsys, "web/static")
	if err != nil {
		return nil, fmt.Errorf("读取静态资源: %w", err)
	}
	assetVersion, err := hashStatic(staticFS)
	if err != nil {
		return nil, fmt.Errorf("计算静态资源指纹: %w", err)
	}
	store, err := NewLeadStore(cfg.DataDir)
	if err != nil {
		return nil, fmt.Errorf("初始化留言存储: %w", err)
	}

	app := &App{
		cfg:          cfg,
		log:          cfg.Logger,
		tpl:          tpl,
		staticFS:     staticFS,
		assetVersion: assetVersion,
		store:        store,
		limiter:      newRateLimiter(12, 10*time.Minute),
		interests:    interestOptions(),
		scopeGroups:  buildScopeGroups(),
		company: CompanyView{
			Name:           CompanyName,
			Parent:         ParentCompany,
			Brand:          BrandName,
			BrandEn:        BrandEn,
			CreditCode:     CreditCode,
			ICP:            ICPNumber,
			ICPURL:         ICPURL,
			Type:           CompanyType,
			Person:         PersonInCharge,
			Established:    EstablishedDate,
			EstablishedISO: EstablishedISO,
			RegAuthority:   RegAuthority,
			Address:        Address,
			AddressPlain:   AddressPlain,
			AddressShort:   AddressShort,
			Tagline:        Tagline,
		},
	}
	app.mux = app.routes()
	return app, nil
}

// AssetVersion returns the content fingerprint used for cache busting.
func (a *App) AssetVersion() string { return a.assetVersion }

// Handler returns the fully wrapped HTTP handler.
func (a *App) Handler() http.Handler {
	return securityHeaders(gzipHandler(httpsRedirectHandler(a.mux, a.cfg.BaseURL), a.log))
}

func firstHeaderToken(raw string) string {
	return strings.TrimSpace(strings.Split(raw, ",")[0])
}

// httpsRedirectHandler sends plain-HTTP proxy requests to the canonical HTTPS URL.
func httpsRedirectHandler(next http.Handler, baseURL string) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(strings.ToLower(baseURL), "https://") &&
			r.URL.Path != "/api/healthz" &&
			strings.EqualFold(firstHeaderToken(r.Header.Get("X-Forwarded-Proto")), "http") {
			target := baseURL + r.URL.RequestURI()
			code := http.StatusMovedPermanently
			if r.Method != http.MethodGet && r.Method != http.MethodHead {
				code = http.StatusPermanentRedirect
			}
			http.Redirect(w, r, target, code)
			return
		}
		next.ServeHTTP(w, r)
	})
}

func (a *App) withHTTPSRedirect(next http.Handler) http.Handler {
	return httpsRedirectHandler(next, a.cfg.BaseURL)
}

func (a *App) routes() *http.ServeMux {
	mux := http.NewServeMux()
	mux.Handle("GET /static/", http.StripPrefix("/static/", a.staticHandler()))
	mux.HandleFunc("GET /{$}", a.handlePage("home.html", "/"))
	mux.HandleFunc("GET /services", a.handlePage("services.html", "/services"))
	mux.HandleFunc("GET /about", a.handlePage("about.html", "/about"))
	mux.HandleFunc("GET /scope", a.handlePage("scope.html", "/scope"))
	mux.HandleFunc("GET /contact", a.handlePage("contact.html", "/contact"))
	mux.HandleFunc("GET /privacy", a.handlePage("privacy.html", "/privacy"))
	mux.HandleFunc("GET /robots.txt", a.handleRobots)
	mux.HandleFunc("GET /sitemap.xml", a.handleSitemap)
	mux.HandleFunc("GET /favicon.ico", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, "/static/img/favicon-32.png", http.StatusMovedPermanently)
	})
	mux.HandleFunc("GET /api/healthz", a.handleHealth)
	mux.HandleFunc("POST /api/contact", a.handleContact)
	mux.HandleFunc("GET /api/contact", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Allow", "POST")
		writeJSON(w, http.StatusMethodNotAllowed, apiErrorBody{OK: false, Error: "请使用 POST 方法提交表单。"})
	})
	mux.HandleFunc("GET /", a.handleNotFound)
	return mux
}

func (a *App) handlePage(templateName, pagePath string) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		a.render(w, r, templateName, a.buildPage(r, pagePath), http.StatusOK)
	}
}

func (a *App) handleNotFound(w http.ResponseWriter, r *http.Request) {
	a.render(w, r, "404.html", a.buildPage(r, "/404"), http.StatusNotFound)
}

func (a *App) buildPage(r *http.Request, pagePath string) PageData {
	base := a.baseURL(r)
	ogImage := base + "/static/img/og-cover.png"

	var title, desc, bodyClass, canonical string
	switch pagePath {
	case "/":
		title = "馨抚科技 · 让技术有温度，让增长有回响 | 贵阳企业数字化服务"
		desc = "贵州馨抚网络科技有限公司贵阳第二分公司（馨抚科技）立足贵阳南明，提供软件开发、系统集成、数据服务、信息技术咨询、数字营销、数字文创、企业咨询培训与会展策划服务。"
		bodyClass = "page-home"
		canonical = base + "/"
	case "/services":
		title = "服务矩阵 · 馨抚科技"
		desc = "馨抚科技六大服务方向：软件定制与系统集成、数据服务与技术咨询、数字营销与广告传播、数字文创与内容服务、企业咨询与教育培训、会展活动与综合策划。"
		bodyClass = "page-services"
		canonical = base + "/services"
	case "/about":
		title = "关于我们 · 馨抚科技"
		desc = "了解贵州馨抚网络科技有限公司贵阳第二分公司：公司简介、品牌理念、价值观与营业执照登记信息。"
		bodyClass = "page-about"
		canonical = base + "/about"
	case "/scope":
		title = "经营范围 · 馨抚科技"
		desc = "贵州馨抚网络科技有限公司贵阳第二分公司完整经营范围：24 项一般项目与 6 项许可项目登记原文及分类说明。"
		bodyClass = "page-scope"
		canonical = base + "/scope"
	case "/contact":
		title = "联系我们 · 馨抚科技"
		desc = "联系馨抚科技：办公地址位于贵阳市南明区太慈桥街道中国铁建国际城，在线提交项目需求，我们会尽快与您联系。"
		bodyClass = "page-contact"
		canonical = base + "/contact"
	case "/privacy":
		title = "隐私说明 · 馨抚科技"
		desc = "馨抚科技官网隐私说明：了解我们在您提交咨询表单时如何收集、使用和保护您的个人信息。"
		bodyClass = "page-privacy"
		canonical = base + "/privacy"
	default:
		title = "页面未找到 · 馨抚科技"
		desc = "您访问的页面不存在或已被移动。"
		bodyClass = "page-404"
	}

	return PageData{
		Title:         title,
		Desc:          desc,
		Path:          pagePath,
		Canonical:     canonical,
		BaseURL:       base,
		AssetVersion:  a.assetVersion,
		BodyClass:     bodyClass,
		JSONLD:        a.organizationJSONLD(base, ogImage),
		Year:          time.Now().Year(),
		Company:       a.company,
		Services:      services,
		Steps:         processSteps,
		Principles:    principles,
		Values:        values,
		BrandChars:    brandChars,
		ScopeGroups:   a.scopeGroups,
		Licensed:      licensedScope,
		ScopeRaw:      ScopeRaw,
		GeneralCount:  generalScopeCount(),
		LicensedCount: len(licensedScope),
		Interests:     a.interests,
		MapURL:        "https://uri.amap.com/search?keyword=" + url.QueryEscape(AddressPlain) + "&city=" + url.QueryEscape("贵阳") + "&view=map&callnative=0",
		OGImage:       ogImage,
	}
}

func (a *App) organizationJSONLD(base, ogImage string) template.JS {
	doc := map[string]any{
		"@context":      "https://schema.org",
		"@type":         "Organization",
		"name":          CompanyName,
		"alternateName": BrandName,
		"url":           base + "/",
		"logo":          base + "/static/img/apple-touch-icon.png",
		"image":         ogImage,
		"description":   "立足贵阳南明的企业数字化与品牌服务商，提供软件开发、系统集成、数据服务、信息技术咨询、数字营销、数字文创、企业咨询培训与会展策划服务。",
		"foundingDate":  EstablishedISO,
		"identifier":    CreditCode,
		"parentOrganization": map[string]any{
			"@type": "Organization",
			"name":  ParentCompany,
		},
		"address": map[string]any{
			"@type":           "PostalAddress",
			"streetAddress":   "太慈桥街道太慈桥车水路11号中国铁建国际城A2组团地下室负1层24号",
			"addressLocality": "贵阳市",
			"addressRegion":   "贵州省",
			"addressCountry":  "CN",
		},
	}
	b, err := json.Marshal(doc)
	if err != nil {
		return ""
	}
	return template.JS(b)
}

func (a *App) baseURL(r *http.Request) string {
	if a.cfg.BaseURL != "" {
		return a.cfg.BaseURL
	}
	scheme := "http"
	if r.TLS != nil {
		scheme = "https"
	}
	if fp := strings.TrimSpace(strings.Split(r.Header.Get("X-Forwarded-Proto"), ",")[0]); fp == "https" || fp == "http" {
		scheme = fp
	}
	host := strings.TrimSpace(r.Host)
	if host == "" {
		host = "localhost:8080"
	}
	return scheme + "://" + host
}

func (a *App) render(w http.ResponseWriter, r *http.Request, name string, data PageData, status int) {
	var buf bytes.Buffer
	if err := a.tpl.ExecuteTemplate(&buf, name, data); err != nil {
		a.log.Error("页面渲染失败", "template", name, "path", r.URL.Path, "err", err)
		http.Error(w, "页面暂时无法访问，请稍后重试。", http.StatusInternalServerError)
		return
	}
	h := w.Header()
	h.Set("Content-Type", "text/html; charset=utf-8")
	h.Set("Cache-Control", "no-cache")
	w.WriteHeader(status)
	if r.Method != http.MethodHead {
		_, _ = w.Write(buf.Bytes())
	}
}

func (a *App) staticHandler() http.Handler {
	fileServer := http.FileServer(http.FS(a.staticFS))
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if strings.HasSuffix(r.URL.Path, "/") {
			http.NotFound(w, r)
			return
		}
		ext := strings.ToLower(path.Ext(r.URL.Path))
		if v, ok := staticContentTypes[ext]; ok {
			w.Header().Set("Content-Type", v)
		}
		switch ext {
		case ".css", ".js":
			// CSS/JS URLs carry a content hash query (?v=...), so they can be cached aggressively.
			w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
		default:
			w.Header().Set("Cache-Control", "public, max-age=604800")
		}
		fileServer.ServeHTTP(w, r)
	})
}

var staticContentTypes = map[string]string{
	".css":   "text/css; charset=utf-8",
	".js":    "text/javascript; charset=utf-8",
	".svg":   "image/svg+xml",
	".png":   "image/png",
	".jpg":   "image/jpeg",
	".jpeg":  "image/jpeg",
	".webp":  "image/webp",
	".ico":   "image/x-icon",
	".woff2": "font/woff2",
	".json":  "application/json; charset=utf-8",
	".txt":   "text/plain; charset=utf-8",
	".xml":   "application/xml; charset=utf-8",
	".html":  "text/html; charset=utf-8",
}

func hashStatic(fsys fs.FS) (string, error) {
	h := sha256.New()
	err := fs.WalkDir(fsys, ".", func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		f, err := fsys.Open(p)
		if err != nil {
			return err
		}
		defer f.Close()
		_, _ = io.WriteString(h, p)
		_, _ = io.WriteString(h, "\x00")
		_, err = io.Copy(h, f)
		return err
	})
	if err != nil {
		return "", err
	}
	return hex.EncodeToString(h.Sum(nil))[:10], nil
}

func (a *App) handleRobots(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Content-Type", "text/plain; charset=utf-8")
	w.Header().Set("Cache-Control", "public, max-age=3600")
	fmt.Fprintf(w, "User-agent: *\nAllow: /\nDisallow: /api/\n\nSitemap: %s/sitemap.xml\n", a.baseURL(r))
}

func (a *App) handleSitemap(w http.ResponseWriter, r *http.Request) {
	base := a.baseURL(r)
	lastmod := time.Now().Format("2006-01-02")
	paths := []string{"/", "/services", "/about", "/scope", "/contact", "/privacy"}

	var b strings.Builder
	b.WriteString("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")
	b.WriteString("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n")
	for _, p := range paths {
		loc := base + p
		b.WriteString("  <url><loc>")
		_ = xml.EscapeText(&b, []byte(loc))
		b.WriteString("</loc><lastmod>")
		b.WriteString(lastmod)
		b.WriteString("</lastmod></url>\n")
	}
	b.WriteString("</urlset>\n")

	w.Header().Set("Content-Type", "application/xml; charset=utf-8")
	w.Header().Set("Cache-Control", "public, max-age=3600")
	_, _ = io.WriteString(w, b.String())
}

func (a *App) handleHealth(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, map[string]any{
		"ok":      true,
		"service": "xinfu-site",
		"version": a.cfg.Version,
		"time":    time.Now().Format(time.RFC3339),
	})
}

func securityHeaders(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		h := w.Header()
		h.Set("X-Content-Type-Options", "nosniff")
		h.Set("X-Frame-Options", "DENY")
		h.Set("Referrer-Policy", "strict-origin-when-cross-origin")
		h.Set("Permissions-Policy", "camera=(), microphone=(), geolocation=()")
		h.Set("Content-Security-Policy", "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; font-src 'self'; connect-src 'self'; media-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'")
		next.ServeHTTP(w, r)
	})
}

func (a *App) withSecurity(next http.Handler) http.Handler {
	return securityHeaders(next)
}

type gzipResponseWriter struct {
	http.ResponseWriter
	gz          *gzip.Writer
	wroteHeader bool
	compress    bool
}

func (g *gzipResponseWriter) WriteHeader(status int) {
	if g.wroteHeader {
		return
	}
	g.wroteHeader = true
	h := g.Header()
	h.Add("Vary", "Accept-Encoding")
	if status >= 200 && status != http.StatusNoContent && status != http.StatusNotModified &&
		h.Get("Content-Encoding") == "" && isCompressible(h.Get("Content-Type")) {
		g.compress = true
		g.gz = gzip.NewWriter(g.ResponseWriter)
		h.Del("Content-Length")
		h.Set("Content-Encoding", "gzip")
	}
	g.ResponseWriter.WriteHeader(status)
}

func (g *gzipResponseWriter) Write(p []byte) (int, error) {
	if !g.wroteHeader {
		if g.Header().Get("Content-Type") == "" {
			g.Header().Set("Content-Type", http.DetectContentType(p))
		}
		g.WriteHeader(http.StatusOK)
	}
	if g.compress {
		return g.gz.Write(p)
	}
	return g.ResponseWriter.Write(p)
}

func (g *gzipResponseWriter) Close() error {
	if g.gz != nil {
		return g.gz.Close()
	}
	return nil
}

func (g *gzipResponseWriter) Unwrap() http.ResponseWriter { return g.ResponseWriter }

func gzipHandler(next http.Handler, log *slog.Logger) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodHead || r.Header.Get("Upgrade") != "" || !strings.Contains(r.Header.Get("Accept-Encoding"), "gzip") {
			next.ServeHTTP(w, r)
			return
		}
		gw := &gzipResponseWriter{ResponseWriter: w}
		next.ServeHTTP(gw, r)
		if err := gw.Close(); err != nil {
			if log != nil {
				log.Warn("gzip 关闭失败", "err", err)
			}
		}
	})
}

func (a *App) withGzip(next http.Handler) http.Handler {
	return gzipHandler(next, a.log)
}

func isCompressible(contentType string) bool {
	ct := strings.ToLower(strings.TrimSpace(strings.Split(contentType, ";")[0]))
	switch ct {
	case "text/html", "text/css", "text/plain", "text/javascript", "application/javascript",
		"application/json", "application/xml", "text/xml", "image/svg+xml":
		return true
	}
	return false
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	enc := json.NewEncoder(w)
	enc.SetEscapeHTML(false)
	_ = enc.Encode(v)
}
