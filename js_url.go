package main

import (
	"errors"
	"fmt"
	"net/url"
	"sort"
	"strings"

	"github.com/dop251/goja"
)

func (inst *runtimeInstance) newURLModule() (goja.Value, error) {
	obj := inst.vm.NewObject()
	throw := func(err error) {
		panic(inst.vm.NewGoError(err))
	}
	_ = obj.Set("parse", func(call goja.FunctionCall) goja.Value {
		raw := inst.jsStringArg(call, 0, "input")
		u, err := url.Parse(strings.TrimSpace(raw))
		if err != nil {
			throw(fmt.Errorf("URL 无效: %w", err))
		}
		query := map[string]any{}
		for k, vs := range u.Query() {
			if len(vs) == 1 {
				query[k] = vs[0]
			} else {
				arr := make([]any, len(vs))
				for i, v := range vs {
					arr[i] = v
				}
				query[k] = arr
			}
		}
		protocol := ""
		if u.Scheme != "" {
			protocol = u.Scheme + ":"
		}
		hash := ""
		if u.Fragment != "" {
			hash = "#" + u.EscapedFragment()
		}
		res := inst.vm.NewObject()
		_ = res.Set("protocol", protocol)
		_ = res.Set("hostname", u.Hostname())
		_ = res.Set("port", u.Port())
		_ = res.Set("host", u.Host)
		_ = res.Set("pathname", u.Path)
		_ = res.Set("search", func() string {
			if u.RawQuery == "" {
				return ""
			}
			return "?" + u.RawQuery
		}())
		_ = res.Set("query", query)
		_ = res.Set("hash", hash)
		return res
	})
	_ = obj.Set("format", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "url")
		if err != nil {
			throw(err)
		}
		u := &url.URL{}
		if v, ok := opts["protocol"]; ok {
			s, err := jsStringValue(v, "protocol")
			if err != nil {
				throw(err)
			}
			u.Scheme = strings.TrimSuffix(s, ":")
		}
		if v, ok := opts["host"]; ok {
			s, err := jsStringValue(v, "host")
			if err != nil {
				throw(err)
			}
			u.Host = s
		} else {
			hostname := ""
			if v, ok := opts["hostname"]; ok {
				s, err := jsStringValue(v, "hostname")
				if err != nil {
					throw(err)
				}
				hostname = s
			}
			port := ""
			if v, ok := opts["port"]; ok {
				s, err := jsStringValue(v, "port")
				if err != nil {
					throw(err)
				}
				port = s
			}
			if port != "" {
				u.Host = hostname + ":" + port
			} else {
				u.Host = hostname
			}
		}
		if v, ok := opts["pathname"]; ok {
			s, err := jsStringValue(v, "pathname")
			if err != nil {
				throw(err)
			}
			u.Path = s
		}
		if v, ok := opts["query"]; ok {
			q, err := encodeQueryValue(v)
			if err != nil {
				throw(err)
			}
			u.RawQuery = q
		} else if v, ok := opts["search"]; ok {
			s, err := jsStringValue(v, "search")
			if err != nil {
				throw(err)
			}
			u.RawQuery = strings.TrimPrefix(s, "?")
		}
		if v, ok := opts["hash"]; ok {
			s, err := jsStringValue(v, "hash")
			if err != nil {
				throw(err)
			}
			u.Fragment = strings.TrimPrefix(s, "#")
		}
		return inst.vm.ToValue(u.String())
	})
	_ = obj.Set("encodeQuery", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 1 {
			throw(errors.New("encodeQuery 需要参数"))
		}
		v := call.Argument(0).Export()
		q, err := encodeQueryValue(v)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(q)
	})
	_ = obj.Set("decodeQuery", func(call goja.FunctionCall) goja.Value {
		raw := inst.jsStringArg(call, 0, "input")
		values, err := url.ParseQuery(strings.TrimPrefix(strings.TrimSpace(raw), "?"))
		if err != nil {
			throw(fmt.Errorf("查询字符串无效: %w", err))
		}
		out := inst.vm.NewObject()
		for key, list := range values {
			if len(list) == 1 {
				_ = out.Set(key, list[0])
			} else {
				arr := make([]any, len(list))
				for i, item := range list {
					arr[i] = item
				}
				_ = out.Set(key, arr)
			}
		}
		return out
	})
	_ = obj.Set("percentEncode", func(call goja.FunctionCall) goja.Value {
		return inst.vm.ToValue(percentEncode(inst.jsStringArg(call, 0, "value")))
	})
	return obj, nil
}

func encodeQueryValue(v any) (string, error) {
	m, ok := v.(map[string]any)
	if !ok {
		return "", errors.New("query 必须是对象")
	}
	values := url.Values{}
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	for _, key := range keys {
		switch val := m[key].(type) {
		case nil:
			continue
		case string:
			values.Add(key, val)
		case []any:
			for _, item := range val {
				s, ok := item.(string)
				if !ok {
					return "", fmt.Errorf("query.%s 数组元素必须是字符串", key)
				}
				values.Add(key, s)
			}
		case []string:
			for _, s := range val {
				values.Add(key, s)
			}
		default:
			values.Add(key, fmt.Sprint(val))
		}
	}
	return values.Encode(), nil
}
