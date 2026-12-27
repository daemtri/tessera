package main

import (
	"encoding/json"
	"log/slog"
	"net"
	"net/http"
	"os"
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

	watchInterval time.Duration
	scanInterval  time.Duration
}

type SiteServer struct {
	cfg      ServerConfig
	log      *slog.Logger
	registry *siteRegistry
}

type staticSite struct {
	meta SiteRuntimeMeta
	dir  string
	rt   *siteRuntime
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
	if cfg.watchInterval <= 0 {
		cfg.watchInterval = time.Second
	}
	if cfg.scanInterval <= 0 {
		cfg.scanInterval = time.Second
	}
	reg := &siteRegistry{
		root:          root,
		log:           cfg.Logger,
		byHost:        map[string]*staticSite{},
		sites:         map[string]*staticSite{},
		watchInterval: cfg.watchInterval,
		scanInterval:  cfg.scanInterval,
		now:           time.Now,
	}
	reg.reload()
	return &SiteServer{cfg: cfg, log: cfg.Logger, registry: reg}
}

func (s *SiteServer) Handler() http.Handler {
	return securityHeaders(gzipHandler(httpsRedirectHandler(http.HandlerFunc(s.route), s.cfg.BaseURL), s.log))
}

func (s *SiteServer) Stop() {
	if s.registry != nil {
		s.registry.stop()
	}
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
	if site == nil {
		if isAPIPath(p) {
			writeAPIError(w, http.StatusNotFound, "接口不存在")
			return
		}
		http.NotFound(w, r)
		return
	}
	site.rt.ServeHTTP(w, r)
}

func isAPIPath(p string) bool {
	return p == "/api" || strings.HasPrefix(p, "/api/")
}

type siteRegistry struct {
	mu            sync.RWMutex
	scanMu        sync.Mutex
	root          string
	log           *slog.Logger
	byHost        map[string]*staticSite
	sites         map[string]*staticSite
	def           *staticSite
	watchInterval time.Duration
	scanInterval  time.Duration
	now           func() time.Time
	lastScan      time.Time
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
		absDir, err := filepath.Abs(siteDir)
		if err != nil {
			r.log.Error("解析站点目录失败", "site", meta.ID, "err", err)
			continue
		}
		var site *staticSite
		if existing, ok := r.sites[meta.ID]; ok && existing.dir == absDir {
			existing.meta = meta
			site = existing
		} else {
			rt := newSiteRuntime(runtimeConfig{
				SiteID:        meta.ID,
				SiteDir:       absDir,
				Logger:        r.log,
				WatchInterval: r.watchInterval,
				BaseURL:       meta.BaseURL,
				AssetVersion:  meta.AssetVersion,
				SiteData:      meta.Data,
			})
			if err := rt.Load(); err != nil {
				r.log.Error("加载站点 JS 失败", "site", meta.ID, "err", err)
			}
			site = &staticSite{meta: meta, dir: absDir, rt: rt}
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
	for id, old := range r.sites {
		if _, still := newSites[id]; !still {
			old.rt.Stop()
		}
	}
	r.byHost = newByHost
	r.sites = newSites
	r.def = newDef
	if r.now != nil {
		r.lastScan = r.now()
	} else {
		r.lastScan = time.Now()
	}
	for _, site := range newSites {
		site.rt.StartWatcher()
	}
}

func (r *siteRegistry) stop() {
	r.mu.Lock()
	defer r.mu.Unlock()
	for id, site := range r.sites {
		site.rt.Stop()
		delete(r.sites, id)
	}
	r.byHost = map[string]*staticSite{}
	r.def = nil
}

func (r *siteRegistry) rescanIfStale() {
	r.scanMu.Lock()
	defer r.scanMu.Unlock()
	r.mu.RLock()
	interval := r.scanInterval
	nowFn := r.now
	last := r.lastScan
	r.mu.RUnlock()
	now := time.Now()
	if nowFn != nil {
		now = nowFn()
	}
	if interval > 0 && !last.IsZero() && now.Sub(last) < interval {
		return
	}
	r.reload()
}

func (r *siteRegistry) match(host string) *staticSite {
	r.mu.RLock()
	site := r.byHost[host]
	r.mu.RUnlock()
	if site != nil {
		return site
	}
	r.rescanIfStale()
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

func writeAPIError(w http.ResponseWriter, status int, message string) {
	writeJSON(w, status, map[string]any{"ok": false, "error": message})
}
