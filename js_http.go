package main

import (
	"bufio"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/tls"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strings"
	"time"

	"github.com/dop251/goja"
)

var httpHeaderNameRe = regexp.MustCompile(`^[!#$%&'*+\-.^_` + "`" + `|~0-9A-Za-z]+$`)

type jsHTTPOptions struct {
	Method           string
	Headers          http.Header
	Query            map[string]any
	Body             []byte
	HasBody          bool
	Timeout          time.Duration
	FollowRedirects  bool
	MaxRedirects     int
	MaxRequestBytes  int64
	MaxResponseBytes int64
	Decompress       bool
	ResponseEncoding string
	TLS              *jsHTTPTLS
}

type jsHTTPTLS struct {
	InsecureSkipVerify bool
	ServerName         string
	CAPem              string
	ClientCertPEM      string
	ClientKeyPEM       string
}

func requireHTTPOperation(inst *runtimeInstance) *runtimeOperation {
	if inst.loading || inst.currentOp == nil {
		panic(inst.vm.NewGoError(errors.New("HTTP 请求只能在请求处理器或定时任务中调用")))
	}
	if inst.currentOp.isDone() {
		panic(inst.vm.NewGoError(errors.New("操作已结束，不能执行 HTTP 请求")))
	}
	return inst.currentOp
}

func parseHTTPHeaders(raw any, name string) (http.Header, error) {
	if raw == nil {
		return http.Header{}, nil
	}
	m, ok := raw.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s 必须是对象", name)
	}
	headers := http.Header{}
	for key, val := range m {
		if !httpHeaderNameRe.MatchString(key) {
			return nil, fmt.Errorf("%s 头名称 %q 无效", name, key)
		}
		add := func(s string) error {
			if strings.ContainsAny(s, "\r\n") {
				return fmt.Errorf("%s.%s 值包含非法换行", name, key)
			}
			headers.Add(key, s)
			return nil
		}
		switch v := val.(type) {
		case nil:
		case string:
			if err := add(v); err != nil {
				return nil, err
			}
		case []any:
			for _, item := range v {
				s, ok := item.(string)
				if !ok {
					return nil, fmt.Errorf("%s.%s 值必须是字符串或字符串数组", name, key)
				}
				if err := add(s); err != nil {
					return nil, err
				}
			}
		case []string:
			for _, s := range v {
				if err := add(s); err != nil {
					return nil, err
				}
			}
		default:
			return nil, fmt.Errorf("%s.%s 值必须是字符串或字符串数组", name, key)
		}
	}
	return headers, nil
}

func parseHTTPOptions(raw map[string]any, defaultMethod string) (jsHTTPOptions, error) {
	opts := jsHTTPOptions{
		Method:           defaultMethod,
		Headers:          http.Header{},
		FollowRedirects:  true,
		MaxRedirects:     5,
		MaxRequestBytes:  4 << 20,
		MaxResponseBytes: 4 << 20,
		Decompress:       true,
		ResponseEncoding: "utf8",
	}
	autoJSONContentType := false
	for key, val := range raw {
		switch key {
		case "method":
			s, ok := val.(string)
			if !ok {
				return opts, errors.New("method 必须是字符串")
			}
			opts.Method = strings.ToUpper(strings.TrimSpace(s))
		case "headers":
			h, err := parseHTTPHeaders(val, "headers")
			if err != nil {
				return opts, err
			}
			opts.Headers = h
		case "query":
			m, ok := val.(map[string]any)
			if !ok {
				return opts, errors.New("query 必须是对象")
			}
			opts.Query = m
		case "body":
			opts.HasBody = true
			switch b := val.(type) {
			case nil:
				opts.HasBody = false
			case string:
				opts.Body = []byte(b)
			default:
				encoded, err := json.Marshal(b)
				if err != nil {
					return opts, fmt.Errorf("body 无法 JSON 序列化: %w", err)
				}
				opts.Body = encoded
				autoJSONContentType = true
			}
		case "timeoutMs":
			n, err := jsInt64Value(val, "timeoutMs")
			if err != nil || n <= 0 {
				return opts, errors.New("timeoutMs 必须是正整数")
			}
			opts.Timeout = time.Duration(n) * time.Millisecond
		case "followRedirects":
			b, ok := val.(bool)
			if !ok {
				return opts, errors.New("followRedirects 必须是布尔值")
			}
			opts.FollowRedirects = b
		case "maxRedirects":
			n, err := jsInt64Value(val, "maxRedirects")
			if err != nil || n < 0 {
				return opts, errors.New("maxRedirects 必须是非负整数")
			}
			opts.MaxRedirects = int(n)
		case "maxRequestBytes":
			n, err := jsInt64Value(val, "maxRequestBytes")
			if err != nil || n <= 0 {
				return opts, errors.New("maxRequestBytes 必须是正整数")
			}
			opts.MaxRequestBytes = n
		case "maxResponseBytes":
			n, err := jsInt64Value(val, "maxResponseBytes")
			if err != nil || n <= 0 {
				return opts, errors.New("maxResponseBytes 必须是正整数")
			}
			opts.MaxResponseBytes = n
		case "decompress":
			b, ok := val.(bool)
			if !ok {
				return opts, errors.New("decompress 必须是布尔值")
			}
			opts.Decompress = b
		case "responseEncoding":
			s, ok := val.(string)
			if !ok || (s != "utf8" && s != "base64") {
				return opts, errors.New("responseEncoding 必须是 utf8 或 base64")
			}
			opts.ResponseEncoding = s
		case "tls":
			hasTLS := val != nil
			if hasTLS {
				tlsMap, ok := val.(map[string]any)
				if !ok {
					return opts, errors.New("tls 必须是对象")
				}
				t := &jsHTTPTLS{}
				for k, tv := range tlsMap {
					switch k {
					case "insecureSkipVerify":
						b, ok := tv.(bool)
						if !ok {
							return opts, errors.New("tls.insecureSkipVerify 必须是布尔值")
						}
						t.InsecureSkipVerify = b
					case "serverName":
						s, ok := tv.(string)
						if !ok {
							return opts, errors.New("tls.serverName 必须是字符串")
						}
						t.ServerName = s
					case "caPem":
						s, ok := tv.(string)
						if !ok {
							return opts, errors.New("tls.caPem 必须是字符串")
						}
						t.CAPem = s
					case "clientCertPem":
						s, ok := tv.(string)
						if !ok {
							return opts, errors.New("tls.clientCertPem 必须是字符串")
						}
						t.ClientCertPEM = s
					case "clientKeyPem":
						s, ok := tv.(string)
						if !ok {
							return opts, errors.New("tls.clientKeyPem 必须是字符串")
						}
						t.ClientKeyPEM = s
					default:
						return opts, fmt.Errorf("tls 包含未知字段 %q", k)
					}
				}
				if (t.ClientCertPEM == "") != (t.ClientKeyPEM == "") {
					return opts, errors.New("tls.clientCertPem 与 tls.clientKeyPem 必须成对提供")
				}
				opts.TLS = t
			}
		default:
			return opts, fmt.Errorf("http 选项包含未知字段 %q", key)
		}
	}
	if autoJSONContentType && opts.Headers.Get("Content-Type") == "" {
		opts.Headers.Set("Content-Type", "application/json")
	}
	if opts.Method == "" || !httpHeaderNameRe.MatchString(opts.Method) {
		return opts, fmt.Errorf("HTTP 方法 %q 无效", opts.Method)
	}
	if !opts.HasBody && opts.Method != http.MethodGet && opts.Method != http.MethodHead && opts.Method != http.MethodDelete && opts.Method != http.MethodOptions {
		// Allow empty body requests (e.g. POST without body).
	}
	return opts, nil
}

func buildHTTPTLSConfig(opts *jsHTTPTLS) (*tls.Config, error) {
	cfg := &tls.Config{MinVersion: tls.VersionTLS12}
	if opts == nil {
		return cfg, nil
	}
	cfg.InsecureSkipVerify = opts.InsecureSkipVerify
	cfg.ServerName = opts.ServerName
	if opts.CAPem != "" {
		pool := x509.NewCertPool()
		if !pool.AppendCertsFromPEM([]byte(opts.CAPem)) {
			return nil, errors.New("tls.caPem 不是有效 PEM 证书")
		}
		cfg.RootCAs = pool
	}
	if opts.ClientCertPEM != "" {
		cert, err := tls.X509KeyPair([]byte(opts.ClientCertPEM), []byte(opts.ClientKeyPEM))
		if err != nil {
			return nil, fmt.Errorf("tls 客户端证书/私钥无效: %w", err)
		}
		cfg.Certificates = []tls.Certificate{cert}
	}
	return cfg, nil
}

func buildHTTPURL(raw string, query map[string]any) (*url.URL, error) {
	u, err := url.Parse(strings.TrimSpace(raw))
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return nil, errors.New("URL 必须是合法的 http:// 或 https:// 地址")
	}
	if query != nil {
		q := u.Query()
		for key, val := range query {
			switch v := val.(type) {
			case nil:
				continue
			case []any:
				q.Del(key)
				for _, item := range v {
					s, ok := jsHTTPQueryScalar(item)
					if !ok {
						return nil, fmt.Errorf("query.%s 数组元素必须是标量值", key)
					}
					q.Add(key, s)
				}
			case []string:
				q.Del(key)
				for _, s := range v {
					q.Add(key, s)
				}
			default:
				s, ok := jsHTTPQueryScalar(v)
				if !ok {
					return nil, fmt.Errorf("query.%s 必须是标量值或数组", key)
				}
				q.Set(key, s)
			}
		}
		u.RawQuery = q.Encode()
	}
	return u, nil
}

func jsHTTPQueryScalar(v any) (string, bool) {
	switch x := v.(type) {
	case string:
		return x, true
	case bool:
		if x {
			return "true", true
		}
		return "false", true
	case int:
		return fmt.Sprint(x), true
	case int32:
		return fmt.Sprint(x), true
	case int64:
		return fmt.Sprint(x), true
	case float64:
		return fmt.Sprint(x), true
	case json.Number:
		return x.String(), true
	default:
		return "", false
	}
}

func sameHTTPOrigin(a, b *url.URL) bool {
	return strings.EqualFold(a.Scheme, b.Scheme) && strings.EqualFold(a.Host, b.Host)
}

func sanitizeHTTPError(err error) error {
	if err == nil {
		return nil
	}
	if errors.Is(err, context.DeadlineExceeded) {
		return errors.New("HTTP 请求超时")
	}
	if errors.Is(err, context.Canceled) {
		return errors.New("HTTP 请求已取消")
	}
	var ue *url.Error
	if errors.As(err, &ue) {
		if ue.Timeout() {
			return errors.New("HTTP 请求超时")
		}
		if errors.Is(ue.Err, context.Canceled) {
			return errors.New("HTTP 请求已取消")
		}
		return fmt.Errorf("HTTP 请求失败: %v", ue.Err)
	}
	return fmt.Errorf("HTTP 请求失败: %v", err)
}

func doHTTPRequest(ctx context.Context, rawURL string, opts jsHTTPOptions) (map[string]any, error) {
	if int64(len(opts.Body)) > opts.MaxRequestBytes {
		return nil, errors.New("HTTP 请求体超过大小限制")
	}
	u, err := buildHTTPURL(rawURL, opts.Query)
	if err != nil {
		return nil, err
	}
	if opts.Timeout > 0 {
		var cancel context.CancelFunc
		ctx, cancel = context.WithTimeout(ctx, opts.Timeout)
		defer cancel()
	}
	tlsCfg, err := buildHTTPTLSConfig(opts.TLS)
	if err != nil {
		return nil, err
	}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.TLSClientConfig = tlsCfg
	transport.DisableCompression = true
	defer transport.CloseIdleConnections()
	client := &http.Client{
		Transport: transport,
		CheckRedirect: func(req *http.Request, via []*http.Request) error {
			if !opts.FollowRedirects {
				return http.ErrUseLastResponse
			}
			if len(via) > opts.MaxRedirects {
				return errors.New("HTTP 重定向次数超过上限")
			}
			if len(via) > 0 && !sameHTTPOrigin(via[len(via)-1].URL, req.URL) {
				req.Header.Del("Authorization")
				req.Header.Del("Cookie")
			}
			return nil
		},
	}
	var bodyReader io.Reader
	if opts.HasBody {
		bodyReader = bytes.NewReader(opts.Body)
	}
	req, err := http.NewRequestWithContext(ctx, opts.Method, u.String(), bodyReader)
	if err != nil {
		return nil, fmt.Errorf("HTTP 请求构造失败: %w", err)
	}
	for key, vals := range opts.Headers {
		for _, val := range vals {
			req.Header.Add(key, val)
		}
	}
	if opts.HasBody {
		req.ContentLength = int64(len(opts.Body))
	}
	if opts.Decompress && req.Header.Get("Accept-Encoding") == "" {
		req.Header.Set("Accept-Encoding", "gzip")
	}
	resp, err := client.Do(req)
	if err != nil {
		return nil, sanitizeHTTPError(err)
	}
	defer resp.Body.Close()

	var reader io.Reader = resp.Body
	if opts.Decompress && strings.EqualFold(resp.Header.Get("Content-Encoding"), "gzip") &&
		req.Method != http.MethodHead && resp.StatusCode != http.StatusNoContent && resp.StatusCode != http.StatusNotModified &&
		resp.ContentLength != 0 {
		br := bufio.NewReader(resp.Body)
		if _, err := br.Peek(1); err != nil {
			if !errors.Is(err, io.EOF) {
				return nil, sanitizeHTTPError(err)
			}
			reader = bytes.NewReader(nil)
		} else {
			gz, err := gzip.NewReader(br)
			if err != nil {
				return nil, errors.New("HTTP gzip 响应解压失败")
			}
			defer gz.Close()
			reader = gz
		}
	}
	limited := io.LimitReader(reader, opts.MaxResponseBytes+1)
	data, err := io.ReadAll(limited)
	if err != nil {
		return nil, sanitizeHTTPError(err)
	}
	if int64(len(data)) > opts.MaxResponseBytes {
		return nil, errors.New("HTTP 响应超过大小限制")
	}
	var body string
	if opts.ResponseEncoding == "base64" {
		body = base64.StdEncoding.EncodeToString(data)
	} else {
		body = string(data)
	}
	headers := make(map[string]any, len(resp.Header))
	for key, vals := range resp.Header {
		headers[strings.ToLower(key)] = strings.Join(vals, ", ")
	}
	finalURL := ""
	if resp.Request != nil && resp.Request.URL != nil {
		finalURL = resp.Request.URL.String()
	}
	return map[string]any{
		"status":  resp.StatusCode,
		"ok":      resp.StatusCode >= 200 && resp.StatusCode < 300,
		"url":     finalURL,
		"headers": headers,
		"body":    body,
		"bytes":   len(data),
	}, nil
}

func (inst *runtimeInstance) newHTTPModule() (goja.Value, error) {
	obj := inst.vm.NewObject()
	throw := func(err error) {
		panic(inst.vm.NewGoError(err))
	}
	makeMethod := func(defaultMethod string, allowMethodOverride bool) func(goja.FunctionCall) goja.Value {
		return func(call goja.FunctionCall) goja.Value {
			op := requireHTTPOperation(inst)
			rawURL := inst.jsStringArg(call, 0, "url")
			rawOpts, err := jsOptionalObject(call, 1, "options")
			if err != nil {
				throw(err)
			}
			opts, err := parseHTTPOptions(rawOpts, defaultMethod)
			if err != nil {
				throw(err)
			}
			if !allowMethodOverride {
				opts.Method = defaultMethod
			}
			return inst.startDBPromise(op, func(ctx context.Context) (any, error) {
				return doHTTPRequest(ctx, rawURL, opts)
			})
		}
	}
	_ = obj.Set("request", makeMethod(http.MethodGet, true))
	_ = obj.Set("get", makeMethod(http.MethodGet, false))
	_ = obj.Set("head", makeMethod(http.MethodHead, false))
	_ = obj.Set("post", makeMethod(http.MethodPost, false))
	_ = obj.Set("put", makeMethod(http.MethodPut, false))
	_ = obj.Set("patch", makeMethod(http.MethodPatch, false))
	_ = obj.Set("delete", makeMethod(http.MethodDelete, false))
	return obj, nil
}
