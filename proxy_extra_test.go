package main

import (
	"bufio"
	"compress/gzip"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/json"
	"encoding/pem"
	"fmt"
	"io"
	"log/slog"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestProxyHealthCheckThresholds(t *testing.T) {
	var status atomic.Int32
	status.Store(500)
	var probePath atomic.Value
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		probePath.Store(r.URL.Path + ":" + r.Method)
		w.WriteHeader(int(status.Load()))
	}))
	t.Cleanup(srv.Close)
	cfg, err := parseProxyConfig("/api", map[string]any{
		"upstreams": []any{srv.URL},
		"healthCheck": map[string]any{
			"enabled":        true,
			"path":           "/health",
			"intervalMs":     100000,
			"timeoutMs":      500,
			"unhealthyAfter": 2,
			"healthyAfter":   2,
			"expectedStatus": []any{204},
		},
	})
	if err != nil {
		t.Fatalf("parseProxyConfig: %v", err)
	}
	route := newProxyRoute("testsite", slog.New(slog.NewTextHandler(io.Discard, nil)), cfg)
	t.Cleanup(func() { route.cancel(); route.stopHealth() })
	up := route.upstreams[0]
	probe := func() { route.probeUpstream(context.Background(), up) }
	if !up.healthy.Load() {
		t.Fatal("upstream must start optimistically healthy")
	}
	probe()
	if !up.healthy.Load() {
		t.Fatal("one failure below threshold marked unhealthy")
	}
	probe()
	if up.healthy.Load() {
		t.Fatal("two failures should mark unhealthy")
	}
	if got, _ := probePath.Load().(string); got != "/health:GET" {
		t.Fatalf("probe request = %q", got)
	}
	status.Store(204)
	probe()
	if up.healthy.Load() {
		t.Fatal("one success below healthyAfter should not restore")
	}
	probe()
	if !up.healthy.Load() {
		t.Fatal("healthyAfter successes should restore upstream")
	}
}

func TestProxyHealthFailoverAndBackup(t *testing.T) {
	var primaryHealthy, backupHealthy atomic.Bool
	var primaryProbes, backupProbes atomic.Int32
	mk := func(name string, healthy *atomic.Bool, probes *atomic.Int32) *httptest.Server {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/health" {
				probes.Add(1)
				if healthy.Load() {
					w.WriteHeader(http.StatusOK)
				} else {
					w.WriteHeader(http.StatusInternalServerError)
				}
				return
			}
			_, _ = io.WriteString(w, name)
		}))
		t.Cleanup(srv.Close)
		return srv
	}
	primaryHealthy.Store(true)
	backupHealthy.Store(true)
	primary := mk("primary", &primaryHealthy, &primaryProbes)
	backup := mk("backup", &backupHealthy, &backupProbes)
	rt := loadProxyScript(t, "/api", map[string]any{
		"upstreams": []any{
			primary.URL,
			map[string]any{"url": backup.URL, "backup": true},
		},
		"loadBalancer": "roundRobin",
		"healthCheck": map[string]any{
			"enabled":        true,
			"path":           "/health",
			"intervalMs":     100,
			"timeoutMs":      300,
			"unhealthyAfter": 1,
			"healthyAfter":   1,
			"expectedStatus": []any{200},
		},
		"errorResponse": map[string]any{"status": 503, "body": "no-upstream"},
	}, "")
	waitFor(t, 2*time.Second, func() bool { return primaryProbes.Load() > 0 && backupProbes.Load() > 0 })
	if body := proxyTestRequest(t, rt, "GET", "/api/x").Body.String(); body != "primary" {
		t.Fatalf("initial upstream = %q", body)
	}
	primaryHealthy.Store(false)
	waitFor(t, 2*time.Second, func() bool {
		return proxyTestRequest(t, rt, "GET", "/api/x").Body.String() == "backup"
	})
	backupHealthy.Store(false)
	waitFor(t, 2*time.Second, func() bool {
		rec := proxyTestRequest(t, rt, "GET", "/api/x")
		return rec.Code == 503 && rec.Body.String() == "no-upstream"
	})
	primaryHealthy.Store(true)
	waitFor(t, 2*time.Second, func() bool {
		return proxyTestRequest(t, rt, "GET", "/api/x").Body.String() == "primary"
	})
}

func TestProxyRetry(t *testing.T) {
	t.Run("status failover", func(t *testing.T) {
		var aHits, bHits atomic.Int32
		a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			aHits.Add(1)
			w.WriteHeader(http.StatusServiceUnavailable)
		}))
		t.Cleanup(a.Close)
		b := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			bHits.Add(1)
			_, _ = io.WriteString(w, "b")
		}))
		t.Cleanup(b.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "roundRobin",
			"retry":        map[string]any{"attempts": 2, "methods": []any{"GET"}, "statuses": []any{503}},
		}, "")
		rec := proxyTestRequest(t, rt, "GET", "/api/x")
		if rec.Code != 200 || rec.Body.String() != "b" || aHits.Load() != 1 || bHits.Load() != 1 {
			t.Fatalf("retry => %d %q hits=%d/%d", rec.Code, rec.Body.String(), aHits.Load(), bHits.Load())
		}
	})
	t.Run("post default no retry", func(t *testing.T) {
		var aHits, bHits atomic.Int32
		a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			aHits.Add(1)
			w.WriteHeader(http.StatusServiceUnavailable)
		}))
		t.Cleanup(a.Close)
		b := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			bHits.Add(1)
			_, _ = io.WriteString(w, "b")
		}))
		t.Cleanup(b.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "roundRobin",
			"retry":        map[string]any{"attempts": 2, "statuses": []any{503}},
		}, "")
		rec := runtimeRequest(rt, "POST", "/api/x", "payload", "text/plain")
		if rec.Code != 503 || aHits.Load() != 1 || bHits.Load() != 0 {
			t.Fatalf("POST retry default => %d hits=%d/%d", rec.Code, aHits.Load(), bHits.Load())
		}
	})
	t.Run("post configured retry replays body", func(t *testing.T) {
		var aBody, bBody string
		var mu sync.Mutex
		a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			b, _ := io.ReadAll(r.Body)
			mu.Lock()
			aBody = string(b)
			mu.Unlock()
			w.WriteHeader(http.StatusServiceUnavailable)
		}))
		t.Cleanup(a.Close)
		b := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			b, _ := io.ReadAll(r.Body)
			mu.Lock()
			bBody = string(b)
			mu.Unlock()
			_, _ = io.WriteString(w, "B:"+string(b))
		}))
		t.Cleanup(b.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "roundRobin",
			"retry":        map[string]any{"attempts": 2, "methods": []any{"POST"}, "statuses": []any{503}},
		}, "")
		rec := runtimeRequest(rt, "POST", "/api/x", "payload", "text/plain")
		if rec.Code != 200 || rec.Body.String() != "B:payload" {
			t.Fatalf("retry body => %d %q", rec.Code, rec.Body.String())
		}
		mu.Lock()
		if aBody != "payload" || bBody != "payload" {
			t.Fatalf("replayed bodies = %q / %q", aBody, bBody)
		}
		mu.Unlock()
	})
	t.Run("backoff", func(t *testing.T) {
		a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.WriteHeader(http.StatusServiceUnavailable)
		}))
		t.Cleanup(a.Close)
		b := upstreamServer(t, "b")
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "roundRobin",
			"retry":        map[string]any{"attempts": 2, "methods": []any{"GET"}, "statuses": []any{503}, "backoffMs": 80},
		}, "")
		start := time.Now()
		rec := proxyTestRequest(t, rt, "GET", "/api/x")
		elapsed := time.Since(start)
		if rec.Code != 200 || rec.Body.String() != "b" || elapsed < 70*time.Millisecond {
			t.Fatalf("backoff => %d %q elapsed=%v", rec.Code, rec.Body.String(), elapsed)
		}
	})
	t.Run("transport error retry", func(t *testing.T) {
		closed := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {}))
		closedURL := closed.URL
		closed.Close()
		b := upstreamServer(t, "b")
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{closedURL, b.URL},
			"loadBalancer": "roundRobin",
			"retry":        map[string]any{"attempts": 2, "methods": []any{"GET"}},
		}, "")
		rec := proxyTestRequest(t, rt, "GET", "/api/x")
		if rec.Code != 200 || rec.Body.String() != "b" {
			t.Fatalf("transport retry => %d %q", rec.Code, rec.Body.String())
		}
	})
	t.Run("exhausted returns last response", func(t *testing.T) {
		var aHits, bHits atomic.Int32
		a := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			aHits.Add(1)
			w.WriteHeader(http.StatusBadGateway)
			_, _ = io.WriteString(w, "a")
		}))
		t.Cleanup(a.Close)
		b := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			bHits.Add(1)
			w.WriteHeader(http.StatusBadGateway)
			_, _ = io.WriteString(w, "b")
		}))
		t.Cleanup(b.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams":    []any{a.URL, b.URL},
			"loadBalancer": "roundRobin",
			"retry":        map[string]any{"attempts": 2, "methods": []any{"GET"}, "statuses": []any{502}},
		}, "")
		rec := proxyTestRequest(t, rt, "GET", "/api/x")
		if rec.Code != 502 || aHits.Load() != 1 || bHits.Load() != 1 {
			t.Fatalf("exhausted => %d hits=%d/%d", rec.Code, aHits.Load(), bHits.Load())
		}
	})
}

func TestProxyTimeoutAndCancellation(t *testing.T) {
	t.Run("response header timeout", func(t *testing.T) {
		slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			select {
			case <-time.After(400 * time.Millisecond):
			case <-r.Context().Done():
				return
			}
			_, _ = io.WriteString(w, "late")
		}))
		t.Cleanup(slow.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{slow.URL},
			"timeouts":  map[string]any{"connectMs": 500, "responseMs": 60, "idleMs": 500},
		}, "")
		start := time.Now()
		rec := proxyTestRequest(t, rt, "GET", "/api/x")
		if rec.Code != http.StatusBadGateway || time.Since(start) > 300*time.Millisecond {
			t.Fatalf("response timeout => %d %q elapsed=%v", rec.Code, rec.Body.String(), time.Since(start))
		}
	})
	t.Run("idle timeout", func(t *testing.T) {
		var upstreamCanceled atomic.Bool
		slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "text/plain")
			w.WriteHeader(200)
			_, _ = io.WriteString(w, "first")
			if fl, ok := w.(http.Flusher); ok {
				fl.Flush()
			}
			select {
			case <-time.After(400 * time.Millisecond):
			case <-r.Context().Done():
				upstreamCanceled.Store(true)
				return
			}
			_, _ = io.WriteString(w, "final")
		}))
		t.Cleanup(slow.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{slow.URL},
			"timeouts":  map[string]any{"connectMs": 500, "responseMs": 1000, "idleMs": 60},
		}, "")
		live := httptest.NewServer(rt)
		t.Cleanup(live.Close)
		start := time.Now()
		resp, err := http.Get(live.URL + "/api/x")
		if err != nil {
			t.Fatalf("GET: %v", err)
		}
		body, readErr := io.ReadAll(resp.Body)
		_ = resp.Body.Close()
		elapsed := time.Since(start)
		if elapsed > 300*time.Millisecond || strings.Contains(string(body), "final") || (readErr == nil && string(body) != "first") {
			t.Fatalf("idle timeout body=%q err=%v elapsed=%v", string(body), readErr, elapsed)
		}
		waitFor(t, 500*time.Millisecond, upstreamCanceled.Load)
	})
	t.Run("client cancellation cancels upstream", func(t *testing.T) {
		started := make(chan struct{})
		canceled := make(chan struct{})
		slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			close(started)
			<-r.Context().Done()
			close(canceled)
		}))
		t.Cleanup(slow.Close)
		rt := loadProxyScript(t, "/api", map[string]any{"upstreams": []any{slow.URL}}, "")
		live := httptest.NewServer(rt)
		t.Cleanup(live.Close)
		ctx, cancel := context.WithCancel(context.Background())
		req, _ := http.NewRequestWithContext(ctx, "GET", live.URL+"/api/x", nil)
		done := make(chan error, 1)
		go func() {
			resp, err := http.DefaultClient.Do(req)
			if resp != nil {
				_ = resp.Body.Close()
			}
			done <- err
		}()
		select {
		case <-started:
		case <-time.After(2 * time.Second):
			t.Fatal("upstream never received request")
		}
		cancel()
		select {
		case <-canceled:
		case <-time.After(2 * time.Second):
			t.Fatal("upstream context not canceled after client disconnect")
		}
		<-done
	})
}

func TestProxyStreamingSSEAndChunked(t *testing.T) {
	t.Run("SSE flushes immediately", func(t *testing.T) {
		release := make(chan struct{})
		up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "text/event-stream")
			w.WriteHeader(200)
			_, _ = io.WriteString(w, "data: one\n\n")
			if fl, ok := w.(http.Flusher); ok {
				fl.Flush()
			}
			select {
			case <-release:
			case <-r.Context().Done():
				return
			}
			_, _ = io.WriteString(w, "data: two\n\n")
			if fl, ok := w.(http.Flusher); ok {
				fl.Flush()
			}
		}))
		t.Cleanup(up.Close)
		rt := loadProxyScript(t, "/api", map[string]any{"upstreams": []any{up.URL}}, "")
		live := httptest.NewServer(rt)
		t.Cleanup(live.Close)
		resp, err := http.Get(live.URL + "/api/sse")
		if err != nil {
			t.Fatalf("GET: %v", err)
		}
		defer resp.Body.Close()
		br := bufio.NewReader(resp.Body)
		type result struct {
			line string
			err  error
		}
		firstLine := make(chan result, 1)
		go func() {
			line, err := br.ReadString('\n')
			firstLine <- result{line, err}
		}()
		select {
		case r := <-firstLine:
			if r.err != nil || r.line != "data: one\n" {
				t.Fatalf("first SSE line = %q err=%v", r.line, r.err)
			}
		case <-time.After(time.Second):
			t.Fatal("SSE chunk was buffered")
		}
		close(release)
	})
	t.Run("chunked periodic flush", func(t *testing.T) {
		release := make(chan struct{})
		up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			w.Header().Set("Content-Type", "text/plain")
			w.WriteHeader(200)
			_, _ = io.WriteString(w, "chunk-1")
			if fl, ok := w.(http.Flusher); ok {
				fl.Flush()
			}
			select {
			case <-release:
			case <-r.Context().Done():
				return
			}
			_, _ = io.WriteString(w, "chunk-2")
		}))
		t.Cleanup(up.Close)
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{up.URL},
			"streaming": map[string]any{"flushIntervalMs": 20},
		}, "")
		live := httptest.NewServer(rt)
		t.Cleanup(live.Close)
		resp, err := http.Get(live.URL + "/api/chunk")
		if err != nil {
			t.Fatalf("GET: %v", err)
		}
		defer resp.Body.Close()
		buf := make([]byte, len("chunk-1"))
		readCh := make(chan error, 1)
		go func() {
			_, err := io.ReadFull(resp.Body, buf)
			readCh <- err
		}()
		select {
		case err := <-readCh:
			if err != nil || string(buf) != "chunk-1" {
				t.Fatalf("first chunk = %q err=%v", string(buf), err)
			}
		case <-time.After(time.Second):
			t.Fatal("chunked response was buffered")
		}
		close(release)
	})
}

func TestProxyWebSocket(t *testing.T) {
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hj, ok := w.(http.Hijacker)
		if !ok {
			http.Error(w, "no hijack", 500)
			return
		}
		conn, rw, err := hj.Hijack()
		if err != nil {
			return
		}
		defer conn.Close()
		_, _ = rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
		_ = rw.Flush()
		buf := make([]byte, 4)
		if _, err := io.ReadFull(rw, buf); err != nil {
			return
		}
		_, _ = rw.Write(buf)
		_ = rw.Flush()
	}))
	t.Cleanup(up.Close)
	rt := loadProxyScript(t, "/ws", map[string]any{"upstreams": []any{up.URL}}, "")
	live := httptest.NewServer(rt)
	t.Cleanup(live.Close)
	addr := strings.TrimPrefix(live.URL, "http://")
	conn, err := net.DialTimeout("tcp", addr, 2*time.Second)
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	defer conn.Close()
	_ = conn.SetDeadline(time.Now().Add(3 * time.Second))
	_, _ = io.WriteString(conn, "GET /ws/echo HTTP/1.1\r\nHost: test.local\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n")
	br := bufio.NewReader(conn)
	status, err := br.ReadString('\n')
	if err != nil || !strings.Contains(status, "101") {
		t.Fatalf("upgrade status = %q err=%v", status, err)
	}
	for {
		line, err := br.ReadString('\n')
		if err != nil {
			t.Fatalf("upgrade header: %v", err)
		}
		if line == "\r\n" {
			break
		}
	}
	_, _ = conn.Write([]byte("ping"))
	echo := make([]byte, 4)
	if _, err := io.ReadFull(br, echo); err != nil || string(echo) != "ping" {
		t.Fatalf("ws echo = %q err=%v", string(echo), err)
	}
	rtOff := loadProxyScript(t, "/ws", map[string]any{"upstreams": []any{up.URL}, "websocket": false}, "")
	req := httptest.NewRequest("GET", "http://test.local/ws/x", nil)
	req.Header.Set("Connection", "Upgrade")
	req.Header.Set("Upgrade", "websocket")
	rec := httptest.NewRecorder()
	rtOff.ServeHTTP(rec, req)
	if rec.Code != http.StatusUpgradeRequired {
		t.Fatalf("websocket disabled status = %d", rec.Code)
	}
}

func TestProxyTLSAndMutualTLS(t *testing.T) {
	up := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, "tls-ok")
	}))
	t.Cleanup(up.Close)
	certPEM := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: up.Certificate().Raw}))
	t.Run("self-signed rejected by default", func(t *testing.T) {
		rt := loadProxyScript(t, "/api", map[string]any{"upstreams": []any{up.URL}}, "")
		if rec := proxyTestRequest(t, rt, "GET", "/api/x"); rec.Code != 502 {
			t.Fatalf("default TLS => %d %q", rec.Code, rec.Body.String())
		}
	})
	t.Run("insecureSkipVerify", func(t *testing.T) {
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{up.URL},
			"tls":       map[string]any{"insecureSkipVerify": true},
		}, "")
		if rec := proxyTestRequest(t, rt, "GET", "/api/x"); rec.Code != 200 || rec.Body.String() != "tls-ok" {
			t.Fatalf("insecure TLS => %d %q", rec.Code, rec.Body.String())
		}
	})
	t.Run("custom CA", func(t *testing.T) {
		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{up.URL},
			"tls":       map[string]any{"caPem": certPEM},
		}, "")
		if rec := proxyTestRequest(t, rt, "GET", "/api/x"); rec.Code != 200 || rec.Body.String() != "tls-ok" {
			t.Fatalf("custom CA => %d %q", rec.Code, rec.Body.String())
		}
		badName := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{up.URL},
			"tls":       map[string]any{"caPem": certPEM, "serverName": "wrong.invalid"},
		}, "")
		if rec := proxyTestRequest(t, badName, "GET", "/api/x"); rec.Code != 502 {
			t.Fatalf("serverName mismatch => %d", rec.Code)
		}
	})
	t.Run("mutual TLS", func(t *testing.T) {
		caKey, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		now := time.Now()
		caTmpl := &x509.Certificate{
			SerialNumber:          big.NewInt(1),
			Subject:               pkix.Name{CommonName: "Test CA"},
			NotBefore:             now.Add(-time.Hour),
			NotAfter:              now.Add(24 * time.Hour),
			IsCA:                  true,
			BasicConstraintsValid: true,
			KeyUsage:              x509.KeyUsageCertSign | x509.KeyUsageDigitalSignature,
		}
		caDER, err := x509.CreateCertificate(rand.Reader, caTmpl, caTmpl, &caKey.PublicKey, caKey)
		if err != nil {
			t.Fatalf("CA cert: %v", err)
		}
		caCert, _ := x509.ParseCertificate(caDER)
		caPEM := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: caDER}))

		serverKey, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		serverTmpl := &x509.Certificate{
			SerialNumber: big.NewInt(2),
			Subject:      pkix.Name{CommonName: "localhost"},
			DNSNames:     []string{"localhost"},
			IPAddresses:  []net.IP{net.ParseIP("127.0.0.1")},
			NotBefore:    now.Add(-time.Hour),
			NotAfter:     now.Add(24 * time.Hour),
			KeyUsage:     x509.KeyUsageDigitalSignature,
			ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
		}
		serverDER, err := x509.CreateCertificate(rand.Reader, serverTmpl, caCert, &serverKey.PublicKey, caKey)
		if err != nil {
			t.Fatalf("server cert: %v", err)
		}
		serverCertPEM := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: serverDER}))
		serverKeyDER, _ := x509.MarshalECPrivateKey(serverKey)
		serverKeyPEM := pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: serverKeyDER})
		serverCert, err := tls.X509KeyPair([]byte(serverCertPEM), serverKeyPEM)
		if err != nil {
			t.Fatalf("server keypair: %v", err)
		}
		caPool := x509.NewCertPool()
		caPool.AddCert(caCert)

		clientKey, _ := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
		clientTmpl := &x509.Certificate{
			SerialNumber: big.NewInt(3),
			Subject:      pkix.Name{CommonName: "test-client"},
			NotBefore:    now.Add(-time.Hour),
			NotAfter:     now.Add(24 * time.Hour),
			KeyUsage:     x509.KeyUsageDigitalSignature,
			ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageClientAuth},
		}
		clientDER, err := x509.CreateCertificate(rand.Reader, clientTmpl, caCert, &clientKey.PublicKey, caKey)
		if err != nil {
			t.Fatalf("client cert: %v", err)
		}
		clientCertPEM := string(pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: clientDER}))
		clientKeyDER, _ := x509.MarshalECPrivateKey(clientKey)
		clientKeyPEM := string(pem.EncodeToMemory(&pem.Block{Type: "EC PRIVATE KEY", Bytes: clientKeyDER}))

		mtlsSrv := httptest.NewUnstartedServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.TLS == nil || len(r.TLS.PeerCertificates) == 0 {
				http.Error(w, "no client cert", 500)
				return
			}
			_, _ = io.WriteString(w, "mtls-ok")
		}))
		mtlsSrv.TLS = &tls.Config{
			Certificates: []tls.Certificate{serverCert},
			ClientAuth:   tls.RequireAndVerifyClientCert,
			ClientCAs:    caPool,
		}
		mtlsSrv.StartTLS()
		t.Cleanup(mtlsSrv.Close)

		rt := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{mtlsSrv.URL},
			"tls": map[string]any{
				"caPem":         caPEM,
				"serverName":    "localhost",
				"clientCertPem": clientCertPEM,
				"clientKeyPem":  clientKeyPEM,
			},
		}, "")
		if rec := proxyTestRequest(t, rt, "GET", "/api/x"); rec.Code != 200 || rec.Body.String() != "mtls-ok" {
			t.Fatalf("mTLS => %d %q", rec.Code, rec.Body.String())
		}
		noClient := loadProxyScript(t, "/api", map[string]any{
			"upstreams": []any{mtlsSrv.URL},
			"tls":       map[string]any{"caPem": caPEM, "serverName": "localhost"},
		}, "")
		if rec := proxyTestRequest(t, noClient, "GET", "/api/x"); rec.Code != 502 {
			t.Fatalf("mTLS without client cert => %d", rec.Code)
		}
	})
}

func TestProxyGzipCoordination(t *testing.T) {
	var mu sync.Mutex
	seenAE := map[string]string{}
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ae := r.Header.Get("Accept-Encoding")
		mu.Lock()
		seenAE[r.URL.Path] = ae
		mu.Unlock()
		w.Header().Set("Content-Type", "text/plain; charset=utf-8")
		if ae == "gzip" {
			w.Header().Set("Content-Encoding", "gzip")
			gz := gzip.NewWriter(w)
			_, _ = io.WriteString(gz, "hello-gz")
			_ = gz.Close()
			return
		}
		_, _ = io.WriteString(w, "hello-plain")
	}))
	t.Cleanup(up.Close)
	root := t.TempDir()
	script := fmt.Sprintf(`
app.proxy("/gz-off", { upstreams: [%q], compression: { gzip: false } });
app.proxy("/gz-on", { upstreams: [%q], compression: { gzip: true } });
`, up.URL, up.URL)
	writeSite(t, root, "gzsite", SiteRuntimeMeta{Hosts: []string{"gz.local"}}, map[string]string{
		"index.js": script,
	})
	srv := newTestServer(t, root)
	handler := srv.Handler()
	rec := doRequest(handler, "GET", "gz.local", "/gz-off/x", map[string]string{"Accept-Encoding": "gzip"})
	if got := rec.Header().Values("Content-Encoding"); len(got) != 1 || got[0] != "gzip" {
		t.Fatalf("gz-off Content-Encoding = %#v", got)
	}
	gz, err := gzip.NewReader(rec.Body)
	if err != nil {
		t.Fatalf("gz-off gzip reader: %v", err)
	}
	plain, _ := io.ReadAll(gz)
	_ = gz.Close()
	if string(plain) != "hello-plain" {
		t.Fatalf("gz-off decoded = %q", string(plain))
	}
	recOn := doRequest(handler, "GET", "gz.local", "/gz-on/x", map[string]string{"Accept-Encoding": "gzip"})
	if got := recOn.Header().Values("Content-Encoding"); len(got) != 1 || got[0] != "gzip" {
		t.Fatalf("gz-on Content-Encoding = %#v", got)
	}
	gz2, err := gzip.NewReader(recOn.Body)
	if err != nil {
		t.Fatalf("gz-on gzip reader: %v", err)
	}
	plain2, _ := io.ReadAll(gz2)
	_ = gz2.Close()
	if string(plain2) != "hello-gz" {
		t.Fatalf("gz-on decoded once = %q (double compression?)", string(plain2))
	}
	mu.Lock()
	defer mu.Unlock()
	if seenAE["/gz-off/x"] != "" {
		t.Fatalf("gz-off forwarded Accept-Encoding %q", seenAE["/gz-off/x"])
	}
	if seenAE["/gz-on/x"] != "gzip" {
		t.Fatalf("gz-on upstream Accept-Encoding = %q", seenAE["/gz-on/x"])
	}
}

func TestProxyDirectGoProof(t *testing.T) {
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		_, _ = io.WriteString(w, "from-upstream")
	}))
	t.Cleanup(up.Close)
	t.Run("proxy bypasses JS handler and notFound", func(t *testing.T) {
		script := fmt.Sprintf(`
var hits = 0;
var nf = 0;
app.get("/api/p", function () { hits++; return { hits: hits }; });
app.get("/counters", function () { return { hits: hits, nf: nf }; });
app.notFound(function () { nf++; return { nf: nf }; });
app.proxy("/api", { upstreams: [%q] });
`, up.URL)
		rt := loadProxySite(t, script, nil, 0)
		for i := 0; i < 3; i++ {
			rec := runtimeRequest(rt, "GET", "/api/p", "", "")
			if rec.Code != 200 || rec.Body.String() != "from-upstream" {
				t.Fatalf("proxy request => %d %q", rec.Code, rec.Body.String())
			}
		}
		rec := runtimeRequest(rt, "GET", "/counters", "", "")
		got := decodeRuntimeJSON(t, rec)
		if got["hits"] != float64(0) || got["nf"] != float64(0) {
			t.Fatalf("JS executed for proxy path: %#v", got)
		}
	})
	t.Run("proxy ignores JS runtime timeout", func(t *testing.T) {
		slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			time.Sleep(150 * time.Millisecond)
			_, _ = io.WriteString(w, "slow-ok")
		}))
		t.Cleanup(slow.Close)
		script := fmt.Sprintf(`app.proxy("/api", { upstreams: [%q] });`, slow.URL)
		rt := loadProxySite(t, script, nil, 40)
		rec := runtimeRequest(rt, "GET", "/api/x", "", "")
		if rec.Code != 200 || rec.Body.String() != "slow-ok" {
			t.Fatalf("proxy under JS timeout => %d %q", rec.Code, rec.Body.String())
		}
	})
	t.Run("blocking JS does not block proxy", func(t *testing.T) {
		script := fmt.Sprintf(`
app.get("/block", function () { while (true) {} });
app.proxy("/api", { upstreams: [%q] });
`, up.URL)
		rt := loadProxySite(t, script, nil, 250)
		blockDone := make(chan *httptest.ResponseRecorder, 1)
		go func() { blockDone <- runtimeRequest(rt, "GET", "/block", "", "") }()
		time.Sleep(30 * time.Millisecond)
		start := time.Now()
		rec := runtimeRequest(rt, "GET", "/api/fast", "", "")
		elapsed := time.Since(start)
		if rec.Code != 200 || rec.Body.String() != "from-upstream" {
			t.Fatalf("proxy while JS blocking => %d %q", rec.Code, rec.Body.String())
		}
		if elapsed > 100*time.Millisecond {
			t.Fatalf("proxy waited for blocked JS: elapsed=%v", elapsed)
		}
		blockRec := <-blockDone
		if blockRec.Code != http.StatusGatewayTimeout {
			t.Fatalf("blocking JS status = %d, want 504", blockRec.Code)
		}
	})
}

func TestProxyReloadStopsOldHealthAndKeepsOldOnFailure(t *testing.T) {
	var probesA, probesB atomic.Int32
	mk := func(name string, probes *atomic.Int32) *httptest.Server {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/health" {
				probes.Add(1)
				w.WriteHeader(200)
				return
			}
			_, _ = io.WriteString(w, name)
		}))
		t.Cleanup(srv.Close)
		return srv
	}
	upA := mk("A", &probesA)
	upB := mk("B", &probesB)
	metaRaw, _ := json.Marshal(SiteRuntimeMeta{ID: "testsite", Hosts: []string{"test.local"}})
	scriptFor := func(url string) string {
		return fmt.Sprintf(`
app.proxy("/api", {
  upstreams: [%q],
  healthCheck: { enabled: true, path: "/health", intervalMs: 100, timeoutMs: 200, unhealthyAfter: 1, healthyAfter: 1, expectedStatus: [200] }
});
`, url)
	}
	dir := writeRuntimeSite(t, map[string]string{
		"index.js":  scriptFor(upA.URL),
		"site.json": string(metaRaw),
	})
	rt := loadTestRuntime(t, dir)
	waitFor(t, 2*time.Second, func() bool { return probesA.Load() > 0 })
	if body := proxyTestRequest(t, rt, "GET", "/api/x").Body.String(); body != "A" {
		t.Fatalf("initial proxy = %q", body)
	}
	writeRuntimeSiteAt(t, dir, map[string]string{"index.js": scriptFor(upB.URL)})
	if err := rt.Load(); err != nil {
		t.Fatalf("reload to B: %v", err)
	}
	if body := proxyTestRequest(t, rt, "GET", "/api/x").Body.String(); body != "B" {
		t.Fatalf("reloaded proxy = %q", body)
	}
	probesAAtReload := probesA.Load()
	waitFor(t, 2*time.Second, func() bool { return probesB.Load() > 0 })
	time.Sleep(120 * time.Millisecond)
	if got := probesA.Load(); got != probesAAtReload {
		t.Fatalf("old health check still running: probesA %d -> %d", probesAAtReload, got)
	}
	writeRuntimeSiteAt(t, dir, map[string]string{"index.js": `app.proxy("/api", { upstreams: [function(){}] });`})
	if err := rt.Load(); err == nil {
		t.Fatal("expected invalid reload to fail")
	}
	if body := proxyTestRequest(t, rt, "GET", "/api/x").Body.String(); body != "B" {
		t.Fatalf("failed reload lost old proxy: %q", body)
	}
}

func TestProxyRuntimeStopCancelsInflightRequest(t *testing.T) {
	started := make(chan struct{})
	canceled := make(chan struct{})
	slow := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		close(started)
		<-r.Context().Done()
		close(canceled)
	}))
	t.Cleanup(slow.Close)
	metaRaw, _ := json.Marshal(SiteRuntimeMeta{ID: "testsite", Hosts: []string{"test.local"}})
	script := fmt.Sprintf(`app.proxy("/api", { upstreams: [%q] });`, slow.URL)
	dir := writeRuntimeSite(t, map[string]string{
		"index.js":  script,
		"site.json": string(metaRaw),
	})
	rt := loadTestRuntime(t, dir)
	reqDone := make(chan int, 1)
	go func() {
		rec := runtimeRequest(rt, "GET", "/api/slow", "", "")
		reqDone <- rec.Code
	}()
	select {
	case <-started:
	case <-time.After(2 * time.Second):
		t.Fatal("upstream never received request")
	}
	writeRuntimeSiteAt(t, dir, map[string]string{"index.js": `app.get("/", function () { return { ok: true }; });`})
	loadDone := make(chan error, 1)
	go func() { loadDone <- rt.Load() }()
	select {
	case err := <-loadDone:
		if err != nil {
			t.Fatalf("Load: %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("Load blocked on in-flight proxy request")
	}
	select {
	case <-canceled:
	case <-time.After(2 * time.Second):
		t.Fatal("in-flight upstream request was not canceled on runtime stop")
	}
	select {
	case code := <-reqDone:
		if code != http.StatusBadGateway {
			t.Fatalf("cancelled proxy request status = %d, want 502", code)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("old proxy handler did not return")
	}
}

func TestProxyUpgradeErrorReleasesUpstream(t *testing.T) {
	upstreamClosed := make(chan struct{})
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		hj, ok := w.(http.Hijacker)
		if !ok {
			return
		}
		conn, rw, err := hj.Hijack()
		if err != nil {
			return
		}
		defer conn.Close()
		_, _ = rw.WriteString("HTTP/1.1 101 Switching Protocols\r\nUpgrade: other\r\nConnection: Upgrade\r\n\r\n")
		_ = rw.Flush()
		buf := make([]byte, 1)
		_, _ = rw.Read(buf)
		close(upstreamClosed)
	}))
	t.Cleanup(up.Close)
	rt := loadProxyScript(t, "/ws", map[string]any{"upstreams": []any{up.URL}}, "")
	req := httptest.NewRequest("GET", "http://test.local/ws/x", nil)
	req.Header.Set("Connection", "Upgrade")
	req.Header.Set("Upgrade", "websocket")
	rec := httptest.NewRecorder()
	rt.ServeHTTP(rec, req)
	if rec.Code != http.StatusBadGateway {
		t.Fatalf("mismatched upgrade status = %d, body=%q", rec.Code, rec.Body.String())
	}
	select {
	case <-upstreamClosed:
	case <-time.After(2 * time.Second):
		t.Fatal("upstream connection was not closed after 101 upgrade error")
	}
	rt.mu.RLock()
	inst := rt.active
	rt.mu.RUnlock()
	if inst == nil || len(inst.proxies) != 1 {
		t.Fatal("missing proxy runtime")
	}
	if got := inst.proxies[0].upstreams[0].inflight.Load(); got != 0 {
		t.Fatalf("upstream inflight = %d, want 0", got)
	}
}

func TestProxyGzipStreamingFlushThroughSiteServer(t *testing.T) {
	release := make(chan struct{})
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/plain")
		w.WriteHeader(200)
		_, _ = io.WriteString(w, "chunk-1")
		if fl, ok := w.(http.Flusher); ok {
			fl.Flush()
		}
		select {
		case <-release:
		case <-r.Context().Done():
			return
		}
		_, _ = io.WriteString(w, "chunk-2")
	}))
	t.Cleanup(up.Close)
	root := t.TempDir()
	writeSite(t, root, "gzstream", SiteRuntimeMeta{Hosts: []string{"gzstream.local"}}, map[string]string{
		"index.js": fmt.Sprintf(`app.proxy("/stream", { upstreams: [%q], streaming: { flushIntervalMs: 20 } });`, up.URL),
	})
	srv := newTestServer(t, root)
	live := httptest.NewServer(srv.Handler())
	t.Cleanup(live.Close)
	defer close(release)
	req, _ := http.NewRequest("GET", live.URL+"/stream/x", nil)
	req.Host = "gzstream.local"
	req.Header.Set("Accept-Encoding", "gzip")
	client := &http.Client{Transport: &http.Transport{DisableCompression: true}}
	resp, err := client.Do(req)
	if err != nil {
		t.Fatalf("GET: %v", err)
	}
	defer resp.Body.Close()
	if got := resp.Header.Get("Content-Encoding"); got != "gzip" {
		t.Fatalf("Content-Encoding = %q", got)
	}
	gz, err := gzip.NewReader(resp.Body)
	if err != nil {
		t.Fatalf("gzip reader: %v", err)
	}
	buf := make([]byte, len("chunk-1"))
	readCh := make(chan error, 1)
	go func() {
		_, err := io.ReadFull(gz, buf)
		readCh <- err
	}()
	select {
	case err := <-readCh:
		if err != nil || string(buf) != "chunk-1" {
			t.Fatalf("gzip streaming first chunk = %q err=%v", string(buf), err)
		}
	case <-time.After(time.Second):
		t.Fatal("gzip streaming response was buffered")
	}
}

func TestProxyHealthzHostReservedAndStaticPrecedence(t *testing.T) {
	var upstreamPaths []string
	var mu sync.Mutex
	up := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		upstreamPaths = append(upstreamPaths, r.URL.Path)
		mu.Unlock()
		_, _ = io.WriteString(w, "upstream")
	}))
	t.Cleanup(up.Close)
	root := t.TempDir()
	script := fmt.Sprintf(`
app.static("/", "public");
app.get("/js-route", function () { return { js: true }; });
app.proxy("/", { upstreams: [%q] });
`, up.URL)
	writeSite(t, root, "site1", SiteRuntimeMeta{Hosts: []string{"site1.local"}}, map[string]string{
		"index.js":          script,
		"public/p/file.txt": "static-file",
	})
	srv := newTestServer(t, root)
	handler := srv.Handler()
	rec := doRequest(handler, "GET", "site1.local", "/p/file.txt", nil)
	if rec.Code != 200 || rec.Body.String() != "upstream" {
		t.Fatalf("proxy should shadow static file: %d %q", rec.Code, rec.Body.String())
	}
	rec = doRequest(handler, "GET", "site1.local", "/js-route", nil)
	if rec.Code != 200 || rec.Body.String() != "upstream" {
		t.Fatalf("proxy should shadow JS route: %d %q", rec.Code, rec.Body.String())
	}
	rec = doRequest(handler, "GET", "site1.local", "/api/healthz", nil)
	if rec.Code != 200 || !strings.Contains(rec.Body.String(), `"service":"xinfu-site"`) || rec.Body.String() == "upstream" {
		t.Fatalf("healthz should be host-handled: %d %q", rec.Code, rec.Body.String())
	}
	mu.Lock()
	defer mu.Unlock()
	for _, p := range upstreamPaths {
		if p == "/api/healthz" {
			t.Fatalf("upstream received reserved healthz path: %#v", upstreamPaths)
		}
	}
}
