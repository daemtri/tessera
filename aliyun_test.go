package main

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

type capturedRequest struct {
	method      string
	contentType string
	form        url.Values
}

func newCaptureServer(t *testing.T, status int, body string) (*httptest.Server, *capturedRequest) {
	t.Helper()
	cap := &capturedRequest{}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		raw, _ := io.ReadAll(r.Body)
		cap.method = r.Method
		cap.contentType = r.Header.Get("Content-Type")
		cap.form, _ = url.ParseQuery(string(raw))
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(status)
		_, _ = io.WriteString(w, body)
	}))
	t.Cleanup(srv.Close)
	return srv, cap
}

func newTestAliyunClient(url string) *AliyunClient {
	c := NewAliyunClient("test-ak", "test-sk", "cn-hangzhou")
	c.endpoints = aliyunEndpoints{alidns: url, cas: url, alb: url}
	c.now = func() time.Time { return time.Date(2026, 12, 27, 9, 0, 0, 0, time.UTC) }
	c.nonce = func() string { return "test-nonce" }
	return c
}

func TestNewAliyunClientEndpoints(t *testing.T) {
	c := NewAliyunClient("ak", "sk", "cn-hangzhou")
	if c.endpoints.alidns != "https://alidns.aliyuncs.com" {
		t.Fatalf("alidns endpoint = %q", c.endpoints.alidns)
	}
	if c.endpoints.cas != "https://cas.aliyuncs.com" {
		t.Fatalf("cas endpoint = %q", c.endpoints.cas)
	}
	if c.endpoints.alb != "https://alb.cn-hangzhou.aliyuncs.com" {
		t.Fatalf("alb endpoint = %q", c.endpoints.alb)
	}
}

func TestRPCSignatureVector(t *testing.T) {
	params := map[string]string{
		"AccessKeyId": "testid", "Action": "DescribeRegions", "Format": "XML",
		"SignatureMethod": "HMAC-SHA1", "SignatureNonce": "3ee8c1b8-83d3-44af-a94f-4e0ad82fd6cf",
		"SignatureVersion": "1.0", "Timestamp": "2016-02-23T12:46:24Z", "Version": "2014-05-26",
	}
	if got := signRPC("GET", "testsecret", params); got != "OLeaidS1JvxuMvnyHOwuJ+uX5qY=" {
		t.Fatalf("signature = %q", got)
	}
}

func TestCallRPCErrorJSON(t *testing.T) {
	srv, _ := newCaptureServer(t, http.StatusBadRequest, `{"Code":"InsufficientQuota","Message":"额度不足。","RequestId":"req-1"}`)
	c := newTestAliyunClient(srv.URL)
	_, err := c.callRPC(context.Background(), srv.URL, "2015-01-09", "DescribeDomainInfo", map[string]string{"DomainName": "guizhouxinfu.com"})
	if err == nil {
		t.Fatal("expected error")
	}
	for _, want := range []string{"InsufficientQuota", "额度不足", "req-1", "DescribeDomainInfo"} {
		if !strings.Contains(err.Error(), want) {
			t.Fatalf("error %q does not contain %q", err.Error(), want)
		}
	}
}

func TestCallRPCNonJSONError(t *testing.T) {
	srv, _ := newCaptureServer(t, http.StatusBadGateway, `<html>bad gateway</html>`)
	c := newTestAliyunClient(srv.URL)
	_, err := c.callRPC(context.Background(), srv.URL, "2015-01-09", "DescribeDomainInfo", nil)
	if err == nil {
		t.Fatal("expected error for non-JSON 502 body")
	}
	if !strings.Contains(err.Error(), "DescribeDomainInfo") {
		t.Fatalf("error %q missing action", err.Error())
	}
}

func TestCallRPCEmptyBody(t *testing.T) {
	srv, _ := newCaptureServer(t, http.StatusOK, ``)
	c := newTestAliyunClient(srv.URL)
	if _, err := c.callRPC(context.Background(), srv.URL, "2015-01-09", "DeleteDomainRecord", map[string]string{"RecordId": "1"}); err == nil {
		t.Fatal("expected error for empty response body")
	}
}

func TestAddDomainRecord(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"RequestId":"r1","RecordId":"123"}`)
	c := newTestAliyunClient(srv.URL)
	got, err := c.AddDomainRecord(context.Background(), "guizhouxinfu.com", "_acme-challenge", "TXT", "token-value", 600)
	if err != nil {
		t.Fatalf("AddDomainRecord: %v", err)
	}
	if got != "123" {
		t.Fatalf("record id = %q", got)
	}
	if cap.method != http.MethodPost {
		t.Fatalf("method = %q", cap.method)
	}
	if !strings.HasPrefix(cap.contentType, "application/x-www-form-urlencoded") {
		t.Fatalf("content-type = %q", cap.contentType)
	}
	want := map[string]string{
		"Action": "AddDomainRecord", "Version": "2015-01-09",
		"DomainName": "guizhouxinfu.com", "RR": "_acme-challenge",
		"Type": "TXT", "Value": "token-value", "TTL": "600",
		"AccessKeyId": "test-ak", "SignatureNonce": "test-nonce",
		"Timestamp": "2026-12-27T09:00:00Z", "SignatureMethod": "HMAC-SHA1", "SignatureVersion": "1.0", "Format": "JSON",
	}
	for k, v := range want {
		if cap.form.Get(k) != v {
			t.Fatalf("form[%s] = %q, want %q", k, cap.form.Get(k), v)
		}
	}
	if cap.form.Get("Signature") == "" {
		t.Fatal("missing Signature")
	}
}

func TestDescribeDomainInfo(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"RequestId":"r1","DnsServers":{"DnsServer":["dns21.hichina.com","dns22.hichina.com"]}}`)
	c := newTestAliyunClient(srv.URL)
	servers, err := c.DescribeDomainInfo(context.Background(), "guizhouxinfu.com")
	if err != nil {
		t.Fatalf("DescribeDomainInfo: %v", err)
	}
	if len(servers) != 2 || servers[0] != "dns21.hichina.com" || servers[1] != "dns22.hichina.com" {
		t.Fatalf("servers = %#v", servers)
	}
	if cap.form.Get("Action") != "DescribeDomainInfo" || cap.form.Get("DomainName") != "guizhouxinfu.com" {
		t.Fatalf("form = %v", cap.form)
	}
}

func TestUploadUserCertificate(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"CertId":98765,"RequestId":"r1"}`)
	c := newTestAliyunClient(srv.URL)
	got, err := c.UploadUserCertificate(context.Background(), "guizhouxinfu.com-20261227", "CERT-PEM", "KEY-PEM")
	if err != nil {
		t.Fatalf("UploadUserCertificate: %v", err)
	}
	if got != "98765-cn-hangzhou" {
		t.Fatalf("cert identifier = %q", got)
	}
	for k, v := range map[string]string{
		"Action": "UploadUserCertificate", "Version": "2020-04-07",
		"Name": "guizhouxinfu.com-20261227", "Cert": "CERT-PEM", "Key": "KEY-PEM",
	} {
		if cap.form.Get(k) != v {
			t.Fatalf("form[%s] = %q, want %q", k, cap.form.Get(k), v)
		}
	}
}

func TestListListenerCertificates(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"Certificates":[{"CertificateId":"111-cn-hangzhou","IsDefault":false,"Status":"Associating"},{"CertificateId":"222-cn-hangzhou","IsDefault":true,"Status":"Associated"}]}`)
	c := newTestAliyunClient(srv.URL)
	got, err := c.ListListenerCertificates(context.Background(), "lsn-test")
	if err != nil {
		t.Fatalf("ListListenerCertificates: %v", err)
	}
	if len(got) != 2 {
		t.Fatalf("len = %d, want 2", len(got))
	}
	if got[0].CertificateID != "111-cn-hangzhou" || got[0].IsDefault || got[0].Status != "Associating" {
		t.Fatalf("cert[0] = %#v", got[0])
	}
	if got[1].CertificateID != "222-cn-hangzhou" || !got[1].IsDefault || got[1].Status != "Associated" {
		t.Fatalf("cert[1] = %#v", got[1])
	}
	if cap.form.Get("Action") != "ListListenerCertificates" || cap.form.Get("ListenerId") != "lsn-test" || cap.form.Get("Version") != "2020-06-16" {
		t.Fatalf("form = %v", cap.form)
	}
}

func TestListListenerCertificatesPagination(t *testing.T) {
	var calls atomic.Int32
	var tokens []string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		raw, _ := io.ReadAll(r.Body)
		form, _ := url.ParseQuery(string(raw))
		calls.Add(1)
		tokens = append(tokens, form.Get("NextToken"))
		w.Header().Set("Content-Type", "application/json")
		if form.Get("NextToken") == "" {
			_, _ = io.WriteString(w, `{"Certificates":[{"CertificateId":"111-cn-hangzhou","IsDefault":true,"Status":"Associated"}],"NextToken":"page-2","RequestId":"r1"}`)
			return
		}
		_, _ = io.WriteString(w, `{"Certificates":[{"CertificateId":"222-cn-hangzhou","IsDefault":false,"Status":"Associating"}],"RequestId":"r2"}`)
	}))
	defer srv.Close()
	c := newTestAliyunClient(srv.URL)
	got, err := c.ListListenerCertificates(context.Background(), "lsn-test")
	if err != nil {
		t.Fatalf("ListListenerCertificates: %v", err)
	}
	if calls.Load() != 2 {
		t.Fatalf("calls = %d, want 2", calls.Load())
	}
	if len(got) != 2 || got[0].CertificateID != "111-cn-hangzhou" || got[1].CertificateID != "222-cn-hangzhou" || got[1].Status != "Associating" {
		t.Fatalf("got = %#v", got)
	}
	if len(tokens) != 2 || tokens[0] != "" || tokens[1] != "page-2" {
		t.Fatalf("NextToken sequence = %#v", tokens)
	}
}

func TestListListenerCertificatesEmptyAndMalformed(t *testing.T) {
	srv, _ := newCaptureServer(t, http.StatusOK, `{"Certificates":[]}`)
	c := newTestAliyunClient(srv.URL)
	got, err := c.ListListenerCertificates(context.Background(), "lsn-test")
	if err != nil || len(got) != 0 {
		t.Fatalf("empty list = %#v, %v; want empty slice, nil", got, err)
	}

	srv2, _ := newCaptureServer(t, http.StatusOK, `{"RequestId":"r"}`)
	c2 := newTestAliyunClient(srv2.URL)
	if _, err := c2.ListListenerCertificates(context.Background(), "lsn-test"); err == nil {
		t.Fatal("expected error when Certificates field is missing")
	}
}

func TestAssociateAdditionalCertificates(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"RequestId":"r1","JobId":"job-1"}`)
	c := newTestAliyunClient(srv.URL)
	if err := c.AssociateAdditionalCertificatesWithListener(context.Background(), "lsn-test", []string{"111-cn-hangzhou", "222-cn-hangzhou"}); err != nil {
		t.Fatalf("AssociateAdditionalCertificatesWithListener: %v", err)
	}
	for k, v := range map[string]string{
		"Action": "AssociateAdditionalCertificatesWithListener", "Version": "2020-06-16",
		"ListenerId": "lsn-test", "Certificates.1.CertificateId": "111-cn-hangzhou", "Certificates.2.CertificateId": "222-cn-hangzhou",
	} {
		if cap.form.Get(k) != v {
			t.Fatalf("form[%s] = %q, want %q", k, cap.form.Get(k), v)
		}
	}
}

func TestDissociateAdditionalCertificates(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"RequestId":"r1","JobId":"job-1"}`)
	c := newTestAliyunClient(srv.URL)
	if err := c.DissociateAdditionalCertificatesFromListener(context.Background(), "lsn-test", []string{"111-cn-hangzhou"}); err != nil {
		t.Fatalf("DissociateAdditionalCertificatesFromListener: %v", err)
	}
	for k, v := range map[string]string{
		"Action": "DissociateAdditionalCertificatesFromListener", "Version": "2020-06-16",
		"ListenerId": "lsn-test", "Certificates.1.CertificateId": "111-cn-hangzhou",
	} {
		if cap.form.Get(k) != v {
			t.Fatalf("form[%s] = %q, want %q", k, cap.form.Get(k), v)
		}
	}
}

func TestAdditionalCertificatesEmptyNoRequest(t *testing.T) {
	var calls atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, `{"RequestId":"r1"}`)
	}))
	defer srv.Close()
	c := newTestAliyunClient(srv.URL)
	if err := c.AssociateAdditionalCertificatesWithListener(context.Background(), "lsn-test", nil); err != nil {
		t.Fatalf("associate empty: %v", err)
	}
	if err := c.DissociateAdditionalCertificatesFromListener(context.Background(), "lsn-test", []string{}); err != nil {
		t.Fatalf("dissociate empty: %v", err)
	}
	if calls.Load() != 0 {
		t.Fatalf("requests = %d, want 0", calls.Load())
	}
}

func TestUpdateListenerAttribute(t *testing.T) {
	srv, cap := newCaptureServer(t, http.StatusOK, `{"RequestId":"r1","JobId":"job-1"}`)
	c := newTestAliyunClient(srv.URL)
	if err := c.UpdateListenerAttribute(context.Background(), "lsn-test", "222-cn-hangzhou"); err != nil {
		t.Fatalf("UpdateListenerAttribute: %v", err)
	}
	for k, v := range map[string]string{
		"Action": "UpdateListenerAttribute", "Version": "2020-06-16",
		"ListenerId": "lsn-test", "Certificates.1.CertificateId": "222-cn-hangzhou",
	} {
		if cap.form.Get(k) != v {
			t.Fatalf("form[%s] = %q, want %q", k, cap.form.Get(k), v)
		}
	}
}
