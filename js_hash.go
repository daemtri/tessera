package main

import (
	"crypto/hmac"
	"crypto/md5"
	"crypto/sha1"
	"crypto/sha256"
	"crypto/sha512"
	"errors"
	"fmt"
	"hash"
	"strings"

	"github.com/dop251/goja"
)

func newJSHash(algorithm string) (hash.Hash, error) {
	switch strings.ToLower(strings.TrimSpace(algorithm)) {
	case "md5":
		return md5.New(), nil
	case "sha1":
		return sha1.New(), nil
	case "sha256":
		return sha256.New(), nil
	case "sha384":
		return sha512.New384(), nil
	case "sha512":
		return sha512.New(), nil
	default:
		return nil, fmt.Errorf("不支持的哈希算法 %q", algorithm)
	}
}

func (inst *runtimeInstance) newHashModule() (goja.Value, error) {
	obj := inst.vm.NewObject()
	throw := func(err error) {
		panic(inst.vm.NewGoError(err))
	}
	newHashObj := func(h hash.Hash) *goja.Object {
		digested := false
		hashObj := inst.vm.NewObject()
		_ = hashObj.Set("update", func(call goja.FunctionCall) goja.Value {
			if digested {
				throw(errors.New("hash 已结束，不能继续 update"))
			}
			data := inst.jsStringArg(call, 0, "data")
			enc := "utf8"
			if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
				enc = inst.jsStringArg(call, 1, "inputEncoding")
			}
			raw, err := decodeJSData(data, enc)
			if err != nil {
				throw(err)
			}
			_, _ = h.Write(raw)
			return hashObj
		})
		_ = hashObj.Set("digest", func(call goja.FunctionCall) goja.Value {
			if digested {
				throw(errors.New("digest 只能调用一次"))
			}
			digested = true
			enc := "hex"
			if len(call.Arguments) > 0 && !isNilRuntimeJSValue(call.Argument(0)) {
				enc = inst.jsStringArg(call, 0, "outputEncoding")
			}
			out, err := encodeJSData(h.Sum(nil), enc)
			if err != nil {
				throw(err)
			}
			return inst.vm.ToValue(out)
		})
		return hashObj
	}
	_ = obj.Set("createHash", func(call goja.FunctionCall) goja.Value {
		alg := inst.jsStringArg(call, 0, "algorithm")
		h, err := newJSHash(alg)
		if err != nil {
			throw(err)
		}
		return newHashObj(h)
	})
	_ = obj.Set("createHmac", func(call goja.FunctionCall) goja.Value {
		alg := inst.jsStringArg(call, 0, "algorithm")
		key := inst.jsStringArg(call, 1, "key")
		keyEnc := "utf8"
		if len(call.Arguments) > 2 && !isNilRuntimeJSValue(call.Argument(2)) {
			keyEnc = inst.jsStringArg(call, 2, "keyEncoding")
		}
		newHashFn := func() hash.Hash {
			h, err := newJSHash(alg)
			if err != nil {
				throw(err)
			}
			return h
		}
		rawKey, err := decodeJSData(key, keyEnc)
		if err != nil {
			throw(err)
		}
		return newHashObj(hmac.New(newHashFn, rawKey))
	})
	for _, name := range []string{"md5", "sha1", "sha256", "sha384", "sha512"} {
		alg := name
		_ = obj.Set(alg, func(call goja.FunctionCall) goja.Value {
			data := inst.jsStringArg(call, 0, "data")
			enc := "hex"
			if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
				enc = inst.jsStringArg(call, 1, "outputEncoding")
			}
			h, err := newJSHash(alg)
			if err != nil {
				throw(err)
			}
			_, _ = h.Write([]byte(data))
			out, err := encodeJSData(h.Sum(nil), enc)
			if err != nil {
				throw(err)
			}
			return inst.vm.ToValue(out)
		})
	}
	_ = obj.Set("hmac", func(call goja.FunctionCall) goja.Value {
		alg := inst.jsStringArg(call, 0, "algorithm")
		key := inst.jsStringArg(call, 1, "key")
		data := inst.jsStringArg(call, 2, "data")
		opts, err := jsOptionalObject(call, 3, "options")
		if err != nil {
			throw(err)
		}
		keyEnc := "utf8"
		dataEnc := "utf8"
		outEnc := "hex"
		if v, ok := opts["keyEncoding"]; ok {
			s, err := jsStringValue(v, "keyEncoding")
			if err != nil {
				throw(err)
			}
			keyEnc = s
		}
		if v, ok := opts["dataEncoding"]; ok {
			s, err := jsStringValue(v, "dataEncoding")
			if err != nil {
				throw(err)
			}
			dataEnc = s
		}
		if v, ok := opts["outputEncoding"]; ok {
			s, err := jsStringValue(v, "outputEncoding")
			if err != nil {
				throw(err)
			}
			outEnc = s
		}
		rawKey, err := decodeJSData(key, keyEnc)
		if err != nil {
			throw(err)
		}
		rawData, err := decodeJSData(data, dataEnc)
		if err != nil {
			throw(err)
		}
		var h hash.Hash
		func() {
			defer func() {
				if rec := recover(); rec != nil {
					throw(runtimePanicError(rec))
				}
			}()
			h = hmac.New(func() hash.Hash {
				x, err := newJSHash(alg)
				if err != nil {
					throw(err)
				}
				return x
			}, rawKey)
		}()
		_, _ = h.Write(rawData)
		out, err := encodeJSData(h.Sum(nil), outEnc)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})
	return obj, nil
}
