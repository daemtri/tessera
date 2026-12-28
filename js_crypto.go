package main

import (
	"crypto"
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha1"
	"crypto/sha256"
	"crypto/sha512"
	"crypto/subtle"
	"crypto/x509"
	"encoding/asn1"
	"encoding/base64"
	"encoding/hex"
	"encoding/pem"
	"errors"
	"fmt"
	"math/big"
	"strings"

	"github.com/dop251/goja"
)

func (inst *runtimeInstance) newCryptoModule() (goja.Value, error) {
	obj := inst.vm.NewObject()
	throw := func(err error) {
		panic(inst.vm.NewGoError(err))
	}
	optString := func(opts map[string]any, key, def string) string {
		v, ok := opts[key]
		if !ok || v == nil {
			return def
		}
		s, ok := v.(string)
		if !ok {
			throw(fmt.Errorf("%s 必须是字符串", key))
		}
		return s
	}
	optBool := func(opts map[string]any, key string, def bool) bool {
		v, ok := opts[key]
		if !ok || v == nil {
			return def
		}
		b, ok := v.(bool)
		if !ok {
			throw(fmt.Errorf("%s 必须是布尔值", key))
		}
		return b
	}
	_ = obj.Set("randomBytes", func(call goja.FunctionCall) goja.Value {
		length, err := jsInt64Value(inst.jsNumberExport(call, 0, "length"), "length")
		if err != nil || length <= 0 || length > 1<<20 {
			throw(errors.New("length 必须是 1–1048576 的整数"))
		}
		enc := "hex"
		if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
			enc = inst.jsStringArg(call, 1, "encoding")
		}
		buf := make([]byte, length)
		if _, err := rand.Read(buf); err != nil {
			throw(fmt.Errorf("生成随机字节失败: %w", err))
		}
		out, err := encodeJSData(buf, enc)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})
	_ = obj.Set("randomUUID", func(call goja.FunctionCall) goja.Value {
		buf := make([]byte, 16)
		if _, err := rand.Read(buf); err != nil {
			throw(fmt.Errorf("生成 UUID 失败: %w", err))
		}
		buf[6] = (buf[6] & 0x0f) | 0x40
		buf[8] = (buf[8] & 0x3f) | 0x80
		h := hex.EncodeToString(buf)
		return inst.vm.ToValue(h[0:8] + "-" + h[8:12] + "-" + h[12:16] + "-" + h[16:20] + "-" + h[20:32])
	})
	_ = obj.Set("timingSafeEqual", func(call goja.FunctionCall) goja.Value {
		a := inst.jsStringArg(call, 0, "a")
		b := inst.jsStringArg(call, 1, "b")
		enc := "utf8"
		if len(call.Arguments) > 2 && !isNilRuntimeJSValue(call.Argument(2)) {
			enc = inst.jsStringArg(call, 2, "encoding")
		}
		ab, err := decodeJSData(a, enc)
		if err != nil {
			throw(err)
		}
		bb, err := decodeJSData(b, enc)
		if err != nil {
			throw(err)
		}
		if len(ab) != len(bb) {
			return inst.vm.ToValue(false)
		}
		return inst.vm.ToValue(subtle.ConstantTimeCompare(ab, bb) == 1)
	})
	// Encoding helpers
	decodeArg := func(call goja.FunctionCall, idx int, name string) ([]byte, string) {
		if idx >= len(call.Arguments) {
			throw(fmt.Errorf("%s 不能为空", name))
		}
		enc := "utf8"
		if len(call.Arguments) > idx+1 && !isNilRuntimeJSValue(call.Argument(idx+1)) {
			enc = inst.jsStringArg(call, idx+1, name+"Encoding")
		}
		b, err := decodeJSData(inst.jsStringArg(call, idx, name), enc)
		if err != nil {
			throw(err)
		}
		return b, enc
	}
	_ = obj.Set("base64Encode", func(call goja.FunctionCall) goja.Value {
		b, _ := decodeArg(call, 0, "data")
		return inst.vm.ToValue(base64.StdEncoding.EncodeToString(b))
	})
	_ = obj.Set("base64Decode", func(call goja.FunctionCall) goja.Value {
		outEnc := "utf8"
		if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
			outEnc = inst.jsStringArg(call, 1, "outputEncoding")
		}
		b, err := decodeJSData(inst.jsStringArg(call, 0, "data"), "base64")
		if err != nil {
			throw(err)
		}
		out, err := encodeJSData(b, outEnc)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})
	_ = obj.Set("base64urlEncode", func(call goja.FunctionCall) goja.Value {
		b, _ := decodeArg(call, 0, "data")
		return inst.vm.ToValue(base64.RawURLEncoding.EncodeToString(b))
	})
	_ = obj.Set("base64urlDecode", func(call goja.FunctionCall) goja.Value {
		outEnc := "utf8"
		if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
			outEnc = inst.jsStringArg(call, 1, "outputEncoding")
		}
		b, err := decodeJSData(inst.jsStringArg(call, 0, "data"), "base64url")
		if err != nil {
			throw(err)
		}
		out, err := encodeJSData(b, outEnc)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})
	_ = obj.Set("hexEncode", func(call goja.FunctionCall) goja.Value {
		b, _ := decodeArg(call, 0, "data")
		return inst.vm.ToValue(hex.EncodeToString(b))
	})
	_ = obj.Set("hexDecode", func(call goja.FunctionCall) goja.Value {
		outEnc := "utf8"
		if len(call.Arguments) > 1 && !isNilRuntimeJSValue(call.Argument(1)) {
			outEnc = inst.jsStringArg(call, 1, "outputEncoding")
		}
		b, err := decodeJSData(inst.jsStringArg(call, 0, "data"), "hex")
		if err != nil {
			throw(err)
		}
		out, err := encodeJSData(b, outEnc)
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})

	_ = obj.Set("aesCbcEncrypt", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		key, err := decodeJSData(optString(opts, "key", ""), optString(opts, "keyEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("key 无效: %w", err))
		}
		iv, err := decodeJSData(optString(opts, "iv", ""), optString(opts, "ivEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("iv 无效: %w", err))
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		block, err := aes.NewCipher(key)
		if err != nil {
			throw(fmt.Errorf("AES 密钥无效: %w", err))
		}
		if len(iv) != block.BlockSize() {
			throw(errors.New("AES-CBC iv 长度必须等于块大小"))
		}
		if optBool(opts, "padding", true) {
			data = pkcs7Pad(data, block.BlockSize())
		} else if len(data)%block.BlockSize() != 0 {
			throw(errors.New("明文长度不是块大小整数倍"))
		}
		out := make([]byte, len(data))
		cipher.NewCBCEncrypter(block, iv).CryptBlocks(out, data)
		enc, err := encodeJSData(out, optString(opts, "outputEncoding", "base64"))
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(enc)
	})
	_ = obj.Set("aesCbcDecrypt", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		key, err := decodeJSData(optString(opts, "key", ""), optString(opts, "keyEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("key 无效: %w", err))
		}
		iv, err := decodeJSData(optString(opts, "iv", ""), optString(opts, "ivEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("iv 无效: %w", err))
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "base64"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		block, err := aes.NewCipher(key)
		if err != nil {
			throw(fmt.Errorf("AES 密钥无效: %w", err))
		}
		if len(iv) != block.BlockSize() || len(data) == 0 || len(data)%block.BlockSize() != 0 {
			throw(errors.New("AES-CBC 密文或 iv 长度无效"))
		}
		out := make([]byte, len(data))
		cipher.NewCBCDecrypter(block, iv).CryptBlocks(out, data)
		if optBool(opts, "padding", true) {
			out, err = pkcs7Unpad(out, block.BlockSize())
			if err != nil {
				throw(err)
			}
		}
		enc, err := encodeJSData(out, optString(opts, "outputEncoding", "utf8"))
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(enc)
	})
	_ = obj.Set("aesGcmEncrypt", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		key, err := decodeJSData(optString(opts, "key", ""), optString(opts, "keyEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("key 无效: %w", err))
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		aad, err := decodeJSData(optString(opts, "aad", ""), optString(opts, "aadEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("aad 无效: %w", err))
		}
		block, err := aes.NewCipher(key)
		if err != nil {
			throw(fmt.Errorf("AES 密钥无效: %w", err))
		}
		nonceLen := 12
		if v, ok := opts["nonceLength"]; ok {
			n, err := jsInt64Value(v, "nonceLength")
			if err != nil {
				throw(err)
			}
			nonceLen = int(n)
		}
		if nonceLen < 1 || nonceLen > 1<<20 {
			throw(errors.New("nonceLength 无效"))
		}
		var aead cipher.AEAD
		if nonceLen == 12 {
			aead, err = cipher.NewGCM(block)
		} else {
			aead, err = cipher.NewGCMWithNonceSize(block, nonceLen)
		}
		if err != nil {
			throw(fmt.Errorf("初始化 AES-GCM 失败: %w", err))
		}
		nonce := make([]byte, nonceLen)
		if _, err := rand.Read(nonce); err != nil {
			throw(err)
		}
		sealed := aead.Seal(nil, nonce, data, aad)
		tagLen := aead.Overhead()
		ciphertext := sealed[:len(sealed)-tagLen]
		tag := sealed[len(sealed)-tagLen:]
		outEnc := optString(opts, "outputEncoding", "base64")
		nonceStr, err := encodeJSData(nonce, outEnc)
		if err != nil {
			throw(err)
		}
		ctStr, err := encodeJSData(ciphertext, outEnc)
		if err != nil {
			throw(err)
		}
		tagStr, err := encodeJSData(tag, outEnc)
		if err != nil {
			throw(err)
		}
		res := inst.vm.NewObject()
		_ = res.Set("nonce", nonceStr)
		_ = res.Set("ciphertext", ctStr)
		_ = res.Set("tag", tagStr)
		return res
	})
	_ = obj.Set("aesGcmDecrypt", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		key, err := decodeJSData(optString(opts, "key", ""), optString(opts, "keyEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("key 无效: %w", err))
		}
		nonce, err := decodeJSData(optString(opts, "nonce", ""), optString(opts, "nonceEncoding", "base64"))
		if err != nil {
			throw(fmt.Errorf("nonce 无效: %w", err))
		}
		ciphertext, err := decodeJSData(optString(opts, "ciphertext", ""), optString(opts, "ciphertextEncoding", "base64"))
		if err != nil {
			throw(fmt.Errorf("ciphertext 无效: %w", err))
		}
		tag, err := decodeJSData(optString(opts, "tag", ""), optString(opts, "tagEncoding", "base64"))
		if err != nil {
			throw(fmt.Errorf("tag 无效: %w", err))
		}
		aad, err := decodeJSData(optString(opts, "aad", ""), optString(opts, "aadEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("aad 无效: %w", err))
		}
		block, err := aes.NewCipher(key)
		if err != nil {
			throw(fmt.Errorf("AES 密钥无效: %w", err))
		}
		aead, err := cipher.NewGCMWithNonceSize(block, len(nonce))
		if err != nil {
			throw(fmt.Errorf("初始化 AES-GCM 失败: %w", err))
		}
		combined := append(append([]byte(nil), ciphertext...), tag...)
		out, err := aead.Open(nil, nonce, combined, aad)
		if err != nil {
			throw(errors.New("AES-GCM 解密失败或认证标签无效"))
		}
		enc, err := encodeJSData(out, optString(opts, "outputEncoding", "utf8"))
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(enc)
	})
	_ = obj.Set("rsaSign", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		alg := strings.ToUpper(optString(opts, "algorithm", "RSA-SHA256"))
		hashID, hashFn, err := rsaHashAlgorithm(alg)
		if err != nil {
			throw(err)
		}
		key, err := parseRSAPrivateKeyPEM(optString(opts, "privateKeyPem", ""))
		if err != nil {
			throw(err)
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		h := hashFn()
		_, _ = h.Write(data)
		sig, err := rsa.SignPKCS1v15(rand.Reader, key, hashID, h.Sum(nil))
		if err != nil {
			throw(fmt.Errorf("RSA 签名失败: %w", err))
		}
		out, err := encodeJSData(sig, optString(opts, "outputEncoding", "base64"))
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})
	_ = obj.Set("rsaVerify", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		alg := strings.ToUpper(optString(opts, "algorithm", "RSA-SHA256"))
		hashID, hashFn, err := rsaHashAlgorithm(alg)
		if err != nil {
			throw(err)
		}
		key, err := parseRSAPublicKeyPEM(optString(opts, "publicKeyPem", ""))
		if err != nil {
			throw(err)
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		sig, err := decodeJSData(optString(opts, "signature", ""), optString(opts, "signatureEncoding", "base64"))
		if err != nil {
			throw(fmt.Errorf("signature 无效: %w", err))
		}
		h := hashFn()
		_, _ = h.Write(data)
		if err := rsa.VerifyPKCS1v15(key, hashID, h.Sum(nil), sig); err != nil {
			return inst.vm.ToValue(false)
		}
		return inst.vm.ToValue(true)
	})
	_ = obj.Set("ecdsaSign", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		curve, hashFn, err := ecdsaAlgorithm(optString(opts, "algorithm", "ES256"))
		if err != nil {
			throw(err)
		}
		key, err := parseECPrivateKeyPEM(optString(opts, "privateKeyPem", ""), curve)
		if err != nil {
			throw(err)
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		h := hashFn()
		_, _ = h.Write(data)
		r, s, err := ecdsa.Sign(rand.Reader, key, h.Sum(nil))
		if err != nil {
			throw(fmt.Errorf("ECDSA 签名失败: %w", err))
		}
		format := strings.ToLower(optString(opts, "format", "ieee"))
		var sig []byte
		switch format {
		case "ieee":
			size := (curve.Params().BitSize + 7) / 8
			sig = make([]byte, size*2)
			r.FillBytes(sig[:size])
			s.FillBytes(sig[size:])
		case "der":
			sig, err = asn1.Marshal(struct{ R, S *big.Int }{r, s})
			if err != nil {
				throw(err)
			}
		default:
			throw(errors.New("format 必须是 ieee 或 der"))
		}
		out, err := encodeJSData(sig, optString(opts, "outputEncoding", "base64"))
		if err != nil {
			throw(err)
		}
		return inst.vm.ToValue(out)
	})
	_ = obj.Set("ecdsaVerify", func(call goja.FunctionCall) goja.Value {
		opts, err := jsOptionalObject(call, 0, "options")
		if err != nil {
			throw(err)
		}
		curve, hashFn, err := ecdsaAlgorithm(optString(opts, "algorithm", "ES256"))
		if err != nil {
			throw(err)
		}
		key, err := parseECPublicKeyPEM(optString(opts, "publicKeyPem", ""), curve)
		if err != nil {
			throw(err)
		}
		data, err := decodeJSData(optString(opts, "data", ""), optString(opts, "dataEncoding", "utf8"))
		if err != nil {
			throw(fmt.Errorf("data 无效: %w", err))
		}
		sig, err := decodeJSData(optString(opts, "signature", ""), optString(opts, "signatureEncoding", "base64"))
		if err != nil {
			throw(fmt.Errorf("signature 无效: %w", err))
		}
		format := strings.ToLower(optString(opts, "format", "ieee"))
		var r, s *big.Int
		switch format {
		case "ieee":
			size := (curve.Params().BitSize + 7) / 8
			if len(sig) != size*2 {
				return inst.vm.ToValue(false)
			}
			r = new(big.Int).SetBytes(sig[:size])
			s = new(big.Int).SetBytes(sig[size:])
		case "der":
			var parsed struct{ R, S *big.Int }
			rest, err := asn1.Unmarshal(sig, &parsed)
			if err != nil || len(rest) != 0 {
				return inst.vm.ToValue(false)
			}
			r, s = parsed.R, parsed.S
		default:
			throw(errors.New("format 必须是 ieee 或 der"))
		}
		h := hashFn()
		_, _ = h.Write(data)
		return inst.vm.ToValue(ecdsa.Verify(key, h.Sum(nil), r, s))
	})
	return obj, nil
}

func (inst *runtimeInstance) jsNumberExport(call goja.FunctionCall, idx int, name string) any {
	if idx >= len(call.Arguments) || isNilRuntimeJSValue(call.Argument(idx)) {
		panic(inst.vm.NewGoError(fmt.Errorf("%s 必须是数字", name)))
	}
	return call.Argument(idx).Export()
}

func pkcs7Pad(data []byte, blockSize int) []byte {
	pad := blockSize - len(data)%blockSize
	out := make([]byte, len(data)+pad)
	copy(out, data)
	for i := len(data); i < len(out); i++ {
		out[i] = byte(pad)
	}
	return out
}

func pkcs7Unpad(data []byte, blockSize int) ([]byte, error) {
	if len(data) == 0 || len(data)%blockSize != 0 {
		return nil, errors.New("PKCS#7 数据长度无效")
	}
	pad := int(data[len(data)-1])
	if pad == 0 || pad > blockSize || pad > len(data) {
		return nil, errors.New("PKCS#7 padding 无效")
	}
	for i := len(data) - pad; i < len(data); i++ {
		if int(data[i]) != pad {
			return nil, errors.New("PKCS#7 padding 无效")
		}
	}
	return data[:len(data)-pad], nil
}

func rsaHashAlgorithm(alg string) (crypto.Hash, func() hashWriter, error) {
	switch strings.ToUpper(strings.TrimSpace(alg)) {
	case "RSA-SHA1", "SHA1WITHRSA":
		return crypto.SHA1, func() hashWriter { return sha1.New() }, nil
	case "RSA-SHA256", "SHA256WITHRSA":
		return crypto.SHA256, func() hashWriter { return sha256.New() }, nil
	case "RSA-SHA384", "SHA384WITHRSA":
		return crypto.SHA384, func() hashWriter { return sha512.New384() }, nil
	case "RSA-SHA512", "SHA512WITHRSA":
		return crypto.SHA512, func() hashWriter { return sha512.New() }, nil
	default:
		return 0, nil, fmt.Errorf("不支持的 RSA 算法 %q", alg)
	}
}

type hashWriter interface {
	Write([]byte) (int, error)
	Sum([]byte) []byte
}

func ecdsaAlgorithm(alg string) (elliptic.Curve, func() hashWriter, error) {
	switch strings.ToUpper(strings.TrimSpace(alg)) {
	case "ES256":
		return elliptic.P256(), func() hashWriter { return sha256.New() }, nil
	case "ES384":
		return elliptic.P384(), func() hashWriter { return sha512.New384() }, nil
	case "ES512":
		return elliptic.P521(), func() hashWriter { return sha512.New() }, nil
	default:
		return nil, nil, fmt.Errorf("不支持的 ECDSA 算法 %q", alg)
	}
}

func parsePEMBlock(raw, expectedPrefix string) ([]byte, error) {
	block, _ := pem.Decode([]byte(strings.TrimSpace(raw)))
	if block == nil {
		return nil, errors.New("PEM 密钥无效")
	}
	if expectedPrefix != "" && !strings.HasPrefix(block.Type, expectedPrefix) {
		return nil, fmt.Errorf("PEM 类型 %q 不符合预期", block.Type)
	}
	return block.Bytes, nil
}

func parseRSAPrivateKeyPEM(raw string) (*rsa.PrivateKey, error) {
	der, err := parsePEMBlock(raw, "")
	if err != nil {
		return nil, err
	}
	if key, err := x509.ParsePKCS1PrivateKey(der); err == nil {
		return key, nil
	}
	parsed, err := x509.ParsePKCS8PrivateKey(der)
	if err != nil {
		return nil, fmt.Errorf("解析 RSA 私钥失败: %w", err)
	}
	key, ok := parsed.(*rsa.PrivateKey)
	if !ok {
		return nil, errors.New("不是 RSA 私钥")
	}
	return key, nil
}

func parseRSAPublicKeyPEM(raw string) (*rsa.PublicKey, error) {
	der, err := parsePEMBlock(raw, "")
	if err != nil {
		return nil, err
	}
	if key, err := x509.ParsePKCS1PublicKey(der); err == nil {
		return key, nil
	}
	if parsed, err := x509.ParsePKIXPublicKey(der); err == nil {
		if key, ok := parsed.(*rsa.PublicKey); ok {
			return key, nil
		}
		return nil, errors.New("不是 RSA 公钥")
	}
	if cert, err := x509.ParseCertificate(der); err == nil {
		if key, ok := cert.PublicKey.(*rsa.PublicKey); ok {
			return key, nil
		}
	}
	return nil, errors.New("解析 RSA 公钥失败")
}

func parseECPrivateKeyPEM(raw string, curve elliptic.Curve) (*ecdsa.PrivateKey, error) {
	der, err := parsePEMBlock(raw, "")
	if err != nil {
		return nil, err
	}
	if key, err := x509.ParseECPrivateKey(der); err == nil {
		if key.Curve != curve {
			return nil, errors.New("ECDSA 私钥曲线与算法不匹配")
		}
		return key, nil
	}
	parsed, err := x509.ParsePKCS8PrivateKey(der)
	if err != nil {
		return nil, fmt.Errorf("解析 ECDSA 私钥失败: %w", err)
	}
	key, ok := parsed.(*ecdsa.PrivateKey)
	if !ok || key.Curve != curve {
		return nil, errors.New("ECDSA 私钥类型或曲线不匹配")
	}
	return key, nil
}

func parseECPublicKeyPEM(raw string, curve elliptic.Curve) (*ecdsa.PublicKey, error) {
	der, err := parsePEMBlock(raw, "")
	if err != nil {
		return nil, err
	}
	if parsed, err := x509.ParsePKIXPublicKey(der); err == nil {
		key, ok := parsed.(*ecdsa.PublicKey)
		if !ok || key.Curve != curve {
			return nil, errors.New("ECDSA 公钥类型或曲线不匹配")
		}
		return key, nil
	}
	if cert, err := x509.ParseCertificate(der); err == nil {
		key, ok := cert.PublicKey.(*ecdsa.PublicKey)
		if !ok || key.Curve != curve {
			return nil, errors.New("ECDSA 公钥类型或曲线不匹配")
		}
		return key, nil
	}
	return nil, errors.New("解析 ECDSA 公钥失败")
}
