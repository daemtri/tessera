package main

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

func testDNSPodClient(t *testing.T, endpoint string) *dnspodClient {
	t.Helper()
	c := newDNSPodClient("AKIDTEST", "SECRET-KEY-DO-NOT-LEAK")
	c.endpoint = endpoint
	c.now = func() time.Time { return time.Date(2026, 12, 28, 10, 0, 0, 0, time.UTC) }
	return c
}

func verifyDNSPodTC3(t *testing.T, r *http.Request, body []byte, action, secretID, secretKey string) {
	t.Helper()
	if r.Method != http.MethodPost || r.URL.Path != "/" {
		t.Fatalf("request = %s %s, want POST /", r.Method, r.URL.Path)
	}
	if got := r.Header.Get("X-TC-Action"); got != action {
		t.Fatalf("X-TC-Action = %q, want %q", got, action)
	}
	if got := r.Header.Get("X-TC-Version"); got != dnspodVersion {
		t.Fatalf("X-TC-Version = %q, want %q", got, dnspodVersion)
	}
	contentType := r.Header.Get("Content-Type")
	if !strings.HasPrefix(contentType, "application/json") {
		t.Fatalf("Content-Type = %q", contentType)
	}
	timestamp := r.Header.Get("X-TC-Timestamp")
	if timestamp == "" {
		t.Fatal("missing X-TC-Timestamp")
	}
	ts, err := time.ParseDuration(timestamp + "s")
	if err != nil {
		t.Fatalf("bad X-TC-Timestamp %q", timestamp)
	}
	when := time.Unix(int64(ts/time.Second), 0).UTC()
	day := when.Format("2006-01-02")
	bodyHash := sha256.Sum256(body)
	canonicalHeaders := "content-type:" + contentType + "\nhost:" + r.Host + "\nx-tc-action:" + strings.ToLower(action) + "\n"
	signedHeaders := "content-type;host;x-tc-action"
	canonicalRequest := "POST\n/\n\n" + canonicalHeaders + "\n" + signedHeaders + "\n" + hex.EncodeToString(bodyHash[:])
	crHash := sha256.Sum256([]byte(canonicalRequest))
	scope := day + "/dnspod/tc3_request"
	stringToSign := "TC3-HMAC-SHA256\n" + timestamp + "\n" + scope + "\n" + hex.EncodeToString(crHash[:])
	mac := func(key, data []byte) []byte {
		h := hmac.New(sha256.New, key)
		_, _ = h.Write(data)
		return h.Sum(nil)
	}
	secretDate := mac([]byte("TC3"+secretKey), []byte(day))
	secretService := mac(secretDate, []byte("dnspod"))
	secretSigning := mac(secretService, []byte("tc3_request"))
	signature := hex.EncodeToString(mac(secretSigning, []byte(stringToSign)))
	wantAuth := fmt.Sprintf("TC3-HMAC-SHA256 Credential=%s/%s, SignedHeaders=%s, Signature=%s", secretID, scope, signedHeaders, signature)
	if got := r.Header.Get("Authorization"); got != wantAuth {
		t.Fatalf("Authorization = %q, want %q", got, wantAuth)
	}
}

func TestDNSPodCreateRecord(t *testing.T) {
	var called bool
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		called = true
		body, _ := io.ReadAll(r.Body)
		verifyDNSPodTC3(t, r, body, "CreateRecord", "AKIDTEST", "SECRET-KEY-DO-NOT-LEAK")
		var payload map[string]any
		if err := json.Unmarshal(body, &payload); err != nil {
			t.Fatalf("decode body: %v", err)
		}
		if payload["Domain"] != "example.com" || payload["SubDomain"] != "_acme-challenge" ||
			payload["RecordType"] != "TXT" || payload["RecordLine"] != "默认" ||
			payload["Value"] != "challenge-token" || fmt.Sprint(payload["TTL"]) != "600" {
			t.Fatalf("payload = %#v", payload)
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"Response":{"RecordId":123456789,"RequestId":"req-1"}}`)
	}))
	defer srv.Close()
	c := testDNSPodClient(t, srv.URL)
	id, err := c.createRecord(context.Background(), "example.com", "_acme-challenge", "challenge-token", 600)
	if err != nil {
		t.Fatalf("createRecord: %v", err)
	}
	if id != "123456789" || !called {
		t.Fatalf("id=%q called=%v", id, called)
	}
}

func TestDNSPodDeleteRecord(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		verifyDNSPodTC3(t, r, body, "DeleteRecord", "AKIDTEST", "SECRET-KEY-DO-NOT-LEAK")
		var payload map[string]any
		dec := json.NewDecoder(strings.NewReader(string(body)))
		dec.UseNumber()
		if err := dec.Decode(&payload); err != nil {
			t.Fatalf("decode body: %v", err)
		}
		if payload["Domain"] != "example.com" || fmt.Sprint(payload["RecordId"]) != "123456789" {
			t.Fatalf("payload = %#v", payload)
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"Response":{"RequestId":"req-2"}}`)
	}))
	defer srv.Close()
	c := testDNSPodClient(t, srv.URL)
	if err := c.deleteRecord(context.Background(), "example.com", "123456789"); err != nil {
		t.Fatalf("deleteRecord: %v", err)
	}
	if err := c.deleteRecord(context.Background(), "example.com", "not-a-number"); err == nil {
		t.Fatal("expected error for invalid record id")
	}
}

func TestDNSPodAuthoritativeServers(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		verifyDNSPodTC3(t, r, body, "DescribeDomainList", "AKIDTEST", "SECRET-KEY-DO-NOT-LEAK")
		var payload map[string]any
		if err := json.Unmarshal(body, &payload); err != nil {
			t.Fatalf("decode body: %v", err)
		}
		if payload["Type"] != "ALL" || payload["Keyword"] != "example.com" || fmt.Sprint(payload["Limit"]) != "100" || fmt.Sprint(payload["Offset"]) != "0" {
			t.Fatalf("payload = %#v", payload)
		}
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"Response":{"DomainList":[{"Name":"other-example.com","EffectiveDNS":["wrong.example"]},{"Name":"example.com","EffectiveDNS":["ns1.dnspod.net","ns2.dnspod.net"]}],"RequestId":"req-3"}}`)
	}))
	defer srv.Close()
	c := testDNSPodClient(t, srv.URL)
	servers, err := c.effectiveDNS(context.Background(), "example.com")
	if err != nil {
		t.Fatalf("effectiveDNS: %v", err)
	}
	if len(servers) != 2 || servers[0] != "ns1.dnspod.net" || servers[1] != "ns2.dnspod.net" {
		t.Fatalf("servers = %#v", servers)
	}

	missing := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"Response":{"DomainList":[{"Name":"other.com","EffectiveDNS":["ns1.example"]}],"RequestId":"req-4"}}`)
	}))
	defer missing.Close()
	c2 := testDNSPodClient(t, missing.URL)
	if _, err := c2.effectiveDNS(context.Background(), "example.com"); err == nil {
		t.Fatal("expected error when zone is absent from DomainList")
	}
}

func TestDNSPodAPIErrorDoesNotLeakSecret(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusOK)
		_, _ = io.WriteString(w, `{"Response":{"Error":{"Code":"AuthFailure","Message":"bad signature"},"RequestId":"req-err"}}`)
	}))
	defer srv.Close()
	c := testDNSPodClient(t, srv.URL)
	_, err := c.createRecord(context.Background(), "example.com", "_acme-challenge", "v", 600)
	if err == nil {
		t.Fatal("expected API error")
	}
	msg := err.Error()
	for _, want := range []string{"CreateRecord", "AuthFailure", "req-err"} {
		if !strings.Contains(msg, want) {
			t.Fatalf("error %q missing %q", msg, want)
		}
	}
	if strings.Contains(msg, "SECRET-KEY-DO-NOT-LEAK") || strings.Contains(msg, "AKIDTEST") {
		t.Fatalf("error leaked credentials: %s", msg)
	}
}

func TestDNSProviderResolver(t *testing.T) {
	env := map[string]string{}
	resolver := newDNSProviderResolver(func(key string) string { return env[key] })
	aliyunTarget := SSLCertTarget{DNS: mustTestDNS(t, "aliyun")}
	dnspodTarget := SSLCertTarget{DNS: mustTestDNS(t, "dnspod")}
	if _, err := resolver(aliyunTarget); err == nil || !strings.Contains(err.Error(), "ALIBABA_CLOUD_ACCESS_KEY_ID") {
		t.Fatalf("missing aliyun creds error = %v", err)
	}
	if _, err := resolver(dnspodTarget); err == nil || !strings.Contains(err.Error(), "TENCENTCLOUD_SECRET_ID") {
		t.Fatalf("missing dnspod creds error = %v", err)
	}
	if _, err := resolver(SSLCertTarget{DNS: SSLCertDNS{Type: "unknown"}}); err == nil {
		t.Fatal("expected unknown provider error")
	}
	env["ALIBABA_CLOUD_ACCESS_KEY_ID"] = "id"
	env["ALIBABA_CLOUD_ACCESS_KEY_SECRET"] = "secret"
	if _, err := resolver(aliyunTarget); err != nil {
		t.Fatalf("aliyun resolver: %v", err)
	}
	env["TENCENTCLOUD_SECRET_ID"] = "id"
	env["TENCENTCLOUD_SECRET_KEY"] = "secret"
	if _, err := resolver(dnspodTarget); err != nil {
		t.Fatalf("dnspod resolver: %v", err)
	}
}
