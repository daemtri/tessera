package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"math/rand"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"strings"
	"sync"
	"sync/atomic"
	"time"
)

var errProxyNoUpstream = errors.New("没有可用的上游")

type proxyUpstreamError struct {
	Upstream string
	Err      error
}

func (e *proxyUpstreamError) Error() string { return e.Err.Error() }

func (e *proxyUpstreamError) Unwrap() error { return e.Err }

type proxyUpstream struct {
	cfg      proxyUpstreamConfig
	index    int
	healthy  atomic.Bool
	failures atomic.Int32
	success  atomic.Int32
	inflight atomic.Int64
}

var errProxyBodyTooLarge = errors.New("请求内容过大")

const proxyIdleTimeoutError = "上游响应读取超时"

type proxyRoute struct {
	cfg       *proxyConfig
	log       *slog.Logger
	siteID    string
	upstreams []*proxyUpstream
	transport *http.Transport
	rp        *httputil.ReverseProxy
	ctx       context.Context
	cancel    context.CancelFunc

	balancerMu sync.Mutex
	weights    []int
	rr         atomic.Uint64
	rng        *rand.Rand

	healthMu      sync.Mutex
	healthStarted bool
	healthCancel  context.CancelFunc
	healthWG      sync.WaitGroup
}

type proxyRoundTripper struct {
	route *proxyRoute
}

func (t *proxyRoundTripper) RoundTrip(req *http.Request) (*http.Response, error) {
	return t.route.roundTrip(req)
}

func newProxyRoute(siteID string, log *slog.Logger, cfg *proxyConfig) *proxyRoute {
	if log == nil {
		log = slog.Default()
	}
	routeCtx, routeCancel := context.WithCancel(context.Background())
	route := &proxyRoute{
		cfg:     cfg,
		log:     log,
		siteID:  siteID,
		weights: make([]int, len(cfg.Upstreams)),
		rng:     rand.New(rand.NewSource(time.Now().UnixNano())),
		ctx:     routeCtx,
		cancel:  routeCancel,
	}
	for i, uc := range cfg.Upstreams {
		u := &proxyUpstream{cfg: uc, index: i}
		u.healthy.Store(true)
		route.upstreams = append(route.upstreams, u)
	}
	connectTimeout := time.Duration(cfg.Timeouts.ConnectMs) * time.Millisecond
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.Proxy = nil
	transport.DialContext = (&net.Dialer{Timeout: connectTimeout, KeepAlive: 30 * time.Second}).DialContext
	transport.TLSClientConfig = cfg.TLS.tlsConfig
	transport.DisableCompression = true
	transport.ResponseHeaderTimeout = time.Duration(cfg.Timeouts.ResponseMs) * time.Millisecond
	transport.IdleConnTimeout = time.Duration(cfg.Timeouts.IdleMs) * time.Millisecond
	transport.ForceAttemptHTTP2 = true
	route.transport = transport

	flush := time.Duration(cfg.Streaming.FlushIntervalMs) * time.Millisecond
	if cfg.Streaming.FlushIntervalMs < 0 {
		flush = -1
	}
	route.rp = &httputil.ReverseProxy{
		Rewrite:        route.rewriteRequest,
		Transport:      &proxyRoundTripper{route: route},
		FlushInterval:  flush,
		ModifyResponse: route.modifyResponse,
		ErrorHandler:   route.handleProxyError,
	}
	return route
}

func (r *proxyRoute) matchesMethod(method string) bool {
	if r.cfg.Methods == nil {
		return proxyStandardMethods[method]
	}
	return r.cfg.Methods[method]
}

func (r *proxyRoute) matchesPath(path string) bool {
	switch r.cfg.Match {
	case "exact":
		return path == r.cfg.Pattern
	case "prefix":
		if r.cfg.Pattern == "/" {
			return true
		}
		if strings.HasSuffix(r.cfg.Pattern, "/") {
			return strings.HasPrefix(path, r.cfg.Pattern)
		}
		return path == r.cfg.Pattern || strings.HasPrefix(path, r.cfg.Pattern+"/")
	case "regex":
		return r.cfg.Regex != nil && r.cfg.Regex.MatchString(path)
	}
	return false
}

func (r *proxyRoute) startHealth() {
	if !r.cfg.HealthCheck.Enabled {
		return
	}
	r.healthMu.Lock()
	if r.healthStarted {
		r.healthMu.Unlock()
		return
	}
	ctx, cancel := context.WithCancel(r.ctx)
	r.healthCancel = cancel
	r.healthStarted = true
	r.healthMu.Unlock()

	hc := r.cfg.HealthCheck
	for _, up := range r.upstreams {
		u := up
		r.healthWG.Add(1)
		go func() {
			defer r.healthWG.Done()
			r.probeUpstream(ctx, u)
			ticker := time.NewTicker(time.Duration(hc.IntervalMs) * time.Millisecond)
			defer ticker.Stop()
			for {
				select {
				case <-ctx.Done():
					return
				case <-ticker.C:
					r.probeUpstream(ctx, u)
				}
			}
		}()
	}
}

func (r *proxyRoute) stopHealth() {
	r.healthMu.Lock()
	cancel := r.healthCancel
	if !r.healthStarted {
		r.healthMu.Unlock()
		return
	}
	r.healthStarted = false
	r.healthCancel = nil
	r.healthMu.Unlock()
	if cancel != nil {
		cancel()
	}
	r.healthWG.Wait()
}

func (r *proxyRoute) probeUpstream(ctx context.Context, up *proxyUpstream) {
	hc := r.cfg.HealthCheck
	u := *up.cfg.URL
	u.Path = joinProxyPath(u.Path, hc.Path)
	u.RawQuery = ""
	reqCtx, cancel := context.WithTimeout(ctx, time.Duration(hc.TimeoutMs)*time.Millisecond)
	defer cancel()
	req, err := http.NewRequestWithContext(reqCtx, http.MethodGet, u.String(), nil)
	ok := false
	if err == nil {
		client := &http.Client{
			Transport: r.transport,
			CheckRedirect: func(req *http.Request, via []*http.Request) error {
				return http.ErrUseLastResponse
			},
		}
		resp, err := client.Do(req)
		if err == nil {
			_, readErr := io.Copy(io.Discard, io.LimitReader(resp.Body, 4096))
			_ = resp.Body.Close()
			if readErr == nil {
				if len(hc.ExpectedStatus) == 0 {
					ok = resp.StatusCode >= 200 && resp.StatusCode < 300
				} else {
					for _, code := range hc.ExpectedStatus {
						if resp.StatusCode == code {
							ok = true
							break
						}
					}
				}
			}
		}
	}
	if ok {
		up.failures.Store(0)
		count := int(up.success.Add(1))
		if count >= hc.HealthyAfter && !up.healthy.Swap(true) {
			r.log.Info("上游健康检查恢复", "site", r.siteID, "pattern", r.cfg.Pattern, "upstream", up.cfg.URL.Redacted())
		}
		return
	}
	up.success.Store(0)
	count := int(up.failures.Add(1))
	if count >= hc.UnhealthyAfter && up.healthy.Swap(false) {
		r.log.Warn("上游健康检查失败", "site", r.siteID, "pattern", r.cfg.Pattern, "upstream", up.cfg.URL.Redacted(), "err", "状态码或探测请求失败")
	}
}

func (r *proxyRoute) pickUpstream(exclude map[int]bool) *proxyUpstream {
	var primaries, backups []*proxyUpstream
	for _, up := range r.upstreams {
		if exclude[up.index] || !up.healthy.Load() {
			continue
		}
		if up.cfg.Backup {
			backups = append(backups, up)
		} else {
			primaries = append(primaries, up)
		}
	}
	candidates := primaries
	if len(candidates) == 0 {
		candidates = backups
	}
	if len(candidates) == 0 {
		return nil
	}
	var selected *proxyUpstream
	switch r.cfg.LoadBalancer {
	case "roundRobin":
		n := r.rr.Add(1) - 1
		selected = candidates[n%uint64(len(candidates))]
	case "leastConn":
		start := int(r.rr.Add(1)-1) % len(candidates)
		for i := 0; i < len(candidates); i++ {
			u := candidates[(start+i)%len(candidates)]
			if selected == nil || u.inflight.Load() < selected.inflight.Load() {
				selected = u
			}
		}
	case "random":
		total := 0
		for _, u := range candidates {
			total += u.cfg.Weight
		}
		r.balancerMu.Lock()
		n := r.rng.Intn(total)
		r.balancerMu.Unlock()
		for _, u := range candidates {
			if n < u.cfg.Weight {
				selected = u
				break
			}
			n -= u.cfg.Weight
		}
	default: // weightedRoundRobin
		r.balancerMu.Lock()
		total := 0
		for _, u := range candidates {
			r.weights[u.index] += u.cfg.Weight
			total += u.cfg.Weight
			if selected == nil || r.weights[u.index] > r.weights[selected.index] {
				selected = u
			}
		}
		if selected != nil {
			r.weights[selected.index] -= total
		}
		r.balancerMu.Unlock()
	}
	if selected != nil {
		selected.inflight.Add(1)
	}
	return selected
}

func (r *proxyRoute) rewriteRequest(pr *httputil.ProxyRequest) {
	in, out := pr.In, pr.Out
	out.URL.Scheme = ""
	out.URL.Host = ""
	out.URL.User = nil
	path := in.URL.Path
	if path == "" {
		path = "/"
	}
	if r.cfg.Rewrite.StripPrefix != "" {
		path = stripProxyPathPrefix(path, r.cfg.Rewrite.StripPrefix)
	}
	if r.cfg.Rewrite.PathRegex != nil {
		path = r.cfg.Rewrite.PathRegex.ReplaceAllString(path, r.cfg.Rewrite.Replacement)
	}
	if r.cfg.Rewrite.AddPrefix != "" {
		path = joinProxyPath(r.cfg.Rewrite.AddPrefix, path)
	}
	if !strings.HasPrefix(path, "/") {
		path = "/" + path
	}
	out.URL.Path = path
	out.URL.RawPath = ""

	q := in.URL.Query()
	for _, key := range r.cfg.Rewrite.Query.Remove {
		q.Del(key)
	}
	for key, vals := range r.cfg.Rewrite.Query.Set {
		q.Del(key)
		for _, v := range vals {
			q.Add(key, v)
		}
	}
	for key, vals := range r.cfg.Rewrite.Query.Add {
		for _, v := range vals {
			q.Add(key, v)
		}
	}
	out.URL.RawQuery = q.Encode()

	clientIP := in.RemoteAddr
	if host, _, err := net.SplitHostPort(clientIP); err == nil {
		clientIP = host
	}
	if clientIP != "" {
		if existing := strings.TrimSpace(in.Header.Get("X-Forwarded-For")); existing != "" {
			out.Header.Set("X-Forwarded-For", existing+", "+clientIP)
		} else {
			out.Header.Set("X-Forwarded-For", clientIP)
		}
	}
	proto := "http"
	if in.TLS != nil {
		proto = "https"
	} else if xf := firstHeaderToken(in.Header.Get("X-Forwarded-Proto")); xf != "" {
		proto = xf
	}
	out.Header.Set("X-Forwarded-Proto", proto)
	out.Header.Set("X-Forwarded-Host", in.Host)
	removeProxyPrefixHeaders(out.Header)

	applyProxyHeaderRules(out.Header, r.cfg.RequestHeaders)
	if r.cfg.PreserveHost {
		out.Host = in.Host
	} else if r.cfg.Host != "" {
		out.Host = r.cfg.Host
	} else {
		out.Host = ""
	}
	if !r.cfg.Gzip {
		out.Header.Del("Accept-Encoding")
	}
}

func applyProxyHeaderRules(h http.Header, rules proxyHeaderRules) {
	for _, key := range rules.Remove {
		h.Del(key)
	}
	for key, vals := range rules.Set {
		h.Del(key)
		for _, v := range vals {
			h.Add(key, v)
		}
	}
	for key, vals := range rules.Add {
		for _, v := range vals {
			h.Add(key, v)
		}
	}
}

func removeProxyPrefixHeaders(h http.Header) {
	for key := range h {
		if strings.HasPrefix(strings.ToLower(key), "proxy-") {
			delete(h, key)
		}
	}
}

func (r *proxyRoute) modifyResponse(resp *http.Response) error {
	removeProxyPrefixHeaders(resp.Header)
	applyProxyHeaderRules(resp.Header, r.cfg.ResponseHeader)
	return nil
}

func (r *proxyRoute) handleProxyError(w http.ResponseWriter, req *http.Request, err error) {
	if errors.Is(err, errProxyBodyTooLarge) {
		writeRuntimeJSONError(w, http.StatusRequestEntityTooLarge, "请求内容过大")
		return
	}
	if req.Context().Err() != nil && r.ctx.Err() == nil {
		return
	}
	upstream := ""
	var ue *proxyUpstreamError
	if errors.As(err, &ue) {
		upstream = ue.Upstream
	}
	r.log.Warn("反向代理请求失败",
		"site", r.siteID,
		"pattern", r.cfg.Pattern,
		"upstream", upstream,
		"method", req.Method,
		"path", req.URL.Path,
		"err", err,
	)
	h := w.Header()
	for key, vals := range r.cfg.ErrorResponse.Headers {
		for _, v := range vals {
			h.Add(key, v)
		}
	}
	if h.Get("Content-Type") == "" {
		h.Set("Content-Type", "text/plain; charset=utf-8")
	}
	w.WriteHeader(r.cfg.ErrorResponse.Status)
	_, _ = io.WriteString(w, r.cfg.ErrorResponse.Body)
}

func stripProxyPathPrefix(path, prefix string) string {
	if prefix == "" || prefix == "/" {
		return path
	}
	if strings.HasSuffix(prefix, "/") {
		if strings.HasPrefix(path, prefix) {
			rest := strings.TrimPrefix(path, prefix)
			if rest == "" {
				return "/"
			}
			return "/" + rest
		}
		return path
	}
	if path == prefix {
		return "/"
	}
	if strings.HasPrefix(path, prefix+"/") {
		return path[len(prefix):]
	}
	return path
}

func joinProxyPath(base, reqPath string) string {
	if base == "" || base == "/" {
		if reqPath == "" {
			return "/"
		}
		return reqPath
	}
	if reqPath == "" || reqPath == "/" {
		return base
	}
	return strings.TrimRight(base, "/") + "/" + strings.TrimLeft(reqPath, "/")
}

type proxyTrackingBody struct {
	io.ReadCloser
	once    sync.Once
	release func()
}

func (b *proxyTrackingBody) Close() error {
	err := b.ReadCloser.Close()
	b.once.Do(b.release)
	return err
}

type proxyRequestState struct {
	mu      sync.Mutex
	closers []func()
	closed  bool
}

func (s *proxyRequestState) addCloser(fn func()) {
	s.mu.Lock()
	if s.closed {
		s.mu.Unlock()
		fn()
		return
	}
	s.closers = append(s.closers, fn)
	s.mu.Unlock()
}

func (s *proxyRequestState) closeAll() {
	s.mu.Lock()
	fns := s.closers
	s.closers = nil
	s.closed = true
	s.mu.Unlock()
	for _, fn := range fns {
		fn()
	}
}

type proxyRequestStateKey struct{}

func (r *proxyRoute) wrapResponseBody(resp *http.Response, release func()) {
	if resp.StatusCode == http.StatusSwitchingProtocols {
		if rwc, ok := resp.Body.(io.ReadWriteCloser); ok {
			wrapped := &proxyTrackingUpgradeRW{ReadWriteCloser: rwc, release: release}
			resp.Body = wrapped
			if resp.Request != nil {
				if state, ok := resp.Request.Context().Value(proxyRequestStateKey{}).(*proxyRequestState); ok && state != nil {
					state.addCloser(func() { _ = wrapped.Close() })
				}
			}
			return
		}
		if resp.Body != nil {
			_ = resp.Body.Close()
		}
		release()
		return
	}
	if resp.Body == nil || resp.Body == http.NoBody {
		release()
		return
	}
	var body io.ReadCloser = resp.Body
	if r.cfg.Timeouts.IdleMs > 0 {
		ctx := context.Background()
		if resp.Request != nil {
			ctx = resp.Request.Context()
		}
		body = &proxyIdleTimeoutBody{
			ReadCloser: body,
			idle:       time.Duration(r.cfg.Timeouts.IdleMs) * time.Millisecond,
			ctx:        ctx,
		}
	}
	resp.Body = &proxyTrackingBody{ReadCloser: body, release: release}
}

type proxyTrackingUpgradeRW struct {
	io.ReadWriteCloser
	once    sync.Once
	release func()
}

func (b *proxyTrackingUpgradeRW) Close() error {
	err := b.ReadWriteCloser.Close()
	b.once.Do(b.release)
	return err
}

type proxyLimitedBody struct {
	io.ReadCloser
	remaining int64
	exceeded  atomic.Bool
}

func (b *proxyLimitedBody) Read(p []byte) (int, error) {
	if b.exceeded.Load() {
		return 0, errProxyBodyTooLarge
	}
	if b.remaining < 0 {
		return 0, errProxyBodyTooLarge
	}
	if int64(len(p)) > b.remaining+1 {
		p = p[:b.remaining+1]
	}
	n, err := b.ReadCloser.Read(p)
	if int64(n) > b.remaining {
		b.exceeded.Store(true)
		return 0, errProxyBodyTooLarge
	}
	b.remaining -= int64(n)
	return n, err
}

type proxyBodyLimitKey struct{}

type proxyIdleTimeoutBody struct {
	io.ReadCloser
	idle time.Duration
	ctx  context.Context
}

func (b *proxyIdleTimeoutBody) Read(p []byte) (int, error) {
	type readResult struct {
		n   int
		err error
	}
	ch := make(chan readResult, 1)
	go func() {
		n, err := b.ReadCloser.Read(p)
		ch <- readResult{n: n, err: err}
	}()
	timer := time.NewTimer(b.idle)
	defer timer.Stop()
	select {
	case res := <-ch:
		return res.n, res.err
	case <-timer.C:
		_ = b.ReadCloser.Close()
		<-ch
		return 0, errors.New(proxyIdleTimeoutError)
	case <-b.ctx.Done():
		_ = b.ReadCloser.Close()
		<-ch
		return 0, b.ctx.Err()
	}
}

func (b *proxyIdleTimeoutBody) Close() error {
	return b.ReadCloser.Close()
}

func (r *proxyRoute) roundTrip(req *http.Request) (*http.Response, error) {
	attempts := r.cfg.Retry.Attempts
	if attempts < 1 {
		attempts = 1
	}
	if !r.cfg.Retry.Methods[req.Method] {
		attempts = 1
	}
	var lastErr error
	exclude := map[int]bool{}
	for attempt := 0; attempt < attempts; attempt++ {
		if attempt > 0 {
			backoff := time.Duration(r.cfg.Retry.BackoffMs*attempt) * time.Millisecond
			if backoff > 0 {
				timer := time.NewTimer(backoff)
				select {
				case <-req.Context().Done():
					timer.Stop()
					return nil, req.Context().Err()
				case <-timer.C:
				}
			}
			if req.Context().Err() != nil {
				return nil, req.Context().Err()
			}
		}
		up := r.pickUpstream(exclude)
		if up == nil && attempt > 0 {
			exclude = map[int]bool{}
			up = r.pickUpstream(exclude)
		}
		if up == nil {
			if lastErr != nil {
				return nil, lastErr
			}
			return nil, errProxyNoUpstream
		}
		exclude[up.index] = true
		outReq := req.Clone(req.Context())
		outReq.URL.Scheme = up.cfg.URL.Scheme
		outReq.URL.Host = up.cfg.URL.Host
		outReq.URL.User = nil
		outReq.URL.Path = joinProxyPath(up.cfg.URL.Path, req.URL.Path)
		outReq.URL.RawPath = ""
		if outReq.Host == "" {
			outReq.Host = up.cfg.URL.Host
		}
		if req.Body != nil && req.Body != http.NoBody && req.GetBody != nil {
			body, err := req.GetBody()
			if err != nil {
				up.inflight.Add(-1)
				return nil, err
			}
			outReq.Body = body
		}
		resp, err := r.transport.RoundTrip(outReq)
		if err != nil {
			up.inflight.Add(-1)
			if errors.Is(err, errProxyBodyTooLarge) {
				lastErr = errProxyBodyTooLarge
			} else if lim, ok := req.Context().Value(proxyBodyLimitKey{}).(*proxyLimitedBody); ok && lim.exceeded.Load() {
				lastErr = errProxyBodyTooLarge
			} else {
				lastErr = &proxyUpstreamError{Upstream: up.cfg.URL.String(), Err: sanitizeProxyError(err)}
			}
			if !errors.Is(lastErr, errProxyBodyTooLarge) && attempt+1 < attempts && req.Context().Err() == nil && r.cfg.Retry.Methods[req.Method] {
				continue
			}
			return nil, lastErr
		}
		release := func() { up.inflight.Add(-1) }
		if resp.StatusCode != http.StatusSwitchingProtocols && r.cfg.Retry.Statuses[resp.StatusCode] && attempt+1 < attempts && r.cfg.Retry.Methods[req.Method] {
			if resp.Body != nil {
				_ = resp.Body.Close()
			}
			release()
			continue
		}
		r.wrapResponseBody(resp, release)
		return resp, nil
	}
	if lastErr != nil {
		return nil, lastErr
	}
	return nil, errProxyNoUpstream
}

func sanitizeProxyError(err error) error {
	if errors.Is(err, context.DeadlineExceeded) {
		return errors.New("上游请求超时")
	}
	if errors.Is(err, context.Canceled) {
		return errors.New("上游请求已取消")
	}
	var ue *url.Error
	if errors.As(err, &ue) {
		return fmt.Errorf("上游请求失败: %v", ue.Err)
	}
	return fmt.Errorf("上游请求失败: %v", err)
}

func (r *proxyRoute) ServeHTTP(w http.ResponseWriter, req *http.Request) {
	if !r.cfg.WebSocket && strings.TrimSpace(req.Header.Get("Upgrade")) != "" {
		http.Error(w, "Upgrade Not Supported", http.StatusUpgradeRequired)
		return
	}
	ctx, cancel := context.WithCancel(req.Context())
	stop := context.AfterFunc(r.ctx, cancel)
	state := &proxyRequestState{}
	defer func() {
		state.closeAll()
		stop()
		cancel()
	}()
	req = req.WithContext(context.WithValue(ctx, proxyRequestStateKey{}, state))

	if req.ContentLength > r.cfg.MaxBodyBytes {
		writeRuntimeJSONError(w, http.StatusRequestEntityTooLarge, "请求内容过大")
		return
	}
	method := strings.ToUpper(req.Method)
	needBuffer := r.cfg.Retry.Attempts > 1 && r.cfg.Retry.Methods[method] && req.Body != nil && req.Body != http.NoBody
	if needBuffer {
		body, err := io.ReadAll(io.LimitReader(req.Body, r.cfg.MaxBodyBytes+1))
		_ = req.Body.Close()
		if err != nil {
			writeRuntimeJSONError(w, http.StatusBadRequest, "请求内容读取失败")
			return
		}
		if int64(len(body)) > r.cfg.MaxBodyBytes {
			writeRuntimeJSONError(w, http.StatusRequestEntityTooLarge, "请求内容过大")
			return
		}
		if len(body) > 0 {
			req.Body = io.NopCloser(bytes.NewReader(body))
			req.ContentLength = int64(len(body))
			req.GetBody = func() (io.ReadCloser, error) {
				return io.NopCloser(bytes.NewReader(body)), nil
			}
		} else {
			req.Body = http.NoBody
			req.ContentLength = 0
			req.GetBody = nil
		}
	} else if req.Body != nil && req.Body != http.NoBody {
		limited := &proxyLimitedBody{ReadCloser: req.Body, remaining: r.cfg.MaxBodyBytes}
		req = req.WithContext(context.WithValue(req.Context(), proxyBodyLimitKey{}, limited))
		req.Body = limited
		req.GetBody = nil
	} else {
		req.Body = http.NoBody
		req.ContentLength = 0
		req.GetBody = nil
	}
	r.rp.ServeHTTP(w, req)
}

func validateProxyConfigValue(v any, path string) error {
	nodes := 0
	return validateProxyConfigValueDepth(v, path, 0, &nodes)
}

func validateProxyConfigValueDepth(v any, path string, depth int, nodes *int) error {
	if depth > 64 {
		return fmt.Errorf("%s 嵌套过深或包含循环引用", path)
	}
	(*nodes)++
	if *nodes > 10000 {
		return fmt.Errorf("%s 配置项过多", path)
	}
	switch x := v.(type) {
	case nil, bool, string, int, int32, int64, float64:
		return nil
	case []any:
		for i, item := range x {
			if err := validateProxyConfigValueDepth(item, fmt.Sprintf("%s[%d]", path, i), depth+1, nodes); err != nil {
				return err
			}
		}
		return nil
	case []string:
		return nil
	case map[string]any:
		for key, item := range x {
			if err := validateProxyConfigValueDepth(item, path+"."+key, depth+1, nodes); err != nil {
				return err
			}
		}
		return nil
	default:
		return fmt.Errorf("%s 包含不支持的值类型 %T（仅支持纯配置值，不支持函数等）", path, v)
	}
}

func proxyPathIsSafe(path string) bool {
	if strings.ContainsAny(path, "\\\x00") {
		return false
	}
	for _, seg := range strings.Split(path, "/") {
		if seg == ".." {
			return false
		}
	}
	return true
}

func (inst *runtimeInstance) registerProxy(pattern string, raw map[string]any) error {
	cfg, err := parseProxyConfig(pattern, raw)
	if err != nil {
		return err
	}
	for _, existing := range inst.proxies {
		if existing.cfg.Pattern == cfg.Pattern {
			return fmt.Errorf("代理 pattern %q 重复注册", cfg.Pattern)
		}
	}
	route := newProxyRoute(inst.siteID, inst.log, cfg)
	inst.proxies = append(inst.proxies, route)
	return nil
}

func (inst *runtimeInstance) matchProxy(req *http.Request) *proxyRoute {
	if len(inst.proxies) == 0 {
		return nil
	}
	method := strings.ToUpper(req.Method)
	path := req.URL.Path
	if path == "" {
		path = "/"
	}
	if !proxyPathIsSafe(path) {
		return nil
	}
	var bestPrefix *proxyRoute
	var firstRegex *proxyRoute
	for _, route := range inst.proxies {
		if !route.matchesMethod(method) || !route.matchesPath(path) {
			continue
		}
		switch route.cfg.Match {
		case "exact":
			return route
		case "prefix":
			if bestPrefix == nil || len(route.cfg.Pattern) > len(bestPrefix.cfg.Pattern) {
				bestPrefix = route
			}
		case "regex":
			if firstRegex == nil {
				firstRegex = route
			}
		}
	}
	if bestPrefix != nil {
		return bestPrefix
	}
	return firstRegex
}

func (inst *runtimeInstance) startProxies() {
	for _, route := range inst.proxies {
		route.startHealth()
	}
}

func (inst *runtimeInstance) stopProxies() {
	for _, route := range inst.proxies {
		route.cancel()
		route.stopHealth()
		route.transport.CloseIdleConnections()
	}
}
