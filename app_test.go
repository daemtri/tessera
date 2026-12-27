package main

import (
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestHTTPSRedirect(t *testing.T) {
	cases := []struct {
		name, baseURL, method, target, proto string
		wantCode                             int
		wantLoc                              string
	}{
		{"get-http-redirect", "https://guizhouxinfu.com", "GET", "/contact?x=1", "http", 301, "https://guizhouxinfu.com/contact?x=1"},
		{"post-http-308", "https://guizhouxinfu.com", "POST", "/api/contact", "http", 308, "https://guizhouxinfu.com/api/contact"},
		{"mixed-header", "https://guizhouxinfu.com", "GET", "/services", "HTTP, https", 301, "https://guizhouxinfu.com/services"},
		{"https-no-redirect", "https://guizhouxinfu.com", "GET", "/", "https", 200, ""},
		{"healthz-exempt", "https://guizhouxinfu.com", "GET", "/api/healthz", "http", 200, ""},
		{"base-http-no-redirect", "http://guizhouxinfu.com", "GET", "/", "http", 200, ""},
		{"empty-base-no-redirect", "", "GET", "/", "http", 200, ""},
	}
	okHandler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusOK)
		_, _ = w.Write([]byte("ok"))
	})
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			a := &App{cfg: Config{BaseURL: tc.baseURL}}
			req := httptest.NewRequest(tc.method, tc.target, nil)
			if tc.proto != "" {
				req.Header.Set("X-Forwarded-Proto", tc.proto)
			}
			rec := httptest.NewRecorder()
			a.withHTTPSRedirect(okHandler).ServeHTTP(rec, req)
			if rec.Code != tc.wantCode {
				t.Fatalf("status = %d, want %d", rec.Code, tc.wantCode)
			}
			if got := rec.Header().Get("Location"); got != tc.wantLoc {
				t.Fatalf("Location = %q, want %q", got, tc.wantLoc)
			}
			if tc.wantCode == http.StatusOK && rec.Body.String() != "ok" {
				t.Fatalf("body = %q, want ok", rec.Body.String())
			}
		})
	}
}
