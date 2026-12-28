package main

import (
	"compress/gzip"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/hmac"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/x509"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
)

func loadRuntimeWithSettings(t *testing.T, script string, settings map[string]any) *siteRuntime {
	t.Helper()
	var meta SiteRuntimeMeta
	if settings != nil {
		raw, _ := json.Marshal(siteExtraMeta{Settings: settings})
		_ = json.Unmarshal(raw, &meta)
	}
	meta.ID = "testsite"
	meta.Hosts = []string{"test.local"}
	meta.BaseURL = "https://test.example.com"
	meta.AssetVersion = "v1"
	metaRaw, _ := json.Marshal(meta)
	return loadTestRuntime(t, writeRuntimeSite(t, map[string]string{
		"index.js":  script,
		"site.json": string(metaRaw),
	}))
}

type siteExtraMeta struct {
	Settings         map[string]any `json:"settings,omitempty"`
	RuntimeTimeoutMs int64          `json:"runtime_timeout_ms,omitempty"`
}

func TestBuiltinHashModule(t *testing.T) {
	script := `
var hash = require("hash");
app.get("/hash", function () {
  return {
    sha256: hash.sha256("abc"),
    conv: hash.sha256("abc", "base64"),
    stream: hash.createHash("sha256").update("a").update("bc").digest("hex"),
    hmac: hash.createHmac("sha256", "key").update("abc").digest("hex"),
    hmacFn: hash.hmac("sha512", "key", "abc", { outputEncoding: "hex" })
  };
});`
	rt := loadRuntimeWithSettings(t, script, nil)
	rec := runtimeRequest(rt, http.MethodGet, "/hash", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("hash status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	sum := sha256.Sum256([]byte("abc"))
	want := hex.EncodeToString(sum[:])
	if got["sha256"] != want || got["stream"] != want || got["conv"] != base64.StdEncoding.EncodeToString(sum[:]) {
		t.Fatalf("hash values = %#v, want sha256 %s", got, want)
	}
	mac := hmac.New(sha256.New, []byte("key"))
	_, _ = mac.Write([]byte("abc"))
	if got["hmac"] != hex.EncodeToString(mac.Sum(nil)) {
		t.Fatalf("hmac = %#v", got["hmac"])
	}
	if s, _ := got["hmacFn"].(string); len(s) != 128 {
		t.Fatalf("sha512 hmac len = %d", len(s))
	}
}

func TestBuiltinCryptoModule(t *testing.T) {
	rsaKey, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		t.Fatal(err)
	}
	rsaPriv := string(pem.EncodeToMemory(&pem.Block{Type: "RSA PRIVATE KEY", Bytes: x509.MarshalPKCS1PrivateKey(rsaKey)}))
	rsaPubDER, _ := x509.MarshalPKIXPublicKey(&rsaKey.PublicKey)
	rsaPub := string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: rsaPubDER}))
	ecKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	ecPrivDER, _ := x509.MarshalECPrivateKey(ecKey)
	ecPriv := string(pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: ecPrivDER}))
	ecPubDER, _ := x509.MarshalPKIXPublicKey(&ecKey.PublicKey)
	ecPub := string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: ecPubDER}))
	script := `
var crypto = require("crypto");
app.get("/crypto", function () {
  var keyHex = "00112233445566778899aabbccddeeff";
  var ivHex = "0102030405060708090a0b0c0d0e0f10";
  var cbc = crypto.aesCbcEncrypt({ key: keyHex, keyEncoding: "hex", iv: ivHex, ivEncoding: "hex", data: "hello", outputEncoding: "base64" });
  var cbcPlain = crypto.aesCbcDecrypt({ key: keyHex, keyEncoding: "hex", iv: ivHex, ivEncoding: "hex", data: cbc, outputEncoding: "utf8" });
  var gcm = crypto.aesGcmEncrypt({ key: "0123456789abcdef", data: "secret", aad: "aad" });
  var gcmPlain = crypto.aesGcmDecrypt({ key: "0123456789abcdef", nonce: gcm.nonce, ciphertext: gcm.ciphertext, tag: gcm.tag, aad: "aad" });
  var gcmTamper = false;
  try {
    crypto.aesGcmDecrypt({ key: "0123456789abcdef", nonce: gcm.nonce, ciphertext: gcm.ciphertext, tag: gcm.tag, aad: "other" });
  } catch (e) { gcmTamper = true; }
  var rsaSig = crypto.rsaSign({ algorithm: "RSA-SHA256", privateKeyPem: app.settings.rsaPriv, data: "payload" });
  var rsaOk = crypto.rsaVerify({ algorithm: "RSA-SHA256", publicKeyPem: app.settings.rsaPub, data: "payload", signature: rsaSig });
  var ecSig = crypto.ecdsaSign({ algorithm: "ES256", privateKeyPem: app.settings.ecPriv, data: "payload" });
  var ecOk = crypto.ecdsaVerify({ algorithm: "ES256", publicKeyPem: app.settings.ecPub, data: "payload", signature: ecSig });
  return {
    cbc: cbc, cbcPlain: cbcPlain,
    gcmPlain: gcmPlain, gcmTamper: gcmTamper,
    rsaOk: rsaOk, ecOk: ecOk,
    b64: crypto.base64Decode(crypto.base64Encode("你好")),
    b64url: crypto.base64urlDecode(crypto.base64urlEncode("abc+/=")),
    hex: crypto.hexDecode(crypto.hexEncode("abc")),
    randomLen: crypto.randomBytes(16).length,
    uuid: crypto.randomUUID(),
    safeEq: crypto.timingSafeEqual("abc", "abc") && !crypto.timingSafeEqual("abc", "abd")
  };
});`
	rt := loadRuntimeWithSettings(t, script, map[string]any{
		"rsaPriv": rsaPriv, "rsaPub": rsaPub, "ecPriv": ecPriv, "ecPub": ecPub,
	})
	rec := runtimeRequest(rt, http.MethodGet, "/crypto", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("crypto status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["cbcPlain"] != "hello" || got["gcmPlain"] != "secret" || got["gcmTamper"] != true {
		t.Fatalf("symmetric crypto = %#v", got)
	}
	if got["rsaOk"] != true || got["ecOk"] != true || got["b64"] != "你好" || got["b64url"] != "abc+/=" || got["hex"] != "abc" {
		t.Fatalf("crypto results = %#v", got)
	}
	if got["randomLen"] != float64(32) || got["safeEq"] != true {
		t.Fatalf("random/safeEq = %#v", got)
	}
	if uuid, _ := got["uuid"].(string); len(uuid) != 36 {
		t.Fatalf("uuid = %#v", got["uuid"])
	}
}

func TestBuiltinJWTModule(t *testing.T) {
	rsaKey, _ := rsa.GenerateKey(rand.Reader, 2048)
	rsaPrivDER := x509.MarshalPKCS1PrivateKey(rsaKey)
	rsaPriv := string(pem.EncodeToMemory(&pem.Block{Type: "RSA PRIVATE KEY", Bytes: rsaPrivDER}))
	rsaPubDER, _ := x509.MarshalPKIXPublicKey(&rsaKey.PublicKey)
	rsaPub := string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: rsaPubDER}))
	ecKey, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	ecPrivDER, _ := x509.MarshalECPrivateKey(ecKey)
	ecPriv := string(pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: ecPrivDER}))
	ecPubDER, _ := x509.MarshalPKIXPublicKey(&ecKey.PublicKey)
	ecPub := string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: ecPubDER}))
	script := `
var jwt = require("jwt");
function roundtrip(algo, key, verifyKey, extra) {
  var token = jwt.sign({ sub: "user-1", role: "admin" }, key, Object.assign({ algorithm: algo, expiresIn: 60, issuer: "issuer-a", audience: "aud-a" }, extra || {}));
  var payload = jwt.verify(token, verifyKey, { algorithms: [algo], issuer: "issuer-a", audience: "aud-a" });
  return { token: token, sub: payload.sub, role: payload.role, decoded: jwt.decode(token).sub };
}
app.get("/jwt", function () {
  var hs = roundtrip("HS256", "secret-key", "secret-key");
  var rs = roundtrip("RS256", app.settings.rsaPriv, app.settings.rsaPub);
  var es = roundtrip("ES256", app.settings.ecPriv, app.settings.ecPub);
  var expired = jwt.sign({ sub: "old" }, "secret-key", { expiresIn: -10 });
  var expiredRejected = false;
  try { jwt.verify(expired, "secret-key"); } catch (e) { expiredRejected = true; }
  var noneRejected = false;
  try { jwt.verify(jwt.sign({ sub: "x" }, "secret-key", { algorithm: "HS256" }).split(".")[0] + ".e30.", "secret-key", { algorithms: ["HS256"] }); } catch (e) { noneRejected = true; }
  return { hs: hs, rs: rs, es: es, expiredRejected: expiredRejected, noneRejected: noneRejected };
});`
	rt := loadRuntimeWithSettings(t, script, map[string]any{
		"rsaPriv": rsaPriv, "rsaPub": rsaPub, "ecPriv": ecPriv, "ecPub": ecPub,
	})
	rec := runtimeRequest(rt, http.MethodGet, "/jwt", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("jwt status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	for _, k := range []string{"hs", "rs", "es"} {
		m, ok := got[k].(map[string]any)
		if !ok || m["sub"] != "user-1" || m["role"] != "admin" || m["decoded"] != "user-1" {
			t.Fatalf("jwt %s = %#v", k, got[k])
		}
	}
	if got["expiredRejected"] != true || got["noneRejected"] != true {
		t.Fatalf("jwt rejects = %#v", got)
	}
}

func TestBuiltinURLModule(t *testing.T) {
	script := `
var url = require("url");
app.get("/url", function () {
  var u = url.parse("https://api.example.com:8443/v1/items?a=1&b=x%20y#frag");
  return {
    parsed: u,
    formatted: url.format({ protocol: "https:", hostname: "example.com", port: "8080", pathname: "/p", query: { a: "1", b: ["x", "y"] }, hash: "h" }),
    encoded: url.encodeQuery({ a: "x y", b: ["1", "2"] }),
    decoded: url.decodeQuery("?a=x+y&b=1&b=2"),
    percent: url.percentEncode("a b*~")
  };
});`
	rt := loadRuntimeWithSettings(t, script, nil)
	rec := runtimeRequest(rt, http.MethodGet, "/url", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("url status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	parsed := got["parsed"].(map[string]any)
	if parsed["hostname"] != "api.example.com" || parsed["port"] != "8443" || parsed["pathname"] != "/v1/items" {
		t.Fatalf("parsed = %#v", parsed)
	}
	if got["formatted"] != "https://example.com:8080/p?a=1&b=x&b=y#h" || got["encoded"] != "a=x+y&b=1&b=2" || got["percent"] != "a%20b%2A~" {
		t.Fatalf("url results = %#v", got)
	}
}

func TestBuiltinHTTPModule(t *testing.T) {
	var crossOriginAuth string
	var mux http.ServeMux
	mux.HandleFunc("/echo", func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		w.Header().Set("Content-Type", "application/json")
		w.Header().Add("X-Multi", "one")
		w.Header().Add("X-Multi", "two")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"method": r.Method, "query": r.URL.RawQuery, "body": string(body),
			"auth": r.Header.Get("Authorization"), "custom": r.Header.Get("X-Custom"),
		})
	})
	mux.HandleFunc("/redirect", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, "/echo?from=redirect", http.StatusFound)
	})
	mux.HandleFunc("/cross-redirect", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, "http://"+r.Host+"/cross-target", http.StatusFound)
	})
	mux.HandleFunc("/cross-target", func(w http.ResponseWriter, r *http.Request) {
		crossOriginAuth = r.Header.Get("Authorization")
		_, _ = io.WriteString(w, "ok")
	})
	mux.HandleFunc("/gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Encoding", "gzip")
		gz := gzip.NewWriter(w)
		_, _ = io.WriteString(gz, `{"gzip":true}`)
		_ = gz.Close()
	})
	mux.HandleFunc("/slow", func(w http.ResponseWriter, r *http.Request) {
		select {
		case <-time.After(300 * time.Millisecond):
		case <-r.Context().Done():
			return
		}
		_, _ = io.WriteString(w, "late")
	})
	mux.HandleFunc("/big", func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, strings.Repeat("x", 100))
	})
	srv := httptest.NewServer(&mux)
	defer srv.Close()
	other := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		crossOriginAuth = r.Header.Get("Authorization")
		_, _ = io.WriteString(w, "cross-ok")
	}))
	defer other.Close()
	// Use a same-host redirect endpoint that changes scheme/port? Cross-origin test via absolute other URL.
	mux.HandleFunc("/to-other", func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, other.URL+"/target", http.StatusFound)
	})
	script := `
var http = require("http");
var base = app.settings.baseUrl;
app.get("/http", async function () {
  var g = await http.get(base + "/echo", { headers: { "X-Custom": "yes" }, query: { a: "1", b: "two" } });
  var gbody = JSON.parse(g.body);
  var p = await http.post(base + "/echo", { headers: { "X-Custom": "post" }, body: { hello: "world" } });
  var pbody = JSON.parse(p.body);
  var r = await http.get(base + "/redirect");
  var z = await http.get(base + "/gzip");
  var c = await http.get(base + "/to-other", { headers: { "Authorization": "Bearer secret" } });
  var timeoutErr = "";
  try { await http.get(base + "/slow", { timeoutMs: 60 }); } catch (e) { timeoutErr = String(e); }
  var bigErr = "";
  try { await http.get(base + "/big", { maxResponseBytes: 10 }); } catch (e) { bigErr = String(e); }
  return {
    get: gbody, getStatus: g.status, getOk: g.ok, multi: g.headers["x-multi"],
    post: pbody, redirectUrl: r.url, gzipBody: z.body,
    crossBody: c.body, crossAuth: c.headers["x-auth-echo"] || "",
    timeoutErr: timeoutErr, bigErr: bigErr
  };
});`
	rt := loadRuntimeWithSettings(t, script, map[string]any{"baseUrl": srv.URL})
	rec := runtimeRequest(rt, http.MethodGet, "/http", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("http status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	getBody := got["get"].(map[string]any)
	if getBody["method"] != "GET" || getBody["query"] != "a=1&b=two" || getBody["custom"] != "yes" || got["getStatus"] != float64(200) || got["getOk"] != true || got["multi"] != "one, two" {
		t.Fatalf("get = %#v / status=%v multi=%v", getBody, got["getStatus"], got["multi"])
	}
	postBody := got["post"].(map[string]any)
	if postBody["method"] != "POST" || postBody["body"] != `{"hello":"world"}` || postBody["custom"] != "post" {
		t.Fatalf("post = %#v", postBody)
	}
	if !strings.HasSuffix(got["redirectUrl"].(string), "/echo?from=redirect") || got["gzipBody"] != `{"gzip":true}` {
		t.Fatalf("redirect/gzip = %#v", got)
	}
	if got["crossBody"] != "cross-ok" || crossOriginAuth != "" {
		t.Fatalf("cross-origin auth leaked: %q body=%v", crossOriginAuth, got["crossBody"])
	}
	if !strings.Contains(got["timeoutErr"].(string), "超时") || !strings.Contains(got["bigErr"].(string), "大小限制") {
		t.Fatalf("errors timeout=%q big=%q", got["timeoutErr"], got["bigErr"])
	}
}

func TestHTTPAtLoadStageRejected(t *testing.T) {
	dir := writeRuntimeSite(t, map[string]string{
		"index.js": `var http = require("http"); http.get("https://example.com");`,
	})
	cfg := runtimeConfig{SiteID: "testsite", SiteDir: dir, Logger: slog.New(slog.NewTextHandler(io.Discard, nil))}
	rt := newSiteRuntime(cfg)
	defer rt.Stop()
	if err := rt.Load(); err == nil || !strings.Contains(err.Error(), "HTTP 请求只能在请求处理器或定时任务中调用") {
		t.Fatalf("Load error = %v", err)
	}
}

func TestHTTPOperationTimeoutCancelsRequest(t *testing.T) {
	slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		select {
		case <-time.After(5 * time.Second):
		case <-r.Context().Done():
		}
	}))
	defer slow.Close()
	script := fmt.Sprintf(`
var http = require("http");
app.get("/hang", async function () {
  await http.get(%q);
  return { ok: true };
});`, slow.URL)
	metaRaw, _ := json.Marshal(SiteRuntimeMeta{
		ID: "testsite", Hosts: []string{"test.local"}, RuntimeTimeoutMs: 60,
	})
	dir := writeRuntimeSite(t, map[string]string{"index.js": script, "site.json": string(metaRaw)})
	rt := loadTestRuntime(t, dir)
	start := time.Now()
	rec := runtimeRequest(rt, http.MethodGet, "/hang", "", "")
	if rec.Code != http.StatusGatewayTimeout || time.Since(start) > time.Second {
		t.Fatalf("timeout => %d %q elapsed=%v", rec.Code, rec.Body.String(), time.Since(start))
	}
}

func TestHTTPQueryScalarRedirectsAndContentType(t *testing.T) {
	var mu sync.Mutex
	var customCTs []string
	mux := http.NewServeMux()
	mux.HandleFunc("/echo", func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		if r.Header.Get("X-Check-CT") != "" {
			mu.Lock()
			customCTs = append(customCTs, r.Header.Get("Content-Type"))
			mu.Unlock()
		}
		_ = json.NewEncoder(w).Encode(map[string]any{
			"method": r.Method, "query": r.URL.RawQuery, "body": string(body),
			"ct": r.Header.Get("Content-Type"), "xff": r.Header.Get("X-Forwarded-For"),
		})
	})
	for _, code := range []int{http.StatusTemporaryRedirect, http.StatusPermanentRedirect, http.StatusSeeOther} {
		c := code
		mux.HandleFunc(fmt.Sprintf("/r%d", c), func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, "/echo", c)
		})
	}
	srv := httptest.NewServer(mux)
	defer srv.Close()
	script := `
var http = require("http");
var base = app.settings.baseUrl;
app.get("/http2", async function () {
  var g = await http.get(base + "/echo", { query: { n: 2, b: true, a: "x y" }, method: "POST" });
  var p307 = await http.post(base + "/r307", { body: { x: 1 } });
  var p308 = await http.post(base + "/r308", { body: { x: 2 } });
  var p303 = await http.post(base + "/r303", { body: { x: 3 } });
  var cts = [];
  for (var i = 0; i < 8; i++) {
    var r = await http.post(base + "/echo", {
      headers: { "Content-Type": "application/custom", "X-Check-CT": "1" },
      body: { i: i }
    });
    cts.push(JSON.parse(r.body).ct);
  }
  return { g: JSON.parse(g.body), p307: JSON.parse(p307.body), p308: JSON.parse(p308.body), p303: JSON.parse(p303.body), cts: cts };
});`
	rt := loadRuntimeWithSettings(t, script, map[string]any{"baseUrl": srv.URL})
	rec := runtimeRequest(rt, http.MethodGet, "/http2", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("http2 status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	g := got["g"].(map[string]any)
	if g["method"] != "GET" || g["query"] != "a=x+y&b=true&n=2" {
		t.Fatalf("http.get force GET/query = %#v", g)
	}
	p307 := got["p307"].(map[string]any)
	if p307["method"] != "POST" || p307["body"] != `{"x":1}` || p307["ct"] != "application/json" {
		t.Fatalf("307 redirect = %#v", p307)
	}
	p308 := got["p308"].(map[string]any)
	if p308["method"] != "POST" || p308["body"] != `{"x":2}` {
		t.Fatalf("308 redirect = %#v", p308)
	}
	p303 := got["p303"].(map[string]any)
	if p303["method"] != "GET" || p303["body"] != "" {
		t.Fatalf("303 redirect = %#v", p303)
	}
	cts := got["cts"].([]any)
	for _, ct := range cts {
		if ct != "application/custom" {
			t.Fatalf("explicit Content-Type overridden: %#v", cts)
		}
	}
}

func TestBuiltinHTTPTLSOptions(t *testing.T) {
	up := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, "tls-ok")
	}))
	defer up.Close()
	certPEM := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: up.Certificate().Raw}))
	script := `
var http = require("http");
var base = app.settings.baseUrl;
app.get("/tls", async function () {
  var rejected = false;
  try { await http.get(base + "/"); } catch (e) { rejected = true; }
  var insecure = await http.get(base + "/", { tls: { insecureSkipVerify: true } });
  var ca = await http.get(base + "/", { tls: { caPem: app.settings.caPem, serverName: "wrong.invalid" } }).then(function(){ return "ok"; }, function(){ return "rejected"; });
  var caOk = await http.get(base + "/", { tls: { caPem: app.settings.caPem } });
  return { rejected: rejected, insecure: insecure.body, caMismatch: ca, caOk: caOk.body };
});`
	rt := loadRuntimeWithSettings(t, script, map[string]any{"baseUrl": up.URL, "caPem": certPEM})
	rec := runtimeRequest(rt, http.MethodGet, "/tls", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("tls status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["rejected"] != true || got["insecure"] != "tls-ok" || got["caMismatch"] != "rejected" || got["caOk"] != "tls-ok" {
		t.Fatalf("http tls results = %#v", got)
	}
}

func TestJWTAlgorithmConfusionRejected(t *testing.T) {
	rsaKey, _ := rsa.GenerateKey(rand.Reader, 2048)
	rsaPubDER, _ := x509.MarshalPKIXPublicKey(&rsaKey.PublicKey)
	rsaPub := string(pem.EncodeToMemory(&pem.Block{Type: "PUBLIC KEY", Bytes: rsaPubDER}))
	script := `
var jwt = require("jwt");
function attempt() {
  var token = jwt.sign({ sub: "u" }, "secret-key", { algorithm: "HS256" });
  try {
    jwt.verify(token, app.settings.rsaPub, { algorithms: ["HS256"] });
    return false;
  } catch (e) {
    return true;
  }
}
function signPem() {
  try {
    jwt.sign({ sub: "u" }, app.settings.rsaPub, { algorithm: "HS256" });
    return false;
  } catch (e) {
    return true;
  }
}
app.get("/confusion", function () { return { verify: attempt(), sign: signPem() }; });`
	rt := loadRuntimeWithSettings(t, script, map[string]any{"rsaPub": rsaPub})
	rec := runtimeRequest(rt, http.MethodGet, "/confusion", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("confusion status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["verify"] != true || got["sign"] != true {
		t.Fatalf("algorithm confusion not rejected: %#v", got)
	}
}

func TestHTTPEmptyGzipResponse(t *testing.T) {
	mux := http.NewServeMux()
	mux.HandleFunc("/empty-gzip", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Encoding", "gzip")
		w.WriteHeader(http.StatusOK)
	})
	srv := httptest.NewServer(mux)
	defer srv.Close()
	script := `
var http = require("http");
var base = app.settings.baseUrl;
app.get("/empty", async function () {
  var r = await http.get(base + "/empty-gzip");
  var h = await http.head(base + "/empty-gzip");
  return { status: r.status, body: r.body, bytes: r.bytes, headStatus: h.status };
});`
	rt := loadRuntimeWithSettings(t, script, map[string]any{"baseUrl": srv.URL})
	rec := runtimeRequest(rt, http.MethodGet, "/empty", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("empty gzip status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	if got["status"] != float64(200) || got["body"] != "" || got["bytes"] != float64(0) || got["headStatus"] != float64(200) {
		t.Fatalf("empty gzip response = %#v", got)
	}
}

func TestJWTMalformedClaimsAndDecodeValidation(t *testing.T) {
	script := `
var jwt = require("jwt");
function rejects(fn) { try { fn(); return false; } catch (e) { return true; } }
app.get("/jwt-check", function () {
  return {
    expString: rejects(function () { jwt.verify(jwt.sign({ sub: "u", exp: "0" }, "secret"), "secret"); }),
    expNull: rejects(function () { jwt.verify(jwt.sign({ sub: "u", exp: null }, "secret"), "secret"); }),
    nbfString: rejects(function () { jwt.verify(jwt.sign({ sub: "u", nbf: "future" }, "secret"), "secret"); }),
    expNow: rejects(function () { jwt.verify(jwt.sign({ sub: "u" }, "secret", { expiresIn: 0 }), "secret"); }),
    badSigDecode: rejects(function () { jwt.decode("e30.e30.!!!"); }),
    goodDecode: jwt.decode("e30.e30.").sub === undefined
  };
});`
	rt := loadRuntimeWithSettings(t, script, nil)
	rec := runtimeRequest(rt, http.MethodGet, "/jwt-check", "", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("jwt check status=%d body=%s", rec.Code, rec.Body.String())
	}
	got := decodeRuntimeJSON(t, rec)
	for _, key := range []string{"expString", "expNull", "nbfString", "expNow", "badSigDecode", "goodDecode"} {
		if got[key] != true {
			t.Fatalf("jwt check %s = %#v (all=%#v)", key, got[key], got)
		}
	}
}

func writeKeyFiles(t *testing.T, dir string, files map[string][]byte) {
	t.Helper()
	for name, data := range files {
		if err := os.WriteFile(filepath.Join(dir, name), data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
}
