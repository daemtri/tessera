package main

import (
	"encoding/json"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"time"
)

type ServerConfig struct {
	BaseURL    string
	TrustProxy bool
	Version    string
	SitesRoot  string
	Logger     *slog.Logger
}

type SiteServer struct {
	cfg      ServerConfig
	log      *slog.Logger
	registry *siteRegistry
	js       *jsServer
}

type staticSite struct {
	meta   SiteRuntimeMeta
	dir    string
	public string
	server string
}

func NewSiteServer(cfg ServerConfig) *SiteServer {
	if cfg.Logger == nil {
		cfg.Logger = slog.Default()
	}
	root := strings.TrimSpace(cfg.SitesRoot)
	if root == "" {
		root = "sites"
	}
	if abs, err := filepath.Abs(root); err == nil {
		root = abs
	}
	cfg.SitesRoot = root
	reg := &siteRegistry{
		root:   root,
		log:    cfg.Logger,
		byHost: map[string]*staticSite{},
		sites:  map[string]*staticSite{},
	}
	reg.reload()
	return &SiteServer{cfg: cfg, log: cfg.Logger, registry: reg, js: newJSServer(cfg.Logger)}
}

func (s *SiteServer) Handler() http.Handler {
	return securityHeaders(gzipHandler(httpsRedirectHandler(http.HandlerFunc(s.route), s.cfg.BaseURL), s.log))
}

func (s *SiteServer) route(w http.ResponseWriter, r *http.Request) {
	p := r.URL.Path
	if p == "/api/healthz" {
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			w.Header().Set("Allow", "GET, HEAD")
			writeJSON(w, http.StatusMethodNotAllowed, map[string]any{"ok": false, "error": "请使用 GET 方法。"})
			return
		}
		writeJSON(w, http.StatusOK, map[string]any{
			"ok":      true,
			"service": "xinfu-site",
			"version": s.cfg.Version,
			"time":    time.Now().Format(time.RFC3339),
		})
		return
	}

	site := s.registry.match(normalizeRequestHost(r.Host))
	if isAPIPath(p) {
		if site == nil {
			writeAPIError(w, http.StatusNotFound, "接口不存在")
			return
		}
		s.js.ServeAPI(w, r, site)
		return
	}
	if site == nil {
		http.NotFound(w, r)
		return
	}
	s.serveStatic(site, w, r)
}

func isAPIPath(p string) bool {
	return p == "/api" || strings.HasPrefix(p, "/api/")
}

type siteRegistry struct {
	mu     sync.RWMutex
	root   string
	log    *slog.Logger
	byHost map[string]*staticSite
	sites  map[string]*staticSite
	def    *staticSite
}

func (r *siteRegistry) reload() {
	r.mu.Lock()
	defer r.mu.Unlock()
	entries, err := os.ReadDir(r.root)
	if err != nil {
		r.log.Error("扫描站点目录失败", "root", r.root, "err", err)
		return
	}
	newByHost := make(map[string]*staticSite)
	newSites := make(map[string]*staticSite)
	var newDef *staticSite
	for _, entry := range entries {
		if !entry.IsDir() {
			continue
		}
		siteDir := filepath.Join(r.root, entry.Name())
		raw, err := os.ReadFile(filepath.Join(siteDir, "site.json"))
		if err != nil {
			r.log.Error("读取站点元数据失败", "site", entry.Name(), "err", err)
			continue
		}
		var meta SiteRuntimeMeta
		if err := json.Unmarshal(raw, &meta); err != nil {
			r.log.Error("解析站点元数据失败", "site", entry.Name(), "err", err)
			continue
		}
		if strings.TrimSpace(meta.ID) == "" {
			meta.ID = entry.Name()
		}
		publicDir := filepath.Join(siteDir, "public")
		if info, err := os.Stat(publicDir); err != nil || !info.IsDir() {
			r.log.Error("站点缺少 public 目录", "site", meta.ID)
			continue
		}
		absDir, err := filepath.Abs(siteDir)
		if err != nil {
			r.log.Error("解析站点目录失败", "site", meta.ID, "err", err)
			continue
		}
		site := &staticSite{
			meta:   meta,
			dir:    absDir,
			public: filepath.Join(absDir, "public"),
			server: filepath.Join(absDir, "server"),
		}
		for _, rawHost := range meta.Hosts {
			host, err := normalizeCertDomain(strings.TrimSpace(rawHost))
			if err != nil {
				r.log.Error("站点 Host 无效", "site", meta.ID, "host", rawHost, "err", err)
				continue
			}
			if existing, ok := newByHost[host]; ok {
				r.log.Error("站点 Host 重复，忽略后者", "host", host, "first", existing.meta.ID, "second", meta.ID)
				continue
			}
			newByHost[host] = site
		}
		if meta.Default {
			if newDef != nil {
				r.log.Error("多个默认站点，忽略后者", "first", newDef.meta.ID, "second", meta.ID)
			} else {
				newDef = site
			}
		}
		newSites[meta.ID] = site
	}
	r.byHost = newByHost
	r.sites = newSites
	r.def = newDef
}

func (r *siteRegistry) match(host string) *staticSite {
	r.mu.RLock()
	site := r.byHost[host]
	r.mu.RUnlock()
	if site != nil {
		return site
	}
	r.reload()
	r.mu.RLock()
	defer r.mu.RUnlock()
	if site = r.byHost[host]; site != nil {
		return site
	}
	return r.def
}

func normalizeRequestHost(hostport string) string {
	h := strings.TrimSpace(hostport)
	if h == "" {
		return ""
	}
	if host, _, err := net.SplitHostPort(h); err == nil {
		h = host
	} else if i := strings.LastIndex(h, ":"); i >= 0 && !strings.Contains(h, "]") {
		if _, err := strconv.Atoi(h[i+1:]); err == nil {
			h = h[:i]
		}
	}
	h = strings.TrimSuffix(strings.TrimSpace(h), ".")
	h = strings.TrimPrefix(h, "[")
	h = strings.TrimSuffix(h, "]")
	return strings.ToLower(h)
}

func isWithinDir(dir, file string) bool {
	rel, err := filepath.Rel(dir, file)
	if err != nil || filepath.IsAbs(rel) {
		return false
	}
	return rel != ".." && !strings.HasPrefix(rel, ".."+string(filepath.Separator))
}

func resolveStaticFile(publicDir, urlPath string) (string, bool) {
	if publicDir == "" || strings.ContainsAny(urlPath, "\\\x00") {
		return "", false
	}
	if urlPath == "" {
		urlPath = "/"
	}
	if !strings.HasPrefix(urlPath, "/") {
		urlPath = "/" + urlPath
	}
	for _, seg := range strings.Split(urlPath, "/") {
		if seg == ".." {
			return "", false
		}
	}
	cleaned := path.Clean(urlPath)
	publicAbs, err := filepath.Abs(publicDir)
	if err != nil {
		return "", false
	}
	rel := strings.TrimPrefix(cleaned, "/")
	var candidates []string
	if rel == "" {
		candidates = []string{"index.html"}
	} else if strings.HasSuffix(urlPath, "/") {
		candidates = []string{rel + "/index.html"}
	} else {
		candidates = []string{rel, rel + "/index.html"}
	}
	for _, candidate := range candidates {
		full := filepath.Join(publicAbs, filepath.FromSlash(candidate))
		if !isWithinDir(publicAbs, full) {
			continue
		}
		info, err := os.Stat(full)
		if err == nil && info.Mode().IsRegular() {
			return full, true
		}
	}
	return "", false
}

func staticCacheControl(ext string) string {
	switch ext {
	case ".html":
		return "no-cache"
	case ".css", ".js":
		return "public, max-age=31536000, immutable"
	case ".xml", ".txt":
		return "public, max-age=3600"
	default:
		return "public, max-age=604800"
	}
}

func (s *SiteServer) serveStatic(site *staticSite, w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		w.Header().Set("Allow", "GET, HEAD")
		http.Error(w, "Method Not Allowed", http.StatusMethodNotAllowed)
		return
	}
	filePath, ok := resolveStaticFile(site.public, r.URL.Path)
	if !ok {
		s.serveNotFound(site, w, r)
		return
	}
	f, err := os.Open(filePath)
	if err != nil {
		s.serveNotFound(site, w, r)
		return
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		s.serveNotFound(site, w, r)
		return
	}
	ext := strings.ToLower(filepath.Ext(filePath))
	if ct, ok := staticContentTypes[ext]; ok {
		w.Header().Set("Content-Type", ct)
	}
	w.Header().Set("Cache-Control", staticCacheControl(ext))
	http.ServeContent(w, r, info.Name(), info.ModTime(), f)
}

func (s *SiteServer) serveNotFound(site *staticSite, w http.ResponseWriter, r *http.Request) {
	data, err := os.ReadFile(filepath.Join(site.public, "404.html"))
	if err != nil {
		http.NotFound(w, r)
		return
	}
	w.Header().Set("Content-Type", "text/html; charset=utf-8")
	w.Header().Set("Cache-Control", "no-cache")
	w.WriteHeader(http.StatusNotFound)
	if r.Method != http.MethodHead {
		_, _ = w.Write(data)
	}
}

func writeAPIError(w http.ResponseWriter, status int, message string) {
	writeJSON(w, status, map[string]any{"ok": false, "error": message})
}
