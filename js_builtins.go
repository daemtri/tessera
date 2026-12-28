package main

import (
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/dop251/goja"
)

func (inst *runtimeInstance) loadBuiltinModule(name string) (goja.Value, error) {
	switch name {
	case "http":
		return inst.newHTTPModule()
	case "hash":
		return inst.newHashModule()
	case "crypto":
		return inst.newCryptoModule()
	case "jwt":
		return inst.newJWTModule()
	case "url":
		return inst.newURLModule()
	default:
		return nil, fmt.Errorf("未知内置模块 %q", name)
	}
}

func jsOptionalObject(call goja.FunctionCall, idx int, name string) (map[string]any, error) {
	if idx >= len(call.Arguments) {
		return map[string]any{}, nil
	}
	v := call.Argument(idx)
	if isNilRuntimeJSValue(v) {
		return map[string]any{}, nil
	}
	exported, err := exportJSValue(v)
	if err != nil {
		return nil, fmt.Errorf("%s 无效: %w", name, err)
	}
	m, ok := exported.(map[string]any)
	if !ok {
		return nil, fmt.Errorf("%s 必须是对象", name)
	}
	return m, nil
}

func jsStringValue(v any, name string) (string, error) {
	s, ok := v.(string)
	if !ok {
		return "", fmt.Errorf("%s 必须是字符串", name)
	}
	return s, nil
}

func jsInt64Value(v any, name string) (int64, error) {
	switch n := v.(type) {
	case int:
		return int64(n), nil
	case int32:
		return int64(n), nil
	case int64:
		return n, nil
	case float64:
		if n != float64(int64(n)) {
			return 0, fmt.Errorf("%s 必须是整数", name)
		}
		return int64(n), nil
	case json.Number:
		i, err := n.Int64()
		if err != nil {
			return 0, fmt.Errorf("%s 必须是整数", name)
		}
		return i, nil
	default:
		return 0, fmt.Errorf("%s 必须是整数", name)
	}
}

func jsBoolValue(v any, name string) (bool, error) {
	b, ok := v.(bool)
	if !ok {
		return false, fmt.Errorf("%s 必须是布尔值", name)
	}
	return b, nil
}

func normalizeJSEncoding(raw string) string {
	e := strings.ToLower(strings.TrimSpace(raw))
	switch e {
	case "", "utf8", "utf-8":
		return "utf8"
	case "hex":
		return "hex"
	case "base64":
		return "base64"
	case "base64url":
		return "base64url"
	default:
		return ""
	}
}

func decodeJSData(data, encoding string) ([]byte, error) {
	e := normalizeJSEncoding(encoding)
	switch e {
	case "utf8":
		return []byte(data), nil
	case "hex":
		b, err := hex.DecodeString(strings.TrimSpace(data))
		if err != nil {
			return nil, errors.New("hex 编码无效")
		}
		return b, nil
	case "base64":
		trimmed := strings.TrimSpace(data)
		if b, err := base64.StdEncoding.DecodeString(trimmed); err == nil {
			return b, nil
		}
		if b, err := base64.RawStdEncoding.DecodeString(trimmed); err == nil {
			return b, nil
		}
		return nil, errors.New("base64 编码无效")
	case "base64url":
		trimmed := strings.TrimSpace(data)
		if b, err := base64.RawURLEncoding.DecodeString(trimmed); err == nil {
			return b, nil
		}
		if b, err := base64.URLEncoding.DecodeString(trimmed); err == nil {
			return b, nil
		}
		return nil, errors.New("base64url 编码无效")
	default:
		return nil, fmt.Errorf("不支持的编码 %q", encoding)
	}
}

func encodeJSData(data []byte, encoding string) (string, error) {
	e := normalizeJSEncoding(encoding)
	switch e {
	case "utf8":
		return string(data), nil
	case "hex":
		return hex.EncodeToString(data), nil
	case "base64":
		return base64.StdEncoding.EncodeToString(data), nil
	case "base64url":
		return base64.RawURLEncoding.EncodeToString(data), nil
	default:
		return "", fmt.Errorf("不支持的编码 %q", encoding)
	}
}

func parseJSStringArrayOrSingle(v any, name string) ([]string, error) {
	if s, ok := v.(string); ok {
		return []string{s}, nil
	}
	return parseJSStringArray(v, name)
}

func parseJSStringArray(v any, name string) ([]string, error) {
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

func parseJSDurationSeconds(v any, name string) (int64, error) {
	switch x := v.(type) {
	case string:
		s := strings.TrimSpace(x)
		if d, err := time.ParseDuration(s); err == nil {
			return int64(d.Seconds()), nil
		}
		return 0, fmt.Errorf("%s 时长格式无效", name)
	case int, int32, int64, float64, json.Number:
		return jsInt64Value(x, name)
	default:
		return 0, fmt.Errorf("%s 必须是秒数或时长字符串", name)
	}
}
