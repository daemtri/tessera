package main

import (
	"crypto"
	"crypto/ecdsa"
	"crypto/hmac"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/sha512"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"hash"
	"math/big"
	"strings"
	"time"

	"github.com/dop251/goja"
)

var jwtAllowedAlgorithms = map[string]bool{
	"HS256": true, "HS384": true, "HS512": true,
	"RS256": true, "RS384": true, "RS512": true,
	"ES256": true, "ES384": true, "ES512": true,
}

func jwtHashForAlgorithm(alg string) (func() hash.Hash, crypto.Hash, error) {
	switch alg {
	case "HS256", "RS256", "ES256":
		return sha256.New, crypto.SHA256, nil
	case "HS384", "RS384", "ES384":
		return sha512.New384, crypto.SHA384, nil
	case "HS512", "RS512", "ES512":
		return sha512.New, crypto.SHA512, nil
	default:
		return nil, 0, fmt.Errorf("不支持的 JWT 算法 %q", alg)
	}
}

func encodeJWTJSON(v any) (string, error) {
	raw, err := json.Marshal(v)
	if err != nil {
		return "", err
	}
	return base64.RawURLEncoding.EncodeToString(raw), nil
}

func decodeJWTJSON(part string) (map[string]any, error) {
	raw, err := base64.RawURLEncoding.DecodeString(part)
	if err != nil {
		return nil, errors.New("JWT Base64URL 无效")
	}
	var out map[string]any
	if err := json.Unmarshal(raw, &out); err != nil || out == nil {
		return nil, errors.New("JWT JSON 无效")
	}
	return out, nil
}

func (inst *runtimeInstance) newJWTModule() (goja.Value, error) {
	obj := inst.vm.NewObject()
	throw := func(err error) {
		panic(inst.vm.NewGoError(err))
	}
	signToken := func(payload map[string]any, key string, opts map[string]any) (string, error) {
		alg := "HS256"
		if v, ok := opts["algorithm"]; ok && v != nil {
			s, ok := v.(string)
			if !ok {
				return "", errors.New("algorithm 必须是字符串")
			}
			alg = strings.ToUpper(strings.TrimSpace(s))
		}
		if !jwtAllowedAlgorithms[alg] {
			return "", fmt.Errorf("不支持的 JWT 算法 %q", alg)
		}
		keyEncoding := "utf8"
		if v, ok := opts["keyEncoding"]; ok && v != nil {
			s, ok := v.(string)
			if !ok {
				return "", errors.New("keyEncoding 必须是字符串")
			}
			keyEncoding = s
		}
		claims := map[string]any{}
		for k, v := range payload {
			claims[k] = v
		}
		now := time.Now().Unix()
		if _, ok := claims["iat"]; !ok {
			claims["iat"] = now
		}
		if v, ok := opts["expiresIn"]; ok && v != nil {
			sec, err := parseJSDurationSeconds(v, "expiresIn")
			if err != nil {
				return "", err
			}
			claims["exp"] = now + sec
		}
		if v, ok := opts["notBefore"]; ok && v != nil {
			sec, err := parseJSDurationSeconds(v, "notBefore")
			if err != nil {
				return "", err
			}
			claims["nbf"] = now + sec
		}
		if v, ok := opts["issuer"]; ok && v != nil {
			s, ok := v.(string)
			if !ok {
				return "", errors.New("issuer 必须是字符串")
			}
			claims["iss"] = s
		}
		if v, ok := opts["audience"]; ok && v != nil {
			claims["aud"] = v
		}
		if v, ok := opts["subject"]; ok && v != nil {
			s, ok := v.(string)
			if !ok {
				return "", errors.New("subject 必须是字符串")
			}
			claims["sub"] = s
		}
		header := map[string]any{"alg": alg, "typ": "JWT"}
		if v, ok := opts["header"]; ok && v != nil {
			extra, ok := v.(map[string]any)
			if !ok {
				return "", errors.New("header 必须是对象")
			}
			for k, val := range extra {
				header[k] = val
			}
			header["alg"] = alg
		}
		headerPart, err := encodeJWTJSON(header)
		if err != nil {
			return "", err
		}
		payloadPart, err := encodeJWTJSON(claims)
		if err != nil {
			return "", err
		}
		signingInput := headerPart + "." + payloadPart
		hashNew, hashID, err := jwtHashForAlgorithm(alg)
		if err != nil {
			return "", err
		}
		var sig []byte
		switch alg[:2] {
		case "HS":
			if strings.Contains(key, "-----BEGIN ") {
				return "", errors.New("JWT HS 算法密钥不能是 PEM 格式")
			}
			rawKey, err := decodeJSData(key, keyEncoding)
			if err != nil {
				return "", fmt.Errorf("JWT 密钥无效: %w", err)
			}
			mac := hmac.New(hashNew, rawKey)
			_, _ = mac.Write([]byte(signingInput))
			sig = mac.Sum(nil)
		case "RS":
			priv, err := parseRSAPrivateKeyPEM(key)
			if err != nil {
				return "", err
			}
			h := hashNew()
			_, _ = h.Write([]byte(signingInput))
			rawSig, err := rsa.SignPKCS1v15(rand.Reader, priv, hashID, h.Sum(nil))
			if err != nil {
				return "", fmt.Errorf("JWT RSA 签名失败: %w", err)
			}
			sig = rawSig
		case "ES":
			curve, _, err := ecdsaAlgorithm(alg)
			if err != nil {
				return "", err
			}
			priv, err := parseECPrivateKeyPEM(key, curve)
			if err != nil {
				return "", err
			}
			h := hashNew()
			_, _ = h.Write([]byte(signingInput))
			r, s, err := ecdsa.Sign(rand.Reader, priv, h.Sum(nil))
			if err != nil {
				return "", fmt.Errorf("JWT ECDSA 签名失败: %w", err)
			}
			size := (curve.Params().BitSize + 7) / 8
			sig = make([]byte, size*2)
			r.FillBytes(sig[:size])
			s.FillBytes(sig[size:])
		default:
			return "", errors.New("不支持的 JWT 算法")
		}
		return signingInput + "." + base64.RawURLEncoding.EncodeToString(sig), nil
	}
	_ = obj.Set("sign", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 2 {
			throw(errors.New("jwt.sign 需要 payload 与 key"))
		}
		payload, err := jsOptionalObject(call, 0, "payload")
		if err != nil {
			throw(err)
		}
		key := inst.jsStringArg(call, 1, "key")
		opts, err := jsOptionalObject(call, 2, "options")
		if err != nil {
			throw(err)
		}
		token, err := signToken(payload, key, opts)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(token)
	})
	_ = obj.Set("verify", func(call goja.FunctionCall) goja.Value {
		if len(call.Arguments) < 2 {
			throw(errors.New("jwt.verify 需要 token 与 key"))
		}
		token := inst.jsStringArg(call, 0, "token")
		key := inst.jsStringArg(call, 1, "key")
		opts, err := jsOptionalObject(call, 2, "options")
		if err != nil {
			throw(err)
		}
		parts := strings.Split(token, ".")
		if len(parts) != 3 {
			throw(errors.New("JWT 格式无效"))
		}
		header, err := decodeJWTJSON(parts[0])
		if err != nil {
			throw(err)
		}
		payload, err := decodeJWTJSON(parts[1])
		if err != nil {
			throw(err)
		}
		algVal, _ := header["alg"].(string)
		alg := strings.ToUpper(strings.TrimSpace(algVal))
		if alg == "" || alg == "NONE" || !jwtAllowedAlgorithms[alg] {
			throw(errors.New("JWT 算法无效或不受支持"))
		}
		if v, ok := opts["algorithms"]; ok && v != nil {
			allowed, err := parseJSStringArrayOrSingle(v, "algorithms")
			if err != nil {
				throw(err)
			}
			found := false
			for _, a := range allowed {
				if strings.ToUpper(strings.TrimSpace(a)) == alg {
					found = true
					break
				}
			}
			if !found {
				throw(errors.New("JWT 算法不在允许列表中"))
			}
		}
		sig, err := base64.RawURLEncoding.DecodeString(parts[2])
		if err != nil {
			throw(errors.New("JWT 签名编码无效"))
		}
		signingInput := parts[0] + "." + parts[1]
		hashNew, hashID, err := jwtHashForAlgorithm(alg)
		if err != nil {
			throw(err)
		}
		keyEncoding := "utf8"
		if v, ok := opts["keyEncoding"]; ok && v != nil {
			s, ok := v.(string)
			if !ok {
				throw(errors.New("keyEncoding 必须是字符串"))
			}
			keyEncoding = s
		}
		valid := false
		switch alg[:2] {
		case "HS":
			if strings.Contains(key, "-----BEGIN ") {
				throw(errors.New("JWT HS 算法密钥不能是 PEM 格式"))
			}
			rawKey, err := decodeJSData(key, keyEncoding)
			if err != nil {
				throw(fmt.Errorf("JWT 密钥无效: %w", err))
			}
			mac := hmac.New(hashNew, rawKey)
			_, _ = mac.Write([]byte(signingInput))
			expected := mac.Sum(nil)
			valid = len(expected) == len(sig) && subtle.ConstantTimeCompare(expected, sig) == 1
		case "RS":
			pub, err := parseRSAPublicKeyPEM(key)
			if err != nil {
				throw(err)
			}
			h := hashNew()
			_, _ = h.Write([]byte(signingInput))
			valid = rsa.VerifyPKCS1v15(pub, hashID, h.Sum(nil), sig) == nil
		case "ES":
			curve, _, err := ecdsaAlgorithm(alg)
			if err != nil {
				throw(err)
			}
			pub, err := parseECPublicKeyPEM(key, curve)
			if err != nil {
				throw(err)
			}
			size := (curve.Params().BitSize + 7) / 8
			if len(sig) != size*2 {
				valid = false
				break
			}
			r := new(big.Int).SetBytes(sig[:size])
			s := new(big.Int).SetBytes(sig[size:])
			h := hashNew()
			_, _ = h.Write([]byte(signingInput))
			valid = ecdsa.Verify(pub, h.Sum(nil), r, s)
		}
		if !valid {
			throw(errors.New("JWT 签名验证失败"))
		}
		now := time.Now().Unix()
		tolerance := int64(0)
		if v, ok := opts["clockToleranceSeconds"]; ok && v != nil {
			t, err := jsInt64Value(v, "clockToleranceSeconds")
			if err != nil || t < 0 {
				throw(errors.New("clockToleranceSeconds 无效"))
			}
			tolerance = t
		}
		ignoreExp, _ := opts["ignoreExpiration"].(bool)
		if rawExp, exists := payload["exp"]; exists {
			exp, ok := jwtNumericClaim(rawExp)
			if !ok {
				throw(errors.New("JWT exp 必须是数字"))
			}
			if !ignoreExp && now >= exp && (tolerance == 0 || now > exp+tolerance) {
				throw(errors.New("JWT 已过期"))
			}
		}
		if rawNbf, exists := payload["nbf"]; exists {
			nbf, ok := jwtNumericClaim(rawNbf)
			if !ok {
				throw(errors.New("JWT nbf 必须是数字"))
			}
			if now+tolerance < nbf {
				throw(errors.New("JWT 尚未生效"))
			}
		}
		if v, ok := opts["issuer"]; ok && v != nil {
			want, ok := v.(string)
			if !ok {
				throw(errors.New("issuer 必须是字符串"))
			}
			if got, _ := payload["iss"].(string); got != want {
				throw(errors.New("JWT issuer 不匹配"))
			}
		}
		if v, ok := opts["audience"]; ok && v != nil {
			if !jwtAudienceMatches(payload["aud"], v) {
				throw(errors.New("JWT audience 不匹配"))
			}
		}
		return inst.vm.ToValue(payload)
	})
	_ = obj.Set("decode", func(call goja.FunctionCall) goja.Value {
		token := inst.jsStringArg(call, 0, "token")
		opts, err := jsOptionalObject(call, 1, "options")
		if err != nil {
			throw(err)
		}
		parts := strings.Split(token, ".")
		if len(parts) != 3 {
			throw(errors.New("JWT 格式无效"))
		}
		header, err := decodeJWTJSON(parts[0])
		if err != nil {
			throw(err)
		}
		payload, err := decodeJWTJSON(parts[1])
		if err != nil {
			throw(err)
		}
		sig, err := base64.RawURLEncoding.DecodeString(parts[2])
		if err != nil {
			throw(errors.New("JWT 签名编码无效"))
		}
		complete, _ := opts["complete"].(bool)
		if !complete {
			return inst.vm.ToValue(payload)
		}
		res := inst.vm.NewObject()
		_ = res.Set("header", header)
		_ = res.Set("payload", payload)
		_ = res.Set("signature", base64.RawURLEncoding.EncodeToString(sig))
		return res
	})
	return obj, nil
}

func jwtNumericClaim(v any) (int64, bool) {
	switch n := v.(type) {
	case float64:
		return int64(n), true
	case int64:
		return n, true
	case int:
		return int64(n), true
	case json.Number:
		i, err := n.Int64()
		return i, err == nil
	default:
		return 0, false
	}
}

func jwtAudienceMatches(aud any, want any) bool {
	has := func(list []string, target string) bool {
		for _, s := range list {
			if s == target {
				return true
			}
		}
		return false
	}
	var got []string
	switch v := aud.(type) {
	case string:
		got = []string{v}
	case []any:
		for _, item := range v {
			if s, ok := item.(string); ok {
				got = append(got, s)
			}
		}
	}
	switch v := want.(type) {
	case string:
		return has(got, v)
	case []string:
		for _, s := range v {
			if has(got, s) {
				return true
			}
		}
	case []any:
		for _, item := range v {
			if s, ok := item.(string); ok && has(got, s) {
				return true
			}
		}
	}
	return false
}
