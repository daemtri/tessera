package main

import (
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"math"
	"net/http"
	"net/url"
	"regexp"
	"strings"
)

const maxProxyDurationMs = int64(math.MaxInt64 / 1_000_000)

var proxyStandardMethods = map[string]bool{
	http.MethodGet: true, http.MethodHead: true, http.MethodPost: true, http.MethodPut: true,
	http.MethodPatch: true, http.MethodDelete: true, http.MethodOptions: true,
}

type proxyUpstreamConfig struct {
	URL    *url.URL
	Weight int
	Backup bool
}

type proxyHealthConfig struct {
	Enabled        bool
	Path           string
	IntervalMs     int
	TimeoutMs      int
	UnhealthyAfter int
	HealthyAfter   int
	ExpectedStatus []int
}

type proxyQueryRules struct {
	Set    map[string][]string
	Add    map[string][]string
	Remove []string
}

type proxyRewriteConfig struct {
	StripPrefix string
	PathRegex   *regexp.Regexp
	Replacement string
	AddPrefix   string
	Query       proxyQueryRules
}

type proxyHeaderRules struct {
	Set    map[string][]string
	Add    map[string][]string
	Remove []string
}

type proxyTimeoutConfig struct {
	ConnectMs  int
	ResponseMs int
	IdleMs     int
}

type proxyRetryConfig struct {
	Attempts  int
	Methods   map[string]bool
	Statuses  map[int]bool
	BackoffMs int
}

type proxyTLSConfig struct {
	InsecureSkipVerify bool
	ServerName         string
	CAPem              string
	ClientCertPEM      string
	ClientKeyPEM       string
	tlsConfig          *tls.Config
}

type proxyStreamingConfig struct {
	FlushIntervalMs int
}

type proxyErrorResponse struct {
	Status  int
	Body    string
	Headers http.Header
}

type proxyConfig struct {
	Pattern        string
	Match          string
	Regex          *regexp.Regexp
	Methods        map[string]bool
	Upstreams      []proxyUpstreamConfig
	LoadBalancer   string
	HealthCheck    proxyHealthConfig
	Rewrite        proxyRewriteConfig
	PreserveHost   bool
	Host           string
	RequestHeaders proxyHeaderRules
	ResponseHeader proxyHeaderRules
	Timeouts       proxyTimeoutConfig
	Retry          proxyRetryConfig
	TLS            proxyTLSConfig
	WebSocket      bool
	Streaming      proxyStreamingConfig
	Gzip           bool
	MaxBodyBytes   int64
	ErrorResponse  proxyErrorResponse
}

func proxyMap(v any, name string) (map[string]any, error) {
	m, ok := v.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s 必须是对象", name)
	}
	return m, nil
}

func proxyString(v any, name string) (string, error) {
	s, ok := v.(string)
	if !ok {
		return "", fmt.Errorf("%s 必须是字符串", name)
	}
	return s, nil
}

func proxyBool(v any, name string) (bool, error) {
	b, ok := v.(bool)
	if !ok {
		return false, fmt.Errorf("%s 必须是布尔值", name)
	}
	return b, nil
}

func proxyInt(v any, name string) (int, error) {
	n, err := jsInt64Value(v, name)
	if err != nil {
		return 0, err
	}
	if n > int64(^uint(0)>>1) || n < -int64(^uint(0)>>1)-1 {
		return 0, fmt.Errorf("%s 超出范围", name)
	}
	return int(n), nil
}

func proxyStringSlice(v any, name string) ([]string, error) {
	switch list := v.(type) {
	case []any:
		out := make([]string, 0, len(list))
		for _, item := range list {
			s, ok := item.(string)
			if !ok {
				return nil, fmt.Errorf("%s 必须是字符串数组", name)
			}
			out = append(out, s)
		}
		return out, nil
	case []string:
		return append([]string(nil), list...), nil
	default:
		return nil, fmt.Errorf("%s 必须是字符串数组", name)
	}
}

func parseProxyStringValues(v any, name string) ([]string, error) {
	switch x := v.(type) {
	case string:
		return []string{x}, nil
	default:
		return proxyStringSlice(v, name)
	}
}

func checkProxyNames(m map[string]any, allowed map[string]bool, label string) error {
	for key := range m {
		if !allowed[key] {
			return fmt.Errorf("%s 包含未知字段 %q", label, key)
		}
	}
	return nil
}

func validateProxyHeaderValue(name, value string) error {
	if strings.ContainsAny(value, "\r\n") {
		return fmt.Errorf("header %q 值包含非法换行", name)
	}
	return nil
}

func isProxyHopByHopHeader(name string) bool {
	lower := strings.ToLower(strings.TrimSpace(name))
	switch lower {
	case "connection", "keep-alive", "te", "trailer", "transfer-encoding", "upgrade",
		"proxy-connection", "proxy-authenticate", "proxy-authorization":
		return true
	}
	return strings.HasPrefix(lower, "proxy-")
}

func parseProxyHeaderRules(v any, name string) (proxyHeaderRules, error) {
	rules := proxyHeaderRules{Set: map[string][]string{}, Add: map[string][]string{}}
	if v == nil {
		return rules, nil
	}
	m, err := proxyMap(v, name)
	if err != nil {
		return rules, err
	}
	if err := checkProxyNames(m, map[string]bool{"set": true, "add": true, "remove": true}, name); err != nil {
		return rules, err
	}
	parseMap := func(raw any, label string, dst map[string][]string) error {
		if raw == nil {
			return nil
		}
		entries, err := proxyMap(raw, label)
		if err != nil {
			return err
		}
		for key, val := range entries {
			if !httpHeaderNameRe.MatchString(key) {
				return fmt.Errorf("%s 头名称 %q 无效", label, key)
			}
			if isProxyHopByHopHeader(key) {
				return fmt.Errorf("%s 不允许设置 hop-by-hop 头 %q", label, key)
			}
			list, err := parseProxyStringValues(val, label+"."+key)
			if err != nil {
				return err
			}
			for _, item := range list {
				if err := validateProxyHeaderValue(key, item); err != nil {
					return err
				}
			}
			dst[key] = list
		}
		return nil
	}
	if v, ok := m["set"]; ok {
		if err := parseMap(v, name+".set", rules.Set); err != nil {
			return rules, err
		}
	}
	if v, ok := m["add"]; ok {
		if err := parseMap(v, name+".add", rules.Add); err != nil {
			return rules, err
		}
	}
	if v, ok := m["remove"]; ok {
		list, err := proxyStringSlice(v, name+".remove")
		if err != nil {
			return rules, err
		}
		for _, key := range list {
			if !httpHeaderNameRe.MatchString(key) {
				return rules, fmt.Errorf("%s.remove 头名称 %q 无效", name, key)
			}
		}
		rules.Remove = list
	}
	return rules, nil
}

func parseProxyQueryRules(v any, name string) (proxyQueryRules, error) {
	rules := proxyQueryRules{Set: map[string][]string{}, Add: map[string][]string{}}
	if v == nil {
		return rules, nil
	}
	m, err := proxyMap(v, name)
	if err != nil {
		return rules, err
	}
	if err := checkProxyNames(m, map[string]bool{"set": true, "add": true, "remove": true}, name); err != nil {
		return rules, err
	}
	parseMap := func(raw any, label string, dst map[string][]string) error {
		if raw == nil {
			return nil
		}
		entries, err := proxyMap(raw, label)
		if err != nil {
			return err
		}
		for key, val := range entries {
			if key == "" || strings.ContainsAny(key, "\r\n") {
				return fmt.Errorf("%s 参数名 %q 无效", label, key)
			}
			list, err := parseProxyStringValues(val, label+"."+key)
			if err != nil {
				return err
			}
			dst[key] = list
		}
		return nil
	}
	if v, ok := m["set"]; ok {
		if err := parseMap(v, name+".set", rules.Set); err != nil {
			return rules, err
		}
	}
	if v, ok := m["add"]; ok {
		if err := parseMap(v, name+".add", rules.Add); err != nil {
			return rules, err
		}
	}
	if v, ok := m["remove"]; ok {
		list, err := proxyStringSlice(v, name+".remove")
		if err != nil {
			return rules, err
		}
		rules.Remove = list
	}
	return rules, nil
}

func buildProxyTLSConfig(cfg *proxyConfig) error {
	tlsCfg := &tls.Config{
		MinVersion:         tls.VersionTLS12,
		InsecureSkipVerify: cfg.TLS.InsecureSkipVerify,
		ServerName:         cfg.TLS.ServerName,
	}
	if cfg.TLS.CAPem != "" {
		pool := x509.NewCertPool()
		if !pool.AppendCertsFromPEM([]byte(cfg.TLS.CAPem)) {
			return errors.New("tls.caPem 不是有效 PEM 证书")
		}
		tlsCfg.RootCAs = pool
	}
	if (cfg.TLS.ClientCertPEM == "") != (cfg.TLS.ClientKeyPEM == "") {
		return errors.New("tls.clientCertPem 与 tls.clientKeyPem 必须成对提供")
	}
	if cfg.TLS.ClientCertPEM != "" {
		cert, err := tls.X509KeyPair([]byte(cfg.TLS.ClientCertPEM), []byte(cfg.TLS.ClientKeyPEM))
		if err != nil {
			return fmt.Errorf("tls 客户端证书/私钥无效: %w", err)
		}
		tlsCfg.Certificates = []tls.Certificate{cert}
	}
	cfg.TLS.tlsConfig = tlsCfg
	return nil
}

func parseProxyConfig(pattern string, raw map[string]any) (*proxyConfig, error) {
	pattern = strings.TrimSpace(pattern)
	if pattern == "" || !strings.HasPrefix(pattern, "/") || strings.ContainsAny(pattern, "?#\x00") {
		return nil, fmt.Errorf("代理 pattern %q 无效（必须以 / 开头且不含 ?/#/NUL）", pattern)
	}
	cfg := &proxyConfig{
		Pattern:        pattern,
		Match:          "prefix",
		LoadBalancer:   "weightedRoundRobin",
		Upstreams:      nil,
		RequestHeaders: proxyHeaderRules{Set: map[string][]string{}, Add: map[string][]string{}},
		ResponseHeader: proxyHeaderRules{Set: map[string][]string{}, Add: map[string][]string{}},
		Timeouts:       proxyTimeoutConfig{ConnectMs: 5000, ResponseMs: 30000, IdleMs: 60000},
		Retry:          proxyRetryConfig{Attempts: 1, Methods: map[string]bool{"GET": true, "HEAD": true, "OPTIONS": true}, Statuses: map[int]bool{502: true, 503: true, 504: true}},
		WebSocket:      true,
		Streaming:      proxyStreamingConfig{FlushIntervalMs: -1},
		MaxBodyBytes:   10 << 20,
		ErrorResponse:  proxyErrorResponse{Status: http.StatusBadGateway, Body: "Bad Gateway", Headers: http.Header{}},
	}
	allowed := map[string]bool{
		"match": true, "methods": true, "upstreams": true, "loadBalancer": true, "healthCheck": true,
		"rewrite": true, "preserveHost": true, "host": true, "headers": true, "timeouts": true,
		"retry": true, "tls": true, "websocket": true, "streaming": true, "compression": true,
		"maxBodyBytes": true, "errorResponse": true,
	}
	if err := checkProxyNames(raw, allowed, "app.proxy 配置"); err != nil {
		return nil, err
	}
	if v, ok := raw["match"]; ok {
		s, err := proxyString(v, "match")
		if err != nil {
			return nil, err
		}
		cfg.Match = s
	}
	switch cfg.Match {
	case "exact", "prefix", "regex":
	default:
		return nil, fmt.Errorf("match %q 无效（支持 exact/prefix/regex）", cfg.Match)
	}
	if cfg.Match == "regex" {
		re, err := regexp.Compile(pattern)
		if err != nil {
			return nil, fmt.Errorf("代理 regex pattern 无效: %w", err)
		}
		cfg.Regex = re
	}
	if v, ok := raw["methods"]; ok {
		list, err := proxyStringSlice(v, "methods")
		if err != nil {
			return nil, err
		}
		if len(list) == 0 {
			return nil, errors.New("methods 不能为空数组")
		}
		cfg.Methods = map[string]bool{}
		for _, m := range list {
			mu := strings.ToUpper(strings.TrimSpace(m))
			if !proxyStandardMethods[mu] {
				return nil, fmt.Errorf("methods 包含不支持的方法 %q", m)
			}
			if cfg.Methods[mu] {
				return nil, fmt.Errorf("methods 中方法 %q 重复", mu)
			}
			cfg.Methods[mu] = true
		}
	}
	if v, ok := raw["upstreams"]; ok {
		var list []any
		switch x := v.(type) {
		case []any:
			list = x
		case []string:
			for _, s := range x {
				list = append(list, s)
			}
		default:
			return nil, errors.New("upstreams 必须是非空数组")
		}
		if len(list) == 0 {
			return nil, errors.New("upstreams 必须是非空数组")
		}
		for idx, item := range list {
			label := fmt.Sprintf("upstreams[%d]", idx)
			var rawURL string
			weight := 1
			backup := false
			switch x := item.(type) {
			case string:
				rawURL = x
			case map[string]any:
				if err := checkProxyNames(x, map[string]bool{"url": true, "weight": true, "backup": true}, label); err != nil {
					return nil, err
				}
				var err error
				rawURL, err = proxyString(x["url"], label+".url")
				if err != nil {
					return nil, err
				}
				if wv, exists := x["weight"]; exists {
					weight, err = proxyInt(wv, label+".weight")
					if err != nil || weight <= 0 {
						return nil, fmt.Errorf("%s.weight 必须是正整数", label)
					}
				}
				if bv, exists := x["backup"]; exists {
					backup, err = proxyBool(bv, label+".backup")
					if err != nil {
						return nil, err
					}
				}
			default:
				return nil, fmt.Errorf("%s 必须是 URL 字符串或对象", label)
			}
			u, err := url.Parse(strings.TrimSpace(rawURL))
			if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
				return nil, fmt.Errorf("%s.url %q 无效（必须是 http/https URL）", label, rawURL)
			}
			if u.User != nil || u.RawQuery != "" || u.Fragment != "" {
				return nil, fmt.Errorf("%s.url 不能包含用户信息、查询或锚点", label)
			}
			cfg.Upstreams = append(cfg.Upstreams, proxyUpstreamConfig{URL: u, Weight: weight, Backup: backup})
		}
	} else {
		return nil, errors.New("缺少 upstreams 配置")
	}
	if len(cfg.Upstreams) == 0 {
		return nil, errors.New("upstreams 不能为空")
	}
	if v, ok := raw["loadBalancer"]; ok {
		s, err := proxyString(v, "loadBalancer")
		if err != nil {
			return nil, err
		}
		cfg.LoadBalancer = s
	}
	switch cfg.LoadBalancer {
	case "roundRobin", "weightedRoundRobin", "leastConn", "random":
	default:
		return nil, fmt.Errorf("loadBalancer %q 无效", cfg.LoadBalancer)
	}
	if v, ok := raw["healthCheck"]; ok {
		hc, err := proxyMap(v, "healthCheck")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(hc, map[string]bool{"enabled": true, "path": true, "intervalMs": true, "timeoutMs": true, "unhealthyAfter": true, "healthyAfter": true, "expectedStatus": true}, "healthCheck"); err != nil {
			return nil, err
		}
		cfg.HealthCheck = proxyHealthConfig{Enabled: true, Path: "/", IntervalMs: 5000, TimeoutMs: 2000, UnhealthyAfter: 3, HealthyAfter: 2}
		if ev, ok := hc["enabled"]; ok {
			b, err := proxyBool(ev, "healthCheck.enabled")
			if err != nil {
				return nil, err
			}
			cfg.HealthCheck.Enabled = b
		}
		if pv, ok := hc["path"]; ok {
			s, err := proxyString(pv, "healthCheck.path")
			if err != nil || !strings.HasPrefix(s, "/") {
				return nil, errors.New("healthCheck.path 必须以 / 开头")
			}
			cfg.HealthCheck.Path = s
		}
		readInt := func(key string, min int) error {
			if v, ok := hc[key]; ok {
				n, err := proxyInt(v, "healthCheck."+key)
				if err != nil {
					return err
				}
				if n < min {
					return fmt.Errorf("healthCheck.%s 必须 >= %d", key, min)
				}
				if (key == "intervalMs" || key == "timeoutMs") && int64(n) > maxProxyDurationMs {
					return fmt.Errorf("healthCheck.%s 过大", key)
				}
				switch key {
				case "intervalMs":
					cfg.HealthCheck.IntervalMs = n
				case "timeoutMs":
					cfg.HealthCheck.TimeoutMs = n
				case "unhealthyAfter":
					cfg.HealthCheck.UnhealthyAfter = n
				case "healthyAfter":
					cfg.HealthCheck.HealthyAfter = n
				}
			}
			return nil
		}
		if err := readInt("intervalMs", 100); err != nil {
			return nil, err
		}
		if err := readInt("timeoutMs", 50); err != nil {
			return nil, err
		}
		if err := readInt("unhealthyAfter", 1); err != nil {
			return nil, err
		}
		if err := readInt("healthyAfter", 1); err != nil {
			return nil, err
		}
		if sv, ok := hc["expectedStatus"]; ok {
			list, ok := sv.([]any)
			if !ok || len(list) == 0 {
				return nil, errors.New("healthCheck.expectedStatus 必须是非空状态码数组")
			}
			for _, item := range list {
				n, err := proxyInt(item, "healthCheck.expectedStatus")
				if err != nil || n < 100 || n > 599 {
					return nil, errors.New("healthCheck.expectedStatus 状态码必须在 100–599")
				}
				cfg.HealthCheck.ExpectedStatus = append(cfg.HealthCheck.ExpectedStatus, n)
			}
		}
	}
	if v, ok := raw["rewrite"]; ok {
		rw, err := proxyMap(v, "rewrite")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(rw, map[string]bool{"stripPrefix": true, "pathRegex": true, "replacement": true, "addPrefix": true, "query": true}, "rewrite"); err != nil {
			return nil, err
		}
		if v, ok := rw["stripPrefix"]; ok {
			s, err := proxyString(v, "rewrite.stripPrefix")
			if err != nil || !strings.HasPrefix(s, "/") {
				return nil, errors.New("rewrite.stripPrefix 必须以 / 开头")
			}
			cfg.Rewrite.StripPrefix = s
		}
		if v, ok := rw["addPrefix"]; ok {
			s, err := proxyString(v, "rewrite.addPrefix")
			if err != nil || (s != "" && !strings.HasPrefix(s, "/")) {
				return nil, errors.New("rewrite.addPrefix 必须以 / 开头")
			}
			cfg.Rewrite.AddPrefix = s
		}
		rawRegex, hasRegex := rw["pathRegex"]
		rawRepl, hasRepl := rw["replacement"]
		if hasRegex != hasRepl {
			return nil, errors.New("rewrite.pathRegex 与 rewrite.replacement 必须同时配置")
		}
		if hasRegex {
			pat, err := proxyString(rawRegex, "rewrite.pathRegex")
			if err != nil {
				return nil, err
			}
			repl, err := proxyString(rawRepl, "rewrite.replacement")
			if err != nil {
				return nil, err
			}
			re, err := regexp.Compile(pat)
			if err != nil {
				return nil, fmt.Errorf("rewrite.pathRegex 无效: %w", err)
			}
			cfg.Rewrite.PathRegex = re
			cfg.Rewrite.Replacement = repl
		}
		if v, ok := rw["query"]; ok {
			q, err := parseProxyQueryRules(v, "rewrite.query")
			if err != nil {
				return nil, err
			}
			cfg.Rewrite.Query = q
		}
	}
	if v, ok := raw["preserveHost"]; ok {
		b, err := proxyBool(v, "preserveHost")
		if err != nil {
			return nil, err
		}
		cfg.PreserveHost = b
	}
	if v, ok := raw["host"]; ok {
		s, err := proxyString(v, "host")
		if err != nil || strings.ContainsAny(s, "\r\n") {
			return nil, errors.New("host 无效")
		}
		cfg.Host = s
	}
	if v, ok := raw["headers"]; ok {
		h, err := proxyMap(v, "headers")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(h, map[string]bool{"request": true, "response": true}, "headers"); err != nil {
			return nil, err
		}
		if v, ok := h["request"]; ok {
			r, err := parseProxyHeaderRules(v, "headers.request")
			if err != nil {
				return nil, err
			}
			cfg.RequestHeaders = r
		}
		if v, ok := h["response"]; ok {
			r, err := parseProxyHeaderRules(v, "headers.response")
			if err != nil {
				return nil, err
			}
			cfg.ResponseHeader = r
		}
	}
	if v, ok := raw["timeouts"]; ok {
		tm, err := proxyMap(v, "timeouts")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(tm, map[string]bool{"connectMs": true, "responseMs": true, "idleMs": true}, "timeouts"); err != nil {
			return nil, err
		}
		for key, dst := range map[string]*int{"connectMs": &cfg.Timeouts.ConnectMs, "responseMs": &cfg.Timeouts.ResponseMs, "idleMs": &cfg.Timeouts.IdleMs} {
			if v, ok := tm[key]; ok {
				n, err := proxyInt(v, "timeouts."+key)
				if err != nil || n <= 0 {
					return nil, fmt.Errorf("timeouts.%s 必须是正整数", key)
				}
				if int64(n) > maxProxyDurationMs {
					return nil, fmt.Errorf("timeouts.%s 过大", key)
				}
				*dst = n
			}
		}
	}
	if v, ok := raw["retry"]; ok {
		rt, err := proxyMap(v, "retry")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(rt, map[string]bool{"attempts": true, "methods": true, "statuses": true, "backoffMs": true}, "retry"); err != nil {
			return nil, err
		}
		if v, ok := rt["attempts"]; ok {
			n, err := proxyInt(v, "retry.attempts")
			if err != nil || n < 1 || n > 10 {
				return nil, errors.New("retry.attempts 必须是 1–10 的整数")
			}
			cfg.Retry.Attempts = n
		}
		if v, ok := rt["methods"]; ok {
			list, err := proxyStringSlice(v, "retry.methods")
			if err != nil {
				return nil, err
			}
			cfg.Retry.Methods = map[string]bool{}
			for _, m := range list {
				mu := strings.ToUpper(strings.TrimSpace(m))
				if !proxyStandardMethods[mu] {
					return nil, fmt.Errorf("retry.methods 包含不支持的方法 %q", m)
				}
				cfg.Retry.Methods[mu] = true
			}
		}
		if v, ok := rt["statuses"]; ok {
			list, ok := v.([]any)
			if !ok {
				return nil, errors.New("retry.statuses 必须是状态码数组")
			}
			cfg.Retry.Statuses = map[int]bool{}
			for _, item := range list {
				n, err := proxyInt(item, "retry.statuses")
				if err != nil || n < 100 || n > 599 {
					return nil, errors.New("retry.statuses 状态码必须在 100–599")
				}
				cfg.Retry.Statuses[n] = true
			}
		}
		if v, ok := rt["backoffMs"]; ok {
			n, err := proxyInt(v, "retry.backoffMs")
			if err != nil || n < 0 {
				return nil, errors.New("retry.backoffMs 必须是非负整数")
			}
			if int64(n) > maxProxyDurationMs/10 {
				return nil, errors.New("retry.backoffMs 过大")
			}
			cfg.Retry.BackoffMs = n
		}
	}
	if v, ok := raw["tls"]; ok {
		tm, err := proxyMap(v, "tls")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(tm, map[string]bool{"insecureSkipVerify": true, "serverName": true, "caPem": true, "clientCertPem": true, "clientKeyPem": true}, "tls"); err != nil {
			return nil, err
		}
		if v, ok := tm["insecureSkipVerify"]; ok {
			b, err := proxyBool(v, "tls.insecureSkipVerify")
			if err != nil {
				return nil, err
			}
			cfg.TLS.InsecureSkipVerify = b
		}
		for key, dst := range map[string]*string{"serverName": &cfg.TLS.ServerName, "caPem": &cfg.TLS.CAPem, "clientCertPem": &cfg.TLS.ClientCertPEM, "clientKeyPem": &cfg.TLS.ClientKeyPEM} {
			if v, ok := tm[key]; ok {
				s, err := proxyString(v, "tls."+key)
				if err != nil {
					return nil, err
				}
				*dst = s
			}
		}
	}
	if v, ok := raw["websocket"]; ok {
		b, err := proxyBool(v, "websocket")
		if err != nil {
			return nil, err
		}
		cfg.WebSocket = b
	}
	if v, ok := raw["streaming"]; ok {
		sm, err := proxyMap(v, "streaming")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(sm, map[string]bool{"flushIntervalMs": true}, "streaming"); err != nil {
			return nil, err
		}
		if v, ok := sm["flushIntervalMs"]; ok {
			n, err := proxyInt(v, "streaming.flushIntervalMs")
			if err != nil || n < -1 {
				return nil, errors.New("streaming.flushIntervalMs 必须 >= -1")
			}
			if n > 0 && int64(n) > maxProxyDurationMs {
				return nil, errors.New("streaming.flushIntervalMs 过大")
			}
			cfg.Streaming.FlushIntervalMs = n
		}
	}
	if v, ok := raw["compression"]; ok {
		cm, err := proxyMap(v, "compression")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(cm, map[string]bool{"gzip": true}, "compression"); err != nil {
			return nil, err
		}
		if v, ok := cm["gzip"]; ok {
			b, err := proxyBool(v, "compression.gzip")
			if err != nil {
				return nil, err
			}
			cfg.Gzip = b
		}
	}
	if v, ok := raw["maxBodyBytes"]; ok {
		n, err := proxyInt(v, "maxBodyBytes")
		if err != nil || n <= 0 {
			return nil, errors.New("maxBodyBytes 必须是正整数")
		}
		cfg.MaxBodyBytes = int64(n)
	}
	if v, ok := raw["errorResponse"]; ok {
		em, err := proxyMap(v, "errorResponse")
		if err != nil {
			return nil, err
		}
		if err := checkProxyNames(em, map[string]bool{"status": true, "body": true, "headers": true}, "errorResponse"); err != nil {
			return nil, err
		}
		if v, ok := em["status"]; ok {
			n, err := proxyInt(v, "errorResponse.status")
			if err != nil || n < 400 || n > 599 {
				return nil, errors.New("errorResponse.status 必须是 400–599 的整数")
			}
			cfg.ErrorResponse.Status = n
		}
		if v, ok := em["body"]; ok {
			s, err := proxyString(v, "errorResponse.body")
			if err != nil {
				return nil, err
			}
			cfg.ErrorResponse.Body = s
		}
		if v, ok := em["headers"]; ok {
			h, err := parseHeaderMapSimple(v, "errorResponse.headers")
			if err != nil {
				return nil, err
			}
			cfg.ErrorResponse.Headers = h
		}
	}
	if err := buildProxyTLSConfig(cfg); err != nil {
		return nil, err
	}
	return cfg, nil
}

func parseHeaderMapSimple(v any, name string) (http.Header, error) {
	m, err := proxyMap(v, name)
	if err != nil {
		return nil, err
	}
	out := http.Header{}
	for key, val := range m {
		if !httpHeaderNameRe.MatchString(key) {
			return nil, fmt.Errorf("%s 头名称 %q 无效", name, key)
		}
		if isProxyHopByHopHeader(key) {
			return nil, fmt.Errorf("%s 不允许设置 hop-by-hop 头 %q", name, key)
		}
		list, err := parseProxyStringValues(val, name+"."+key)
		if err != nil {
			return nil, err
		}
		for _, item := range list {
			if err := validateProxyHeaderValue(key, item); err != nil {
				return nil, err
			}
			out.Add(key, item)
		}
	}
	return out, nil
}
