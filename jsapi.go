package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"mime"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/dop251/goja"
)

var errJSTimeout = errors.New("接口处理超时")

type jsServer struct {
	log     *slog.Logger
	mu      sync.Mutex
	cache   map[string]*jsProgram
	timeout time.Duration
	maxBody int64
}

type jsProgram struct {
	program *goja.Program
	modTime time.Time
	size    int64
}

type jsHTTPResponse struct {
	Status      int
	Header      map[string]string
	Body        []byte
	ContentType string
}

func newJSServer(log *slog.Logger) *jsServer {
	if log == nil {
		log = slog.Default()
	}
	return &jsServer{
		log:     log,
		cache:   make(map[string]*jsProgram),
		timeout: 2 * time.Second,
		maxBody: 64 << 10,
	}
}

func (j *jsServer) ServeAPI(w http.ResponseWriter, r *http.Request, site *staticSite) {
	defer func() {
		if rec := recover(); rec != nil {
			j.log.Error("服务端 JS 接口发生 panic", "site", site.meta.ID, "route", r.URL.Path, "panic", rec)
			writeAPIError(w, http.StatusInternalServerError, "接口处理失败")
		}
	}()

	scriptPath, ok := j.resolveScript(site, r.URL.Path)
	if !ok {
		writeAPIError(w, http.StatusNotFound, "接口不存在")
		return
	}

	rawBody, err := j.readBody(r)
	if err != nil {
		if errors.Is(err, errBodyTooLarge) {
			writeAPIError(w, http.StatusRequestEntityTooLarge, "请求内容过大")
			return
		}
		j.log.Error("读取接口请求体失败", "site", site.meta.ID, "route", r.URL.Path, "err", err)
		writeAPIError(w, http.StatusBadRequest, "请求格式有误，请刷新页面后重试。")
		return
	}

	prog, err := j.loadProgram(scriptPath)
	if err != nil {
		j.log.Error("加载服务端脚本失败", "site", site.meta.ID, "route", r.URL.Path, "file", scriptPath, "err", err)
		writeAPIError(w, http.StatusInternalServerError, "接口处理失败")
		return
	}

	resp, err := j.execute(prog, site, r, rawBody)
	if err != nil {
		if errors.Is(err, errJSTimeout) {
			writeAPIError(w, http.StatusGatewayTimeout, "接口处理超时")
			return
		}
		j.log.Error("服务端脚本执行失败", "site", site.meta.ID, "route", r.URL.Path, "err", err)
		writeAPIError(w, http.StatusInternalServerError, "接口处理失败")
		return
	}
	writeJSResponse(w, r, resp)
}

var errBodyTooLarge = errors.New("请求内容过大")

func (j *jsServer) readBody(r *http.Request) ([]byte, error) {
	if r.Body == nil {
		return nil, nil
	}
	limit := j.maxBody
	if limit < 0 {
		limit = 0
	}
	raw, err := io.ReadAll(io.LimitReader(r.Body, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(raw)) > limit {
		return nil, errBodyTooLarge
	}
	return raw, nil
}

func (j *jsServer) resolveScript(site *staticSite, urlPath string) (string, bool) {
	serverAbs, err := filepath.Abs(site.server)
	if err != nil {
		return "", false
	}
	var rel string
	switch {
	case urlPath == "/api" || urlPath == "/api/":
		rel = ""
	case strings.HasPrefix(urlPath, "/api/"):
		rel = strings.TrimPrefix(urlPath, "/api/")
	default:
		return "", false
	}
	if strings.ContainsAny(rel, "\\\x00") {
		return "", false
	}
	for _, seg := range strings.Split(rel, "/") {
		if seg == ".." {
			return "", false
		}
	}
	cleaned := strings.TrimPrefix(path.Clean("/"+rel), "/")
	if cleaned == "." {
		cleaned = ""
	}

	var candidates []string
	if cleaned == "" {
		candidates = []string{filepath.Join(serverAbs, "index.js")}
	} else {
		candidates = []string{
			filepath.Join(serverAbs, filepath.FromSlash(cleaned)+".js"),
			filepath.Join(serverAbs, filepath.FromSlash(cleaned), "index.js"),
		}
	}

	var found string
	foundIdx := -1
	for i, candidate := range candidates {
		if !isWithinDir(serverAbs, candidate) {
			continue
		}
		info, err := os.Stat(candidate)
		if err != nil || !info.Mode().IsRegular() {
			continue
		}
		if foundIdx == -1 {
			found = candidate
			foundIdx = i
			continue
		}
		if foundIdx == 0 && i == 1 {
			j.log.Error("站点存在重复 JS 路由，使用同名 .js 文件", "site", site.meta.ID, "route", urlPath, "file", found, "duplicate", candidate)
		}
	}
	if foundIdx == -1 {
		return "", false
	}
	return found, true
}

func (j *jsServer) loadProgram(absPath string) (*jsProgram, error) {
	info, err := os.Stat(absPath)
	if err != nil {
		return nil, err
	}
	j.mu.Lock()
	if cached, ok := j.cache[absPath]; ok && cached.modTime.Equal(info.ModTime()) && cached.size == info.Size() {
		j.mu.Unlock()
		return cached, nil
	}
	j.mu.Unlock()

	src, err := os.ReadFile(absPath)
	if err != nil {
		return nil, err
	}
	wrapped := "(function(module, exports){\n" + string(src) + "\n})"
	prog, err := goja.Compile(absPath, wrapped, false)
	if err != nil {
		j.mu.Lock()
		delete(j.cache, absPath)
		j.mu.Unlock()
		return nil, fmt.Errorf("编译 %s: %w", absPath, err)
	}
	entry := &jsProgram{program: prog, modTime: info.ModTime(), size: info.Size()}
	j.mu.Lock()
	j.cache[absPath] = entry
	j.mu.Unlock()
	return entry, nil
}

func (j *jsServer) execute(prog *jsProgram, site *staticSite, r *http.Request, rawBody []byte) (*jsHTTPResponse, error) {
	vm := goja.New()
	route := r.URL.Path
	j.installConsole(vm, site.meta.ID, route)
	ctxObj, err := j.buildContext(vm, site, r, rawBody)
	if err != nil {
		return nil, err
	}

	moduleObj := vm.NewObject()
	exportsObj := vm.NewObject()
	if err := moduleObj.Set("exports", exportsObj); err != nil {
		return nil, err
	}

	var interrupted atomic.Bool
	timer := time.AfterFunc(j.timeout, func() {
		interrupted.Store(true)
		vm.Interrupt("timeout")
	})
	defer timer.Stop()

	value, err := vm.RunProgram(prog.program)
	if err != nil {
		return nil, classifyJSError(err, &interrupted)
	}
	factory, ok := goja.AssertFunction(value)
	if !ok {
		return nil, errors.New("脚本未导出工厂函数")
	}
	if _, err := factory(goja.Undefined(), moduleObj, exportsObj); err != nil {
		return nil, classifyJSError(err, &interrupted)
	}

	exported := moduleObj.Get("exports")
	handler, found := findJSHandler(vm, exported, strings.ToLower(r.Method))
	if !found {
		allow := allowedJSMethods(vm, exported)
		data, err := marshalJSONNoEscape(map[string]any{"ok": false, "error": "不支持的请求方法"})
		if err != nil {
			return nil, err
		}
		return &jsHTTPResponse{
			Status:      http.StatusMethodNotAllowed,
			Header:      map[string]string{"Allow": strings.Join(allow, ", ")},
			ContentType: "application/json; charset=utf-8",
			Body:        data,
		}, nil
	}

	result, err := handler(goja.Undefined(), ctxObj)
	timer.Stop()
	if err != nil {
		return nil, classifyJSError(err, &interrupted)
	}
	return responseFromJSValue(result)
}

func classifyJSError(err error, interrupted *atomic.Bool) error {
	if err == nil {
		return nil
	}
	if interrupted.Load() {
		return errJSTimeout
	}
	var ie *goja.InterruptedError
	if errors.As(err, &ie) {
		return errJSTimeout
	}
	return err
}

func findJSHandler(vm *goja.Runtime, exported goja.Value, method string) (goja.Callable, bool) {
	if isNilJSValue(exported) {
		return nil, false
	}
	obj, ok := exported.(*goja.Object)
	if !ok {
		obj = exported.ToObject(vm)
	}
	if obj == nil {
		return nil, false
	}
	for _, key := range []string{method, "any"} {
		v := obj.Get(key)
		if isNilJSValue(v) {
			continue
		}
		if fn, ok := goja.AssertFunction(v); ok {
			return fn, true
		}
	}
	return nil, false
}

func allowedJSMethods(vm *goja.Runtime, exported goja.Value) []string {
	methods := []string{"get", "post", "put", "patch", "delete", "head", "options"}
	if isNilJSValue(exported) {
		return nil
	}
	obj, ok := exported.(*goja.Object)
	if !ok {
		obj = exported.ToObject(vm)
	}
	if obj == nil {
		return nil
	}
	var out []string
	for _, m := range methods {
		v := obj.Get(m)
		if isNilJSValue(v) {
			continue
		}
		if _, ok := goja.AssertFunction(v); ok {
			out = append(out, strings.ToUpper(m))
		}
	}
	return out
}

func isNilJSValue(v goja.Value) bool {
	return v == nil || goja.IsUndefined(v) || goja.IsNull(v)
}

func responseFromJSValue(result goja.Value) (*jsHTTPResponse, error) {
	if isNilJSValue(result) {
		return &jsHTTPResponse{Status: http.StatusNoContent}, nil
	}
	exported := result.Export()
	switch v := exported.(type) {
	case *jsHTTPResponse:
		if v == nil {
			return &jsHTTPResponse{Status: http.StatusNoContent}, nil
		}
		return v, nil
	case jsHTTPResponse:
		cp := v
		return &cp, nil
	}
	data, err := marshalJSONNoEscape(exported)
	if err != nil {
		return nil, fmt.Errorf("序列化返回值失败: %w", err)
	}
	return &jsHTTPResponse{
		Status:      http.StatusOK,
		Header:      map[string]string{"Cache-Control": "no-store"},
		ContentType: "application/json; charset=utf-8",
		Body:        data,
	}, nil
}

func (j *jsServer) buildContext(vm *goja.Runtime, site *staticSite, r *http.Request, rawBody []byte) (*goja.Object, error) {
	ctxObj := vm.NewObject()
	route := r.URL.Path

	if err := ctxObj.Set("method", strings.ToUpper(r.Method)); err != nil {
		return nil, err
	}
	if err := ctxObj.Set("path", route); err != nil {
		return nil, err
	}
	if err := ctxObj.Set("host", normalizeRequestHost(r.Host)); err != nil {
		return nil, err
	}

	headersObj := vm.NewObject()
	for k, vals := range r.Header {
		if err := headersObj.Set(strings.ToLower(k), strings.Join(vals, ", ")); err != nil {
			return nil, err
		}
	}
	if err := ctxObj.Set("headers", headersObj); err != nil {
		return nil, err
	}

	queryObj := vm.NewObject()
	for k, vals := range r.URL.Query() {
		v := ""
		if len(vals) > 0 {
			v = vals[0]
		}
		if err := queryObj.Set(k, v); err != nil {
			return nil, err
		}
	}
	if err := ctxObj.Set("query", queryObj); err != nil {
		return nil, err
	}

	bodyVal := goja.Null()
	bodyError := ""
	if isJSONContentType(r.Header.Get("Content-Type")) && len(bytes.TrimSpace(rawBody)) > 0 {
		var parsed any
		if err := json.Unmarshal(rawBody, &parsed); err != nil {
			bodyVal = goja.Null()
			bodyError = err.Error()
		} else if parsed != nil {
			bodyVal = vm.ToValue(parsed)
		}
	}
	if err := ctxObj.Set("body", bodyVal); err != nil {
		return nil, err
	}
	if err := ctxObj.Set("bodyText", string(rawBody)); err != nil {
		return nil, err
	}
	if err := ctxObj.Set("bodyError", bodyError); err != nil {
		return nil, err
	}

	jsonFn := func(call goja.FunctionCall) goja.Value {
		status := int(call.Argument(0).ToInteger())
		var val any
		if len(call.Arguments) > 1 {
			arg := call.Argument(1)
			if !isNilJSValue(arg) {
				val = arg.Export()
			}
		}
		headers := parseJSHeaders(call.Argument(2))
		data, err := marshalJSONNoEscape(val)
		if err != nil {
			j.log.Error("序列化接口响应失败", "site", site.meta.ID, "route", route, "err", err)
			return vm.ToValue(jsonErrorResponse(http.StatusInternalServerError, "接口处理失败", headers))
		}
		return vm.ToValue(&jsHTTPResponse{
			Status:      status,
			Header:      mergeJSHeaders(map[string]string{"Cache-Control": "no-store"}, headers),
			ContentType: "application/json; charset=utf-8",
			Body:        data,
		})
	}
	textFn := func(call goja.FunctionCall) goja.Value {
		status := int(call.Argument(0).ToInteger())
		text := ""
		if len(call.Arguments) > 1 {
			arg := call.Argument(1)
			if !isNilJSValue(arg) {
				text = arg.String()
			}
		}
		headers := parseJSHeaders(call.Argument(2))
		return vm.ToValue(&jsHTTPResponse{
			Status:      status,
			Header:      mergeJSHeaders(map[string]string{"Cache-Control": "no-store"}, headers),
			ContentType: "text/plain; charset=utf-8",
			Body:        []byte(text),
		})
	}
	if err := ctxObj.Set("json", jsonFn); err != nil {
		return nil, err
	}
	if err := ctxObj.Set("text", textFn); err != nil {
		return nil, err
	}
	return ctxObj, nil
}

func isJSONContentType(header string) bool {
	if strings.TrimSpace(header) == "" {
		return false
	}
	mediaType, _, err := mime.ParseMediaType(header)
	if err != nil {
		mediaType = strings.TrimSpace(strings.Split(header, ";")[0])
	}
	return strings.EqualFold(mediaType, "application/json")
}

func parseJSHeaders(v goja.Value) map[string]string {
	if isNilJSValue(v) {
		return nil
	}
	obj, ok := v.(*goja.Object)
	if !ok {
		return nil
	}
	out := make(map[string]string, len(obj.Keys()))
	for _, k := range obj.Keys() {
		val := obj.Get(k)
		if isNilJSValue(val) {
			continue
		}
		out[k] = val.String()
	}
	return out
}

func mergeJSHeaders(base, extra map[string]string) map[string]string {
	out := make(map[string]string, len(base)+len(extra))
	for k, v := range base {
		out[http.CanonicalHeaderKey(k)] = v
	}
	for k, v := range extra {
		out[http.CanonicalHeaderKey(k)] = v
	}
	return out
}

func jsonErrorResponse(status int, message string, headers map[string]string) *jsHTTPResponse {
	data, _ := marshalJSONNoEscape(map[string]any{"ok": false, "error": message})
	return &jsHTTPResponse{
		Status:      status,
		Header:      mergeJSHeaders(map[string]string{"Cache-Control": "no-store"}, headers),
		ContentType: "application/json; charset=utf-8",
		Body:        data,
	}
}

func marshalJSONNoEscape(v any) ([]byte, error) {
	var buf bytes.Buffer
	enc := json.NewEncoder(&buf)
	enc.SetEscapeHTML(false)
	if err := enc.Encode(v); err != nil {
		return nil, err
	}
	return bytes.TrimSuffix(buf.Bytes(), []byte("\n")), nil
}

func (j *jsServer) installConsole(vm *goja.Runtime, siteID, route string) {
	console := vm.NewObject()
	makeLogger := func(level string) func(goja.FunctionCall) goja.Value {
		return func(call goja.FunctionCall) goja.Value {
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
					if b, err := marshalJSONNoEscape(obj.Export()); err == nil {
						parts = append(parts, string(b))
						continue
					}
				}
				parts = append(parts, arg.String())
			}
			msg := strings.Join(parts, " ")
			attrs := []any{"site", siteID, "route", route, "msg", msg}
			switch level {
			case "warn":
				j.log.Warn("服务端脚本日志", attrs...)
			case "error":
				j.log.Error("服务端脚本日志", attrs...)
			default:
				j.log.Info("服务端脚本日志", attrs...)
			}
			return goja.Undefined()
		}
	}
	for _, level := range []string{"log", "info", "warn", "error"} {
		_ = console.Set(level, makeLogger(level))
	}
	_ = vm.Set("console", console)
}

func writeJSResponse(w http.ResponseWriter, r *http.Request, resp *jsHTTPResponse) {
	if resp == nil {
		resp = &jsHTTPResponse{Status: http.StatusNoContent}
	}
	status := resp.Status
	if status < 100 || status > 999 {
		w.Header().Set("Content-Type", "application/json; charset=utf-8")
		w.Header().Set("Cache-Control", "no-store")
		w.WriteHeader(http.StatusInternalServerError)
		if r.Method != http.MethodHead {
			_, _ = w.Write([]byte(`{"ok":false,"error":"接口处理失败"}`))
		}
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
	if status == http.StatusNoContent || status == http.StatusNotModified {
		w.WriteHeader(status)
		return
	}
	w.WriteHeader(status)
	if r.Method != http.MethodHead && len(resp.Body) > 0 {
		_, _ = w.Write(resp.Body)
	}
}
