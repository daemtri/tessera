package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"html/template"
	"io"
	"log/slog"
	"math"
	"mime"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/dop251/goja"
)

type runtimeConfig struct {
	SiteID        string
	SiteDir       string
	Logger        *slog.Logger
	Timeout       time.Duration
	MaxBody       int64
	WatchInterval time.Duration
	BaseURL       string
	AssetVersion  string
	Settings      map[string]any
	Databases     map[string]*SiteDatabaseConfig
	Database      *SiteDatabaseConfig
}

type runtimeResponse struct {
	Status      int
	Header      map[string]string
	Body        []byte
	ContentType string
}

var (
	errRuntimeTimeout       = errors.New("runtime timeout")
	errRuntimeBodyTooLarge  = errors.New("runtime body too large")
	runtimeRouteMethodOrder = []string{"GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"}
	runtimeAllowedMethods   = map[string]bool{
		"GET": true, "POST": true, "PUT": true, "PATCH": true,
		"DELETE": true, "HEAD": true, "OPTIONS": true, "ANY": true,
	}
)

type siteRuntime struct {
	cfg         runtimeConfig
	log         *slog.Logger
	siteDir     string
	realSiteDir string
	loadMu      sync.Mutex
	mu          sync.RWMutex
	active      *runtimeInstance
	loadingInst *runtimeInstance
	stopped     bool

	watchMu   sync.Mutex
	watched   map[string]struct{}
	loadedFP  string
	watchStop chan struct{}
	watchDone chan struct{}
}

func newSiteRuntime(cfg runtimeConfig) *siteRuntime {
	if cfg.Logger == nil {
		cfg.Logger = slog.Default()
	}
	if cfg.Timeout <= 0 {
		cfg.Timeout = 2 * time.Second
	}
	if cfg.MaxBody <= 0 {
		cfg.MaxBody = 64 << 10
	}
	if cfg.WatchInterval <= 0 {
		cfg.WatchInterval = time.Second
	}
	siteDir := strings.TrimSpace(cfg.SiteDir)
	if abs, err := filepath.Abs(siteDir); err == nil {
		siteDir = abs
	}
	realDir := siteDir
	if real, err := filepath.EvalSymlinks(siteDir); err == nil {
		realDir = real
	}
	cfg.SiteDir = siteDir
	return &siteRuntime{
		cfg:         cfg,
		log:         cfg.Logger,
		siteDir:     siteDir,
		realSiteDir: realDir,
		watched:     make(map[string]struct{}),
	}
}

func (rt *siteRuntime) Load() error {
	rt.loadMu.Lock()
	defer rt.loadMu.Unlock()

	rt.mu.RLock()
	stopped := rt.stopped
	rt.mu.RUnlock()
	if stopped {
		return errors.New("runtime stopped")
	}

	templateFiles := listTemplateFiles(rt.realSiteDir)
	templateSnaps := make(map[string]string, len(templateFiles))
	for _, p := range templateFiles {
		templateSnaps[filepath.Clean(p)] = runtimePathSnapshot(p)
	}
	templateListing := runtimeTemplateListingSnapshot(rt.realSiteDir)
	publicListing := runtimePublicListingSnapshot(rt.realSiteDir)
	configPath := filepath.Join(rt.realSiteDir, "site.toml")
	configSnap := runtimePathSnapshot(configPath)
	indexPath := filepath.Join(rt.realSiteDir, "index.js")
	baseWatchFiles := append([]string{indexPath, configPath}, templateFiles...)
	baseSnaps := map[string]string{
		configPath:                configSnap,
		filepath.Clean(indexPath): runtimePathSnapshot(indexPath),
		runtimeTemplateListingKey(rt.realSiteDir): templateListing,
		runtimePublicListingKey(rt.realSiteDir):   publicListing,
	}
	for _, p := range templateFiles {
		clean := filepath.Clean(p)
		baseSnaps[clean] = templateSnaps[clean]
	}
	failWith := func(err error) error {
		rt.updateWatched(baseWatchFiles, false)
		rt.setLoadedFingerprint(fingerprintSnapshots(baseSnaps))
		return err
	}

	meta, err := loadSiteRuntimeMeta(rt.realSiteDir)
	if err != nil {
		return failWith(err)
	}
	loadCfg := rt.cfg
	loadCfg.BaseURL = meta.BaseURL
	loadCfg.AssetVersion = meta.AssetVersion
	if meta.RuntimeTimeoutMs > 0 {
		loadCfg.Timeout = time.Duration(meta.RuntimeTimeoutMs) * time.Millisecond
	}
	loadCfg.Settings = meta.Settings
	loadCfg.Databases = meta.Databases
	loadCfg.Database = nil

	inst, err := newRuntimeInstance(loadCfg, rt.siteDir, rt.realSiteDir)
	if err != nil {
		return failWith(err)
	}
	rt.mu.Lock()
	if rt.stopped {
		rt.mu.Unlock()
		inst.stop()
		return errors.New("runtime stopped")
	}
	rt.loadingInst = inst
	rt.mu.Unlock()
	clearLoading := func() {
		rt.mu.Lock()
		if rt.loadingInst == inst {
			rt.loadingInst = nil
		}
		rt.mu.Unlock()
	}
	if err := inst.loadScript(); err != nil {
		clearLoading()
		inst.stop()
		files := append(baseWatchFiles, inst.loader.watchFiles()...)
		failSnaps := make(map[string]string, len(baseSnaps)+len(inst.loader.snapshots))
		for k, v := range baseSnaps {
			failSnaps[k] = v
		}
		for k, v := range inst.loader.snapshotMap() {
			failSnaps[k] = v
		}
		rt.updateWatched(files, false)
		rt.setLoadedFingerprint(fingerprintSnapshots(failSnaps))
		return err
	}
	attemptFiles := append(append(inst.loader.watchFiles(), templateFiles...), configPath)

	rt.mu.Lock()
	if rt.loadingInst == inst {
		rt.loadingInst = nil
	}
	if rt.stopped {
		rt.mu.Unlock()
		inst.stop()
		return errors.New("runtime stopped")
	}
	old := rt.active
	rt.active = inst
	rt.mu.Unlock()

	if old != nil {
		old.stop()
	}
	inst.startTimers()
	snaps := inst.loader.snapshotMap()
	for k, v := range templateSnaps {
		snaps[k] = v
	}
	snaps[configPath] = configSnap
	snaps[runtimeTemplateListingKey(rt.realSiteDir)] = templateListing
	snaps[runtimePublicListingKey(rt.realSiteDir)] = publicListing
	rt.updateWatched(attemptFiles, true)
	rt.setLoadedFingerprint(fingerprintSnapshots(snaps))
	return nil
}

func runtimePathSnapshot(p string) string {
	info, err := os.Stat(p)
	if err != nil {
		return "missing"
	}
	return fmt.Sprintf("%d|%d", info.ModTime().UnixNano(), info.Size())
}

func fingerprintSnapshots(snaps map[string]string) string {
	paths := make([]string, 0, len(snaps))
	for p := range snaps {
		paths = append(paths, p)
	}
	sort.Strings(paths)
	var b strings.Builder
	for _, p := range paths {
		b.WriteString(p)
		b.WriteByte('|')
		b.WriteString(snaps[p])
		b.WriteByte('\n')
	}
	return b.String()
}

func (rt *siteRuntime) updateWatched(files []string, replace bool) {
	rt.watchMu.Lock()
	defer rt.watchMu.Unlock()
	if replace || rt.watched == nil {
		rt.watched = make(map[string]struct{})
	}
	for _, f := range files {
		if strings.TrimSpace(f) == "" {
			continue
		}
		rt.watched[filepath.Clean(f)] = struct{}{}
	}
}

func (rt *siteRuntime) setLoadedFingerprint(fp string) {
	rt.watchMu.Lock()
	rt.loadedFP = fp
	rt.watchMu.Unlock()
}

func (rt *siteRuntime) loadedFingerprint() string {
	rt.watchMu.Lock()
	defer rt.watchMu.Unlock()
	return rt.loadedFP
}

func (rt *siteRuntime) watchFingerprint() string {
	rt.watchMu.Lock()
	paths := make([]string, 0, len(rt.watched))
	for p := range rt.watched {
		paths = append(paths, p)
	}
	rt.watchMu.Unlock()
	snaps := make(map[string]string, len(paths)+2)
	for _, p := range paths {
		snaps[p] = runtimePathSnapshot(p)
	}
	snaps[runtimeTemplateListingKey(rt.realSiteDir)] = runtimeTemplateListingSnapshot(rt.realSiteDir)
	snaps[runtimePublicListingKey(rt.realSiteDir)] = runtimePublicListingSnapshot(rt.realSiteDir)
	return fingerprintSnapshots(snaps)
}

func (rt *siteRuntime) StartWatcher() {
	rt.mu.RLock()
	stopped := rt.stopped
	rt.mu.RUnlock()
	if stopped {
		return
	}
	rt.watchMu.Lock()
	if rt.watchStop != nil {
		rt.watchMu.Unlock()
		return
	}
	stopCh := make(chan struct{})
	doneCh := make(chan struct{})
	rt.watchStop = stopCh
	rt.watchDone = doneCh
	interval := rt.cfg.WatchInterval
	if interval <= 0 {
		interval = time.Second
	}
	rt.watchMu.Unlock()
	initial := rt.watchFingerprint()
	go rt.watchLoop(interval, initial, stopCh, doneCh)
}

func (rt *siteRuntime) watchLoop(interval time.Duration, last string, stopCh, doneCh chan struct{}) {
	defer close(doneCh)
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		select {
		case <-stopCh:
			return
		case <-ticker.C:
			fp := rt.watchFingerprint()
			if fp == last {
				continue
			}
			err := rt.Load()
			if err != nil {
				rt.mu.RLock()
				stopped := rt.stopped
				rt.mu.RUnlock()
				if !stopped {
					rt.log.Error("站点 JS 热重载失败", "site", rt.cfg.SiteID, "err", err)
				}
				last = rt.watchFingerprint()
				continue
			}
			last = rt.watchFingerprint()
		}
	}
}

func (rt *siteRuntime) stopWatcher() {
	rt.watchMu.Lock()
	stopCh := rt.watchStop
	done := rt.watchDone
	rt.watchStop = nil
	rt.watchDone = nil
	rt.watchMu.Unlock()
	if stopCh != nil {
		close(stopCh)
	}
	if done != nil {
		<-done
	}
}

func (rt *siteRuntime) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	rt.mu.RLock()
	inst := rt.active
	if inst != nil && !inst.acquire() {
		inst = nil
	}
	rt.mu.RUnlock()
	if inst == nil {
		if isAPIPath(r.URL.Path) {
			writeRuntimeJSONError(w, http.StatusInternalServerError, "站点服务不可用")
		} else {
			writeRuntimeTextError(w, http.StatusInternalServerError, "站点服务暂不可用")
		}
		return
	}
	defer inst.release()
	inst.serveHTTP(w, r)
}

func (rt *siteRuntime) Stop() {
	rt.mu.Lock()
	if rt.stopped {
		rt.mu.Unlock()
		return
	}
	rt.stopped = true
	active := rt.active
	loading := rt.loadingInst
	rt.active = nil
	rt.loadingInst = nil
	rt.mu.Unlock()
	if loading != nil {
		loading.stop()
	}
	rt.stopWatcher()
	if active != nil {
		active.stop()
	}
}

type staticMount struct {
	prefix string
	dir    string
	root   *os.Root
}

type runtimeRequestContext struct {
	method    string
	path      string
	host      string
	headers   map[string]string
	query     map[string]string
	body      any
	bodyText  string
	bodyError string
}

type runtimeHandlerResult struct {
	resp *runtimeResponse
	err  error
}

type runtimeJob struct {
	fn   func()
	done chan struct{}
	ran  atomic.Bool
}

type runtimeInstance struct {
	siteID       string
	siteDir      string
	realSiteDir  string
	log          *slog.Logger
	timeout      time.Duration
	maxBody      int64
	baseURL      string
	assetVersion string
	settings     map[string]any
	vm           *goja.Runtime
	loader       *moduleLoader
	tpl          *template.Template
	routes       map[string]map[string]goja.Callable
	notFound     goja.Callable
	mounts       []staticMount
	proxies      []*proxyRoute
	timers       []timerSpec
	loading      bool
	phase        string
	detail       string

	jobs       chan *runtimeJob
	stopCh     chan struct{}
	doneCh     chan struct{}
	stopOnce   sync.Once
	refMu      sync.Mutex
	refCond    *sync.Cond
	refs       int
	refClosing bool

	timersMu     sync.Mutex
	timerCancels map[uint64]*time.Timer
	nextTimerID  uint64
	timersClosed bool

	currentOp    *runtimeOperation
	opsMu        sync.Mutex
	ops          map[*runtimeOperation]struct{}
	awaitPromise goja.Callable
	db           *runtimeDatabases
}

func normalizeRuntimeDatabases(cfg runtimeConfig) map[string]*SiteDatabaseConfig {
	if cfg.Databases != nil {
		return cfg.Databases
	}
	if cfg.Database != nil {
		cp := *cfg.Database
		cp.Default = true
		return map[string]*SiteDatabaseConfig{"default": &cp}
	}
	return nil
}

func newRuntimeInstance(cfg runtimeConfig, siteDir, realSiteDir string) (*runtimeInstance, error) {
	tpl, _, err := loadSiteTemplates(realSiteDir)
	if err != nil {
		return nil, err
	}
	vm := goja.New()
	loader := newModuleLoader(vm, realSiteDir)
	inst := &runtimeInstance{
		siteID:       cfg.SiteID,
		siteDir:      siteDir,
		realSiteDir:  realSiteDir,
		log:          cfg.Logger,
		timeout:      cfg.Timeout,
		maxBody:      cfg.MaxBody,
		baseURL:      cfg.BaseURL,
		assetVersion: cfg.AssetVersion,
		settings:     cfg.Settings,
		vm:           vm,
		loader:       loader,
		tpl:          tpl,
		routes:       make(map[string]map[string]goja.Callable),
		jobs:         make(chan *runtimeJob),
		stopCh:       make(chan struct{}),
		doneCh:       make(chan struct{}),
		timerCancels: make(map[uint64]*time.Timer),
		ops:          make(map[*runtimeOperation]struct{}),
		db:           newRuntimeDatabases(normalizeRuntimeDatabases(cfg), cfg.SiteID, cfg.Logger),
	}
	loader.loadBuiltin = inst.loadBuiltinModule
	inst.refCond = sync.NewCond(&inst.refMu)
	inst.vm.SetAsyncContextTracker(&runtimeAsyncContextTracker{inst: inst})
	inst.installRuntimeConsole()
	if err := inst.installRuntimeAwaitHelper(); err != nil {
		return nil, err
	}
	if err := inst.installRuntimeApp(); err != nil {
		return nil, err
	}
	if err := inst.installRuntimeDB(); err != nil {
		if inst.db != nil {
			inst.db.close()
		}
		return nil, err
	}
	go inst.run()
	return inst, nil
}

func (inst *runtimeInstance) acquire() bool {
	inst.refMu.Lock()
	defer inst.refMu.Unlock()
	if inst.refClosing {
		return false
	}
	inst.refs++
	return true
}

func (inst *runtimeInstance) release() {
	inst.refMu.Lock()
	inst.refs--
	if inst.refs == 0 && inst.refClosing {
		inst.refCond.Broadcast()
	}
	inst.refMu.Unlock()
}

func (inst *runtimeInstance) waitRefsClosed() {
	inst.refMu.Lock()
	inst.refClosing = true
	for inst.refs > 0 {
		inst.refCond.Wait()
	}
	inst.refMu.Unlock()
}

func (inst *runtimeInstance) run() {
	defer close(inst.doneCh)
	for {
		select {
		case <-inst.stopCh:
			return
		default:
		}
		select {
		case <-inst.stopCh:
			return
		case job := <-inst.jobs:
			select {
			case <-inst.stopCh:
				close(job.done)
				return
			default:
			}
			func() {
				job.ran.Store(true)
				defer close(job.done)
				defer func() {
					if rec := recover(); rec != nil {
						inst.log.Error("站点 JS 事件循环发生 panic", "site", inst.siteID, "panic", rec)
					}
				}()
				job.fn()
			}()
		}
	}
}

func (inst *runtimeInstance) call(fn func()) bool {
	job := &runtimeJob{fn: fn, done: make(chan struct{})}
	select {
	case inst.jobs <- job:
	case <-inst.stopCh:
		return false
	}
	select {
	case <-job.done:
		return job.ran.Load()
	case <-time.After(inst.timeout + time.Second):
		return false
	}
}

func (inst *runtimeInstance) stop() {
	inst.stopOnce.Do(func() {
		inst.timersMu.Lock()
		inst.timersClosed = true
		for id, timer := range inst.timerCancels {
			timer.Stop()
			delete(inst.timerCancels, id)
		}
		inst.timersMu.Unlock()
		close(inst.stopCh)
		inst.stopProxies()
		inst.cancelOperations(errRuntimeStopped)
		inst.vm.Interrupt("stop")
		select {
		case <-inst.doneCh:
		case <-time.After(inst.timeout + time.Second):
		}
		inst.waitRefsClosed()
		for i := range inst.mounts {
			if inst.mounts[i].root != nil {
				_ = inst.mounts[i].root.Close()
			}
		}
		if inst.db != nil {
			inst.db.close()
		}
	})
}

func (inst *runtimeInstance) loadScript() error {
	inst.loading = true
	inst.setPhase("load", "index.js")
	defer func() {
		inst.loading = false
		inst.setPhase("", "")
	}()
	var loadErr error
	if !inst.call(func() {
		_, loadErr = inst.runJS(func() (goja.Value, error) {
			return nil, inst.loader.loadEntry()
		})
	}) {
		return errors.New("runtime stopped")
	}
	if loadErr != nil {
		return loadErr
	}
	sort.SliceStable(inst.mounts, func(i, j int) bool {
		return len(inst.mounts[i].prefix) > len(inst.mounts[j].prefix)
	})
	return nil
}

func (inst *runtimeInstance) setPhase(phase, detail string) {
	inst.phase = phase
	inst.detail = detail
}

func (inst *runtimeInstance) runJS(fn func() (goja.Value, error)) (goja.Value, error) {
	return inst.runJSWithTimeout(inst.timeout, fn)
}

func (inst *runtimeInstance) runJSWithTimeout(timeout time.Duration, fn func() (goja.Value, error)) (goja.Value, error) {
	if timeout <= 0 {
		return nil, errRuntimeTimeout
	}
	inst.vm.ClearInterrupt()
	var mu sync.Mutex
	finished := false
	interrupted := false
	timer := time.AfterFunc(timeout, func() {
		mu.Lock()
		defer mu.Unlock()
		if finished {
			return
		}
		interrupted = true
		inst.vm.Interrupt("timeout")
	})
	var result goja.Value
	var err error
	func() {
		defer func() {
			if rec := recover(); rec != nil {
				err = fmt.Errorf("panic: %v", rec)
			}
		}()
		result, err = fn()
	}()
	timer.Stop()
	mu.Lock()
	finished = true
	wasInterrupted := interrupted
	mu.Unlock()
	inst.vm.ClearInterrupt()
	if err != nil {
		if wasInterrupted {
			return nil, errRuntimeTimeout
		}
		var ie *goja.InterruptedError
		if errors.As(err, &ie) {
			return nil, errRuntimeTimeout
		}
		return nil, err
	}
	return result, nil
}

func (inst *runtimeInstance) installRuntimeConsole() {
	console := inst.vm.NewObject()
	levels := []string{"log", "info", "warn", "error"}
	for _, level := range levels {
		lvl := level
		_ = console.Set(lvl, func(call goja.FunctionCall) goja.Value {
			parts := make([]string, 0, len(call.Arguments))
			for _, arg := range call.Arguments {
				if arg == nil || goja.IsUndefined(arg) {
					parts = append(parts, "undefined")
					continue
				}
				if goja.IsNull(arg) {
					parts = append(parts, "null")
					continue
				}
				if obj, ok := arg.(*goja.Object); ok {
					if b, err := marshalRuntimeJSON(obj.Export()); err == nil {
						parts = append(parts, string(b))
						continue
					}
				}
				parts = append(parts, arg.String())
			}
			msg := strings.Join(parts, " ")
			attrs := []any{"site", inst.siteID, "phase", inst.phase, "msg", msg}
			if inst.detail != "" {
				key := "route"
				if inst.phase == "timer" {
					key = "task"
				}
				attrs = append(attrs, key, inst.detail)
			}
			switch lvl {
			case "warn":
				inst.log.Warn("服务端脚本日志", attrs...)
			case "error":
				inst.log.Error("服务端脚本日志", attrs...)
			default:
				inst.log.Info("服务端脚本日志", attrs...)
			}
			return goja.Undefined()
		})
	}
	_ = inst.vm.Set("console", console)
}

func (inst *runtimeInstance) installRuntimeApp() error {
	appObj := inst.vm.NewObject()
	set := func(name string, value any) error {
		return appObj.Set(name, value)
	}
	if err := set("baseURL", inst.baseURL); err != nil {
		return err
	}
	if err := set("assetVersion", inst.assetVersion); err != nil {
		return err
	}
	settingsVal, err := inst.runtimeSettingsValue()
	if err != nil {
		return err
	}
	if err := appObj.DefineDataProperty("settings", settingsVal, goja.FLAG_FALSE, goja.FLAG_FALSE, goja.FLAG_TRUE); err != nil {
		return err
	}
	if err := set("static", func(call goja.FunctionCall) goja.Value {
		inst.requireLoadingPhase()
		prefix := inst.jsStringArg(call, 0, "prefix")
		dir := inst.jsStringArg(call, 1, "dir")
		if err := inst.registerStatic(prefix, dir); err != nil {
			panic(inst.vm.NewGoError(err))
		}
		return goja.Undefined()
	}); err != nil {
		return err
	}
	for _, method := range []string{"get", "post", "put", "patch", "delete", "head", "options", "any"} {
		m := strings.ToUpper(method)
		if err := set(method, func(call goja.FunctionCall) goja.Value {
			inst.requireLoadingPhase()
			p := inst.jsStringArg(call, 0, "path")
			handler := inst.jsCallableArg(call, 1, "handler")
			if err := inst.registerRoute(m, p, handler); err != nil {
				panic(inst.vm.NewGoError(err))
			}
			return goja.Undefined()
		}); err != nil {
			return err
		}
	}
	if err := set("every", func(call goja.FunctionCall) goja.Value {
		inst.requireLoadingPhase()
		ms := inst.jsNumberArg(call, 0, "ms")
		interval, err := validateEveryMS(ms)
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		handler := inst.jsCallableArg(call, 1, "handler")
		inst.timers = append(inst.timers, timerSpec{
			kind:     "every",
			interval: interval,
			desc:     fmt.Sprintf("every(%dms)", interval.Milliseconds()),
			handler:  handler,
		})
		return goja.Undefined()
	}); err != nil {
		return err
	}
	if err := set("cron", func(call goja.FunctionCall) goja.Value {
		inst.requireLoadingPhase()
		expr := inst.jsStringArg(call, 0, "expr")
		schedule, err := parseCron(expr)
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		handler := inst.jsCallableArg(call, 1, "handler")
		inst.timers = append(inst.timers, timerSpec{
			kind:     "cron",
			schedule: schedule,
			expr:     expr,
			desc:     "cron:" + expr,
			handler:  handler,
		})
		return goja.Undefined()
	}); err != nil {
		return err
	}
	if err := set("notFound", func(call goja.FunctionCall) goja.Value {
		inst.requireLoadingPhase()
		handler := inst.jsCallableArg(call, 0, "handler")
		if inst.notFound != nil {
			panic(inst.vm.NewGoError(errors.New("app.notFound 重复注册")))
		}
		inst.notFound = handler
		return goja.Undefined()
	}); err != nil {
		return err
	}
	if err := set("proxy", func(call goja.FunctionCall) goja.Value {
		inst.requireLoadingPhase()
		pattern := inst.jsStringArg(call, 0, "pattern")
		if len(call.Arguments) < 2 || isNilRuntimeJSValue(call.Argument(1)) {
			panic(inst.vm.NewGoError(errors.New("app.proxy 需要 pattern 与配置对象")))
		}
		exported, err := exportJSValue(call.Argument(1))
		if err != nil {
			panic(inst.vm.NewGoError(err))
		}
		raw, ok := exported.(map[string]any)
		if !ok {
			panic(inst.vm.NewGoError(errors.New("app.proxy 配置必须是对象")))
		}
		if err := validateProxyConfigValue(raw, "app.proxy 配置"); err != nil {
			panic(inst.vm.NewGoError(err))
		}
		if err := inst.registerProxy(pattern, raw); err != nil {
			panic(inst.vm.NewGoError(err))
		}
		return goja.Undefined()
	}); err != nil {
		return err
	}
	return inst.vm.Set("app", appObj)
}

func (inst *runtimeInstance) runtimeSettingsValue() (goja.Value, error) {
	settings := inst.settings
	if settings == nil {
		settings = map[string]any{}
	}
	raw, err := json.Marshal(settings)
	if err != nil {
		return nil, fmt.Errorf("序列化站点 settings: %w", err)
	}
	const script = `(function (raw) {
  function deepFreeze(v) {
    if (v && typeof v === "object") {
      Object.keys(v).forEach(function (k) { deepFreeze(v[k]); });
      Object.freeze(v);
    }
    return v;
  }
  return deepFreeze(JSON.parse(raw));
})`
	fnVal, err := inst.vm.RunString(script)
	if err != nil {
		return nil, err
	}
	fn, ok := goja.AssertFunction(fnVal)
	if !ok {
		return nil, errors.New("settings 初始化函数无效")
	}
	return fn(goja.Undefined(), inst.vm.ToValue(string(raw)))
}

func (inst *runtimeInstance) requireLoadingPhase() {
	if !inst.loading {
		panic(inst.vm.NewGoError(errors.New("app 注册只能在加载阶段调用")))
	}
}

func (inst *runtimeInstance) jsStringArg(call goja.FunctionCall, idx int, name string) string {
	if idx >= len(call.Arguments) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是字符串", name)))
	}
	arg := call.Argument(idx)
	if isNilRuntimeJSValue(arg) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是字符串", name)))
	}
	s, ok := arg.Export().(string)
	if !ok {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是字符串", name)))
	}
	return s
}

func (inst *runtimeInstance) jsNumberArg(call goja.FunctionCall, idx int, name string) float64 {
	if idx >= len(call.Arguments) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是数字", name)))
	}
	arg := call.Argument(idx)
	if isNilRuntimeJSValue(arg) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是数字", name)))
	}
	switch v := arg.Export().(type) {
	case int64:
		return float64(v)
	case float64:
		return v
	default:
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是数字", name)))
	}
}

func (inst *runtimeInstance) jsCallableArg(call goja.FunctionCall, idx int, name string) goja.Callable {
	if idx >= len(call.Arguments) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是函数", name)))
	}
	arg := call.Argument(idx)
	if isNilRuntimeJSValue(arg) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是函数", name)))
	}
	fn, ok := goja.AssertFunction(arg)
	if !ok {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是函数", name)))
	}
	return fn
}

func normalizeStaticPrefix(prefix string) (string, error) {
	if prefix == "" || !strings.HasPrefix(prefix, "/") {
		return "", fmt.Errorf("静态目录前缀 %q 必须以 / 开头", prefix)
	}
	if strings.ContainsAny(prefix, "?#\\\x00") || strings.Contains(prefix, "//") {
		return "", fmt.Errorf("静态目录前缀 %q 无效", prefix)
	}
	if prefix == "/" {
		return "/", nil
	}
	trimmed := strings.TrimSuffix(prefix, "/")
	if trimmed == "" || path.Clean(trimmed) != trimmed {
		return "", fmt.Errorf("静态目录前缀 %q 未规范化", prefix)
	}
	if trimmed == "/api" || strings.HasPrefix(trimmed, "/api/") {
		return "", fmt.Errorf("静态目录前缀 %q 与 /api 保留路径冲突", prefix)
	}
	return trimmed, nil
}

func (inst *runtimeInstance) registerStatic(prefix, dir string) error {
	normalized, err := normalizeStaticPrefix(prefix)
	if err != nil {
		return err
	}
	for i := range inst.mounts {
		if inst.mounts[i].prefix == normalized {
			return fmt.Errorf("静态目录前缀 %q 重复注册", normalized)
		}
	}
	if dir == "" || strings.ContainsAny(dir, "\\\x00") || filepath.IsAbs(dir) || strings.HasPrefix(dir, "/") || strings.HasPrefix(dir, "\\") || filepath.VolumeName(dir) != "" {
		return fmt.Errorf("静态目录 %q 必须是站点内相对路径", dir)
	}
	joined := filepath.Join(inst.realSiteDir, filepath.FromSlash(dir))
	if !isWithinDir(inst.realSiteDir, joined) {
		return fmt.Errorf("静态目录 %q 越界", dir)
	}
	realDir, err := filepath.EvalSymlinks(joined)
	if err != nil {
		return fmt.Errorf("静态目录 %q 不存在: %w", dir, err)
	}
	if !isWithinDir(inst.realSiteDir, realDir) {
		return fmt.Errorf("静态目录 %q 解析后越界", dir)
	}
	info, err := os.Stat(realDir)
	if err != nil || !info.IsDir() {
		return fmt.Errorf("静态目录 %q 不是目录", dir)
	}
	root, err := os.OpenRoot(realDir)
	if err != nil {
		return fmt.Errorf("打开静态目录 %q 失败: %w", dir, err)
	}
	inst.mounts = append(inst.mounts, staticMount{prefix: normalized, dir: realDir, root: root})
	return nil
}

func (inst *runtimeInstance) registerRoute(method, p string, handler goja.Callable) error {
	method = strings.ToUpper(method)
	if !runtimeAllowedMethods[method] {
		return fmt.Errorf("不支持的方法 %q", method)
	}
	if p == "" || !strings.HasPrefix(p, "/") || strings.ContainsAny(p, "?#\\\x00") {
		return fmt.Errorf("路由路径 %q 无效", p)
	}
	for _, seg := range strings.Split(p, "/") {
		if seg == ".." {
			return fmt.Errorf("路由路径 %q 不能包含 ..", p)
		}
	}
	if p == "/api/healthz" {
		return errors.New("/api/healthz 是宿主保留路径")
	}
	if inst.routes[p] == nil {
		inst.routes[p] = make(map[string]goja.Callable)
	}
	if _, exists := inst.routes[p][method]; exists {
		return fmt.Errorf("路由 %s %s 重复注册", method, p)
	}
	inst.routes[p][method] = handler
	return nil
}

func (inst *runtimeInstance) serveHTTP(w http.ResponseWriter, r *http.Request) {
	p := r.URL.Path
	if p == "" {
		p = "/"
	}
	if p != "/api/healthz" {
		if route := inst.matchProxy(r); route != nil {
			route.ServeHTTP(w, r)
			return
		}
	}
	if handlers, exists := inst.routes[p]; exists {
		method := strings.ToUpper(r.Method)
		handler, ok := handlers[method]
		if !ok && method == http.MethodHead {
			handler, ok = handlers["GET"]
		}
		if !ok {
			if any, okAny := handlers["ANY"]; okAny {
				handler = any
				ok = true
			}
		}
		if !ok {
			if allow := runtimeAllowHeader(handlers); allow != "" {
				w.Header().Set("Allow", allow)
			}
			writeRuntimeJSONError(w, http.StatusMethodNotAllowed, "不支持的请求方法")
			return
		}
		inst.handleRoute(handler, w, r)
		return
	}
	if isAPIPath(p) {
		writeRuntimeJSONError(w, http.StatusNotFound, "接口不存在")
		return
	}
	if r.Method != http.MethodGet && r.Method != http.MethodHead {
		w.Header().Set("Allow", "GET, HEAD")
		writeRuntimeJSONError(w, http.StatusMethodNotAllowed, "不支持的请求方法")
		return
	}
	if mount, rel, ok := inst.matchMount(p); ok {
		if inst.serveStaticMount(w, r, mount, rel) {
			return
		}
	}
	if inst.notFound != nil {
		inst.handleRoute(inst.notFound, w, r)
		return
	}
	inst.serveNotFound(w, r)
}

func runtimeAllowHeader(handlers map[string]goja.Callable) string {
	if len(handlers) == 0 {
		return ""
	}
	var allow []string
	for _, method := range runtimeRouteMethodOrder {
		if _, ok := handlers[method]; ok {
			allow = append(allow, method)
			continue
		}
		if method == "HEAD" {
			if _, ok := handlers["GET"]; ok {
				allow = append(allow, "HEAD")
			}
		}
	}
	return strings.Join(allow, ", ")
}

func (inst *runtimeInstance) handleRoute(handler goja.Callable, w http.ResponseWriter, r *http.Request) {
	raw, err := inst.readBody(r)
	if err != nil {
		if errors.Is(err, errRuntimeBodyTooLarge) {
			writeRuntimeJSONError(w, http.StatusRequestEntityTooLarge, "请求内容过大")
		} else {
			writeRuntimeJSONError(w, http.StatusBadRequest, "请求格式有误，请刷新页面后重试。")
		}
		return
	}
	rc := buildRuntimeRequestContext(r, raw)
	result := inst.executeHandlerOperation(handler, rc)
	if result.err != nil {
		if errors.Is(result.err, errRuntimeTimeout) {
			writeRuntimeJSONError(w, http.StatusGatewayTimeout, "接口处理超时")
			return
		}
		inst.log.Error("服务端 JS 接口执行失败", "site", inst.siteID, "route", r.URL.Path, "err", result.err)
		writeRuntimeJSONError(w, http.StatusInternalServerError, "接口处理失败")
		return
	}
	writeRuntimeResponse(w, r, result.resp, r.Method == http.MethodHead)
}

func (inst *runtimeInstance) readBody(r *http.Request) ([]byte, error) {
	if r.Body == nil {
		return nil, nil
	}
	raw, err := io.ReadAll(io.LimitReader(r.Body, inst.maxBody+1))
	if err != nil {
		return nil, err
	}
	if int64(len(raw)) > inst.maxBody {
		return nil, errRuntimeBodyTooLarge
	}
	return raw, nil
}

func buildRuntimeRequestContext(r *http.Request, raw []byte) runtimeRequestContext {
	headers := make(map[string]string, len(r.Header))
	for k, vals := range r.Header {
		headers[strings.ToLower(k)] = strings.Join(vals, ", ")
	}
	query := make(map[string]string)
	for k, vals := range r.URL.Query() {
		v := ""
		if len(vals) > 0 {
			v = vals[0]
		}
		query[k] = v
	}
	rc := runtimeRequestContext{
		method:   strings.ToUpper(r.Method),
		path:     r.URL.Path,
		host:     normalizeRequestHost(r.Host),
		headers:  headers,
		query:    query,
		bodyText: string(raw),
	}
	if isRuntimeJSONMediaType(r.Header.Get("Content-Type")) && len(bytes.TrimSpace(raw)) > 0 {
		var parsed any
		if err := json.Unmarshal(raw, &parsed); err != nil {
			rc.body = nil
			rc.bodyError = err.Error()
		} else {
			rc.body = parsed
		}
	}
	return rc
}

func isRuntimeJSONMediaType(header string) bool {
	if strings.TrimSpace(header) == "" {
		return false
	}
	mediaType, _, err := mime.ParseMediaType(header)
	if err != nil {
		mediaType = strings.TrimSpace(strings.Split(header, ";")[0])
	}
	return strings.EqualFold(mediaType, "application/json")
}

func (inst *runtimeInstance) executeHandler(handler goja.Callable, rc runtimeRequestContext) runtimeHandlerResult {
	return inst.executeHandlerOperation(handler, rc)
}

func (inst *runtimeInstance) buildContext(rc runtimeRequestContext) (*goja.Object, error) {
	ctxObj := inst.vm.NewObject()
	set := func(k string, v any) error { return ctxObj.Set(k, v) }
	if err := set("method", rc.method); err != nil {
		return nil, err
	}
	if err := set("path", rc.path); err != nil {
		return nil, err
	}
	if err := set("host", rc.host); err != nil {
		return nil, err
	}
	headersObj := inst.vm.NewObject()
	for k, v := range rc.headers {
		if err := headersObj.Set(k, v); err != nil {
			return nil, err
		}
	}
	if err := set("headers", headersObj); err != nil {
		return nil, err
	}
	queryObj := inst.vm.NewObject()
	for k, v := range rc.query {
		if err := queryObj.Set(k, v); err != nil {
			return nil, err
		}
	}
	if err := set("query", queryObj); err != nil {
		return nil, err
	}
	bodyVal := goja.Null()
	if rc.body != nil {
		bodyVal = inst.vm.ToValue(rc.body)
	}
	if err := set("body", bodyVal); err != nil {
		return nil, err
	}
	if err := set("bodyText", rc.bodyText); err != nil {
		return nil, err
	}
	if err := set("bodyError", rc.bodyError); err != nil {
		return nil, err
	}
	if err := set("json", func(call goja.FunctionCall) goja.Value {
		status, ok := runtimeStatusArg(call.Argument(0))
		if !ok {
			return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", parseRuntimeHeaders(call.Argument(2))))
		}
		var exported any
		if len(call.Arguments) > 1 {
			arg := call.Argument(1)
			if !isNilRuntimeJSValue(arg) {
				exported = arg.Export()
			}
		}
		headers := parseRuntimeHeaders(call.Argument(2))
		data, err := marshalRuntimeJSON(exported)
		if err != nil {
			inst.log.Error("序列化接口响应失败", "site", inst.siteID, "route", rc.path, "err", err)
			return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", headers))
		}
		return inst.vm.ToValue(&runtimeResponse{
			Status:      status,
			Header:      mergeRuntimeHeaders(map[string]string{"Cache-Control": "no-store"}, headers),
			ContentType: "application/json; charset=utf-8",
			Body:        data,
		})
	}); err != nil {
		return nil, err
	}
	if err := set("text", func(call goja.FunctionCall) goja.Value {
		status, ok := runtimeStatusArg(call.Argument(0))
		if !ok {
			return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", parseRuntimeHeaders(call.Argument(2))))
		}
		text := ""
		if len(call.Arguments) > 1 {
			arg := call.Argument(1)
			if !isNilRuntimeJSValue(arg) {
				text = arg.String()
			}
		}
		headers := parseRuntimeHeaders(call.Argument(2))
		return inst.vm.ToValue(&runtimeResponse{
			Status:      status,
			Header:      mergeRuntimeHeaders(map[string]string{"Cache-Control": "no-store"}, headers),
			ContentType: "text/plain; charset=utf-8",
			Body:        []byte(text),
		})
	}); err != nil {
		return nil, err
	}
	if err := set("render", func(call goja.FunctionCall) goja.Value {
		templateName := ""
		if len(call.Arguments) > 0 && !isNilRuntimeJSValue(call.Argument(0)) {
			if s, ok := call.Argument(0).Export().(string); ok {
				templateName = s
			}
		}
		if templateName == "" {
			inst.log.Error("模板名为空或不是字符串", "site", inst.siteID, "route", rc.path)
			return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", nil))
		}
		status := http.StatusOK
		if len(call.Arguments) > 2 && !isNilRuntimeJSValue(call.Argument(2)) {
			st, ok := runtimeStatusArg(call.Argument(2))
			if !ok {
				inst.log.Error("模板渲染状态码无效", "site", inst.siteID, "route", rc.path, "template", templateName)
				return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", nil))
			}
			status = st
		}
		passed := map[string]any(nil)
		if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
			exported := call.Argument(1).Export()
			m, ok := exported.(map[string]any)
			if !ok {
				inst.log.Error("模板数据必须是对象", "site", inst.siteID, "route", rc.path, "template", templateName)
				return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", nil))
			}
			passed = m
		}
		merged := make(map[string]any, len(passed)+6)
		base := strings.TrimRight(inst.baseURL, "/")
		canonical := rc.path
		ogImage := "/static/img/og-cover.png"
		if base != "" {
			canonical = base + rc.path
			ogImage = base + ogImage
		}
		merged["BaseURL"] = inst.baseURL
		merged["AssetVersion"] = inst.assetVersion
		merged["Year"] = time.Now().Year()
		merged["Path"] = rc.path
		merged["Canonical"] = canonical
		merged["OGImage"] = ogImage
		for k, v := range passed {
			merged[k] = v
		}
		if v, ok := merged["JSONLD"]; ok && v != nil {
			merged["JSONLD"] = runtimeTemplateJS(v)
		}
		body, err := renderSiteTemplate(inst.tpl, templateName, merged)
		if err != nil {
			inst.log.Error("模板渲染失败", "site", inst.siteID, "route", rc.path, "template", templateName, "err", err)
			return inst.vm.ToValue(runtimeErrorResponse(http.StatusInternalServerError, "接口处理失败", nil))
		}
		return inst.vm.ToValue(&runtimeResponse{
			Status:      status,
			Header:      map[string]string{"Cache-Control": "no-cache"},
			ContentType: "text/html; charset=utf-8",
			Body:        body,
		})
	}); err != nil {
		return nil, err
	}
	return ctxObj, nil
}

func runtimeTemplateJS(v any) template.JS {
	if s, ok := v.(string); ok {
		return template.JS(s)
	}
	b, err := marshalRuntimeJSON(v)
	if err != nil {
		return template.JS("")
	}
	return template.JS(b)
}

func runtimeStatusArg(v goja.Value) (int, bool) {
	if isNilRuntimeJSValue(v) {
		return 0, false
	}
	var n int64
	switch x := v.Export().(type) {
	case int64:
		n = x
	case float64:
		if math.Trunc(x) != x {
			return 0, false
		}
		n = int64(x)
	default:
		return 0, false
	}
	if n < 200 || n > 599 {
		return 0, false
	}
	return int(n), true
}

func parseRuntimeHeaders(v goja.Value) map[string]string {
	if isNilRuntimeJSValue(v) {
		return nil
	}
	obj, ok := v.(*goja.Object)
	if !ok {
		return nil
	}
	out := make(map[string]string)
	for _, k := range obj.Keys() {
		val := obj.Get(k)
		if isNilRuntimeJSValue(val) {
			continue
		}
		out[k] = val.String()
	}
	return out
}

func mergeRuntimeHeaders(base, extra map[string]string) map[string]string {
	out := make(map[string]string, len(base)+len(extra))
	for k, v := range base {
		out[http.CanonicalHeaderKey(k)] = v
	}
	for k, v := range extra {
		out[http.CanonicalHeaderKey(k)] = v
	}
	return out
}

func runtimeErrorResponse(status int, message string, headers map[string]string) *runtimeResponse {
	data, _ := marshalRuntimeJSON(map[string]any{"ok": false, "error": message})
	return &runtimeResponse{
		Status:      status,
		Header:      mergeRuntimeHeaders(map[string]string{"Cache-Control": "no-store"}, headers),
		ContentType: "application/json; charset=utf-8",
		Body:        data,
	}
}

func (inst *runtimeInstance) responseFromValue(value goja.Value) (*runtimeResponse, error) {
	if isNilRuntimeJSValue(value) {
		return &runtimeResponse{Status: http.StatusNoContent}, nil
	}
	exported := value.Export()
	switch v := exported.(type) {
	case *runtimeResponse:
		if v == nil {
			return &runtimeResponse{Status: http.StatusNoContent}, nil
		}
		return v, nil
	case runtimeResponse:
		cp := v
		return &cp, nil
	}
	data, err := marshalRuntimeJSON(exported)
	if err != nil {
		return nil, fmt.Errorf("序列化返回值失败: %w", err)
	}
	return &runtimeResponse{
		Status:      http.StatusOK,
		Header:      map[string]string{"Cache-Control": "no-store"},
		ContentType: "application/json; charset=utf-8",
		Body:        data,
	}, nil
}

func writeRuntimeResponse(w http.ResponseWriter, r *http.Request, resp *runtimeResponse, suppressBody bool) {
	if resp == nil {
		resp = &runtimeResponse{Status: http.StatusNoContent}
	}
	if resp.Status < 200 || resp.Status > 599 {
		writeRuntimeJSONError(w, http.StatusInternalServerError, "接口处理失败")
		return
	}
	h := w.Header()
	for k, v := range resp.Header {
		if strings.TrimSpace(k) == "" {
			continue
		}
		h.Set(k, v)
	}
	if h.Get("Content-Type") == "" && resp.ContentType != "" {
		h.Set("Content-Type", resp.ContentType)
	}
	if h.Get("Cache-Control") == "" {
		h.Set("Cache-Control", "no-store")
	}
	if resp.Status == http.StatusNoContent || resp.Status == http.StatusNotModified {
		w.WriteHeader(resp.Status)
		return
	}
	w.WriteHeader(resp.Status)
	if !suppressBody && r.Method != http.MethodHead && len(resp.Body) > 0 {
		_, _ = w.Write(resp.Body)
	}
}

func writeRuntimeJSONError(w http.ResponseWriter, status int, message string) {
	writeJSON(w, status, map[string]any{"ok": false, "error": message})
}

func writeRuntimeTextError(w http.ResponseWriter, status int, message string) {
	w.Header().Set("Content-Type", "text/plain; charset=utf-8")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	_, _ = io.WriteString(w, message)
}

func marshalRuntimeJSON(v any) ([]byte, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		return nil, err
	}
	return bytes.TrimSuffix(buf.Bytes(), []byte("\n")), nil
}

func isNilRuntimeJSValue(v goja.Value) bool {
	return v == nil || goja.IsUndefined(v) || goja.IsNull(v)
}

func (inst *runtimeInstance) matchMount(requestPath string) (*staticMount, string, bool) {
	for i := range inst.mounts {
		m := &inst.mounts[i]
		if m.prefix == "/" {
			return m, requestPath, true
		}
		if requestPath == m.prefix {
			return m, "/", true
		}
		if strings.HasPrefix(requestPath, m.prefix+"/") {
			return m, strings.TrimPrefix(requestPath, m.prefix), true
		}
	}
	return nil, "", false
}

func (inst *runtimeInstance) isReservedStaticPath(absPath string) bool {
	clean := filepath.Clean(absPath)
	if clean == filepath.Join(inst.realSiteDir, "site.toml") || clean == filepath.Join(inst.realSiteDir, "site.json") {
		return true
	}
	if clean == filepath.Join(inst.realSiteDir, "index.js") {
		return true
	}
	if strings.EqualFold(filepath.Ext(clean), ".js") && !isWithinDir(filepath.Join(inst.realSiteDir, "public"), clean) {
		return true
	}
	return false
}

func (inst *runtimeInstance) openStaticFile(m *staticMount, rel string) (*os.File, os.FileInfo, bool) {
	if rel == "" || strings.ContainsAny(rel, "\\\x00") {
		return nil, nil, false
	}
	for _, seg := range strings.Split(rel, "/") {
		if seg == ".." {
			return nil, nil, false
		}
	}
	absLex := filepath.Join(m.dir, filepath.FromSlash(rel))
	if !isWithinDir(m.dir, absLex) || inst.isReservedStaticPath(absLex) {
		return nil, nil, false
	}
	realPath, err := filepath.EvalSymlinks(absLex)
	if err != nil || !isWithinDir(m.dir, realPath) || inst.isReservedStaticPath(realPath) {
		return nil, nil, false
	}
	f, err := m.root.Open(rel)
	if err != nil {
		return nil, nil, false
	}
	info, err := f.Stat()
	if err != nil || !info.Mode().IsRegular() {
		_ = f.Close()
		return nil, nil, false
	}
	return f, info, true
}

func (inst *runtimeInstance) serveStaticMount(w http.ResponseWriter, r *http.Request, m *staticMount, relPath string) bool {
	if relPath == "" || !strings.HasPrefix(relPath, "/") {
		return false
	}
	if strings.ContainsAny(relPath, "\\\x00") {
		return false
	}
	for _, seg := range strings.Split(relPath, "/") {
		if seg == ".." {
			return false
		}
	}
	clean := path.Clean(relPath)
	if clean == "." {
		clean = "/"
	}
	relTrim := strings.TrimPrefix(clean, "/")
	var candidates []string
	if relTrim == "" {
		candidates = []string{"index.html"}
	} else if strings.HasSuffix(relPath, "/") {
		candidates = []string{relTrim + "/index.html"}
	} else {
		candidates = []string{relTrim, relTrim + "/index.html"}
	}
	for _, cand := range candidates {
		f, info, ok := inst.openStaticFile(m, cand)
		if !ok {
			continue
		}
		ext := strings.ToLower(filepath.Ext(cand))
		if ct, ok := staticContentTypes[ext]; ok {
			w.Header().Set("Content-Type", ct)
		}
		w.Header().Set("Cache-Control", staticCacheControl(ext))
		http.ServeContent(w, r, info.Name(), info.ModTime(), f)
		_ = f.Close()
		return true
	}
	return false
}

func (inst *runtimeInstance) serveNotFound(w http.ResponseWriter, r *http.Request) {
	for i := range inst.mounts {
		m := &inst.mounts[i]
		if m.prefix != "/" {
			continue
		}
		f, _, ok := inst.openStaticFile(m, "404.html")
		if !ok {
			break
		}
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Header().Set("Cache-Control", "no-cache")
		w.WriteHeader(http.StatusNotFound)
		if r.Method != http.MethodHead {
			_, _ = io.Copy(w, f)
		}
		_ = f.Close()
		return
	}
	http.NotFound(w, r)
}

func (inst *runtimeInstance) startTimers() {
	inst.startProxies()
	for _, spec := range inst.timers {
		inst.scheduleTimer(spec)
	}
}

func (inst *runtimeInstance) scheduleTimer(spec timerSpec) {
	inst.timersMu.Lock()
	if inst.timersClosed {
		inst.timersMu.Unlock()
		return
	}
	inst.timersMu.Unlock()

	var delay time.Duration
	switch spec.kind {
	case "every":
		delay = spec.interval
	case "cron":
		next := spec.schedule.Next(time.Now())
		if next.IsZero() {
			return
		}
		delay = time.Until(next)
		if delay < time.Millisecond {
			delay = time.Millisecond
		}
	default:
		return
	}

	inst.timersMu.Lock()
	if inst.timersClosed {
		inst.timersMu.Unlock()
		return
	}
	id := inst.nextTimerID
	inst.nextTimerID++
	timer := time.NewTimer(delay)
	inst.timerCancels[id] = timer
	inst.timersMu.Unlock()

	go func() {
		select {
		case <-timer.C:
			inst.timerFired(id, spec)
		case <-inst.stopCh:
		}
	}()
}

func (inst *runtimeInstance) timerFired(id uint64, spec timerSpec) {
	inst.timersMu.Lock()
	delete(inst.timerCancels, id)
	closed := inst.timersClosed
	inst.timersMu.Unlock()
	if closed {
		return
	}
	inst.call(func() {
		inst.timersMu.Lock()
		closed := inst.timersClosed
		inst.timersMu.Unlock()
		if closed {
			return
		}
		inst.startTimerTaskOperation(spec)
	})
}

func (inst *runtimeInstance) startTimerTaskOperation(spec timerSpec) {
	op := newRuntimeOperation(inst, inst.timeout, "timer", spec.desc, func(res runtimeHandlerResult) {
		if errors.Is(res.err, errRuntimeTimeout) {
			inst.log.Error("定时任务执行超时", "site", inst.siteID, "task", spec.desc)
		} else if res.err != nil && !errors.Is(res.err, errRuntimeStopped) {
			inst.log.Error("定时任务执行失败", "site", inst.siteID, "task", spec.desc, "err", res.err)
		}
		inst.timersMu.Lock()
		closed := inst.timersClosed
		inst.timersMu.Unlock()
		if !closed {
			inst.scheduleTimer(spec)
		}
	})
	if op.isDone() {
		return
	}
	_, err := inst.runOperationJS(op, func() (goja.Value, error) {
		value, err := spec.handler(goja.Undefined())
		if err != nil {
			op.complete(runtimeHandlerResult{err: runtimeNormalizeError(err)})
			return nil, nil
		}
		if runtimeIsPromise(value) {
			inst.attachOperationPromise(op, value, func(goja.Value) runtimeHandlerResult {
				return runtimeHandlerResult{}
			})
			return nil, nil
		}
		op.complete(runtimeHandlerResult{})
		return nil, nil
	})
	if err != nil && !op.isDone() {
		op.complete(runtimeHandlerResult{err: runtimeNormalizeError(err)})
	}
}
