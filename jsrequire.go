package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/dop251/goja"
)

type jsModule struct {
	path    string
	exports goja.Value
	loading bool
}

type moduleLoader struct {
	vm          *goja.Runtime
	siteDir     string
	cache       map[string]*jsModule
	builtins    map[string]goja.Value
	loadBuiltin func(name string) (goja.Value, error)
	files       map[string]struct{}
	snapshots   map[string]string
	loading     bool
}

func newModuleLoader(vm *goja.Runtime, siteDir string) *moduleLoader {
	return &moduleLoader{
		vm:        vm,
		siteDir:   siteDir,
		cache:     make(map[string]*jsModule),
		builtins:  make(map[string]goja.Value),
		files:     make(map[string]struct{}),
		snapshots: make(map[string]string),
	}
}

func isBuiltinModuleSpec(spec string) bool {
	switch spec {
	case "http", "hash", "crypto", "jwt", "url":
		return true
	}
	return false
}

func (l *moduleLoader) loadBuiltinModule(spec string) (goja.Value, error) {
	if v, ok := l.builtins[spec]; ok {
		return v, nil
	}
	if l.loadBuiltin == nil {
		return nil, fmt.Errorf("内置模块 %q 不可用", spec)
	}
	v, err := l.loadBuiltin(spec)
	if err != nil {
		return nil, err
	}
	l.builtins[spec] = v
	return v, nil
}

func (l *moduleLoader) record(path string) {
	clean := filepath.Clean(path)
	l.files[clean] = struct{}{}
	if _, exists := l.snapshots[clean]; !exists {
		l.snapshots[clean] = runtimePathSnapshot(clean)
	}
}

func (l *moduleLoader) snapshotMap() map[string]string {
	out := make(map[string]string, len(l.snapshots))
	for k, v := range l.snapshots {
		out[k] = v
	}
	return out
}

func (l *moduleLoader) loadEntry() error {
	l.loading = true
	defer func() { l.loading = false }()
	entryAbs := filepath.Join(l.siteDir, "index.js")
	l.record(entryAbs)
	info, err := os.Stat(entryAbs)
	if err != nil || !info.Mode().IsRegular() {
		return fmt.Errorf("站点缺少根目录 index.js: %s", l.siteDir)
	}
	realEntry, err := filepath.EvalSymlinks(entryAbs)
	if err != nil || !isWithinDir(l.siteDir, realEntry) {
		return fmt.Errorf("index.js 路径无效或越界: %s", entryAbs)
	}
	l.record(realEntry)
	if _, err := l.loadModule(realEntry); err != nil {
		return err
	}
	return nil
}

func (l *moduleLoader) resolveModule(fromDir, spec string) (string, error) {
	if spec == "" {
		return "", errors.New("require 路径不能为空")
	}
	if !strings.HasPrefix(spec, "./") && !strings.HasPrefix(spec, "../") {
		return "", fmt.Errorf("require 仅支持相对路径: %q", spec)
	}
	if strings.ContainsAny(spec, "\\\x00") {
		return "", fmt.Errorf("require 路径包含非法字符: %q", spec)
	}
	base := filepath.Join(fromDir, filepath.FromSlash(spec))
	if !isWithinDir(l.siteDir, base) {
		return "", fmt.Errorf("require 路径越界: %q", spec)
	}
	var candidates []string
	if strings.HasSuffix(spec, ".js") {
		candidates = []string{base}
	} else {
		candidates = []string{base + ".js", filepath.Join(base, "index.js")}
	}
	for _, cand := range candidates {
		if !isWithinDir(l.siteDir, cand) {
			continue
		}
		l.record(cand)
		info, err := os.Stat(cand)
		if err != nil || !info.Mode().IsRegular() {
			continue
		}
		realPath, err := filepath.EvalSymlinks(cand)
		if err != nil || !isWithinDir(l.siteDir, realPath) {
			return "", fmt.Errorf("require 模块越界或无法解析: %q", spec)
		}
		l.record(realPath)
		return realPath, nil
	}
	return "", fmt.Errorf("找不到模块 %q（相对 %s）", spec, fromDir)
}

func (l *moduleLoader) loadModule(absPath string) (goja.Value, error) {
	if mod, ok := l.cache[absPath]; ok {
		return mod.exports, nil
	}
	l.record(absPath)
	src, err := os.ReadFile(absPath)
	if err != nil {
		return nil, err
	}
	wrapped := "(function(module, exports, require){\n" + string(src) + "\n})"
	prog, err := goja.Compile(absPath, wrapped, false)
	if err != nil {
		return nil, fmt.Errorf("编译 %s: %w", absPath, err)
	}
	moduleObj := l.vm.NewObject()
	exportsObj := l.vm.NewObject()
	if err := moduleObj.Set("exports", exportsObj); err != nil {
		return nil, err
	}
	entry := &jsModule{path: absPath, exports: exportsObj, loading: true}
	l.cache[absPath] = entry
	requireFn := l.vm.ToValue(func(call goja.FunctionCall) goja.Value {
		if !l.loading {
			panic(l.vm.NewGoError(errors.New("require 只能在加载阶段使用")))
		}
		if len(call.Arguments) < 1 {
			panic(l.vm.NewGoError(errors.New("require 需要字符串模块路径")))
		}
		arg := call.Argument(0)
		if arg == nil || goja.IsUndefined(arg) || goja.IsNull(arg) {
			panic(l.vm.NewGoError(errors.New("require 需要字符串模块路径")))
		}
		spec, ok := arg.Export().(string)
		if !ok {
			panic(l.vm.NewGoError(errors.New("require 需要字符串模块路径")))
		}
		if isBuiltinModuleSpec(spec) {
			val, err := l.loadBuiltinModule(spec)
			if err != nil {
				panic(l.vm.NewGoError(err))
			}
			return val
		}
		resolved, err := l.resolveModule(filepath.Dir(absPath), spec)
		if err != nil {
			panic(l.vm.NewGoError(err))
		}
		val, err := l.loadModule(resolved)
		if err != nil {
			panic(l.vm.NewGoError(err))
		}
		return val
	})
	factoryVal, err := l.vm.RunProgram(prog)
	if err != nil {
		delete(l.cache, absPath)
		return nil, err
	}
	factory, ok := goja.AssertFunction(factoryVal)
	if !ok {
		delete(l.cache, absPath)
		return nil, fmt.Errorf("模块 %s 包装函数无效", absPath)
	}
	if _, err := factory(goja.Undefined(), moduleObj, exportsObj, requireFn); err != nil {
		delete(l.cache, absPath)
		return nil, err
	}
	entry.exports = moduleObj.Get("exports")
	entry.loading = false
	return entry.exports, nil
}

func (l *moduleLoader) watchFiles() []string {
	out := make([]string, 0, len(l.files))
	for p := range l.files {
		out = append(out, p)
	}
	return out
}
