package main

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

const (
	dnspodEndpoint = "https://dnspod.tencentcloudapi.com"
	dnspodVersion  = "2021-03-23"
	dnspodService  = "dnspod"
)

type dnspodClient struct {
	secretID   string
	secretKey  string
	endpoint   string
	httpClient *http.Client
	now        func() time.Time
}

func newDNSPodClient(secretID, secretKey string) *dnspodClient {
	return &dnspodClient{
		secretID:   strings.TrimSpace(secretID),
		secretKey:  strings.TrimSpace(secretKey),
		endpoint:   dnspodEndpoint,
		httpClient: &http.Client{Timeout: 30 * time.Second},
		now:        time.Now,
	}
}

type dnspodProvider struct {
	client *dnspodClient
	ttl    int64
}

func newDNSPodProvider(secretID, secretKey string) *dnspodProvider {
	return &dnspodProvider{client: newDNSPodClient(secretID, secretKey), ttl: 600}
}

func (p *dnspodProvider) AddTXTRecord(ctx context.Context, zone, rr, value string) (string, error) {
	ttl := p.ttl
	if ttl == 0 {
		ttl = 600
	}
	return p.client.createRecord(ctx, zone, rr, value, ttl)
}

func (p *dnspodProvider) DeleteRecord(ctx context.Context, zone, recordID string) error {
	return p.client.deleteRecord(ctx, zone, recordID)
}

func (p *dnspodProvider) AuthoritativeServers(ctx context.Context, zone string) ([]string, error) {
	return p.client.effectiveDNS(ctx, zone)
}

func hmacSHA256(key, data []byte) []byte {
	h := hmac.New(sha256.New, key)
	_, _ = h.Write(data)
	return h.Sum(nil)
}

func dnspodAuthorization(secretID, secretKey, host, uriPath, action, timestamp string, payload []byte) string {
	ts, err := strconv.ParseInt(timestamp, 10, 64)
	if err != nil {
		ts = time.Now().Unix()
	}
	day := time.Unix(ts, 0).UTC().Format("2006-01-02")
	bodyHash := sha256.Sum256(payload)
	canonicalHeaders := "content-type:application/json; charset=utf-8\nhost:" + host + "\nx-tc-action:" + strings.ToLower(action) + "\n"
	signedHeaders := "content-type;host;x-tc-action"
	canonicalRequest := "POST\n" + uriPath + "\n\n" + canonicalHeaders + "\n" + signedHeaders + "\n" + hex.EncodeToString(bodyHash[:])
	crHash := sha256.Sum256([]byte(canonicalRequest))
	scope := day + "/" + dnspodService + "/tc3_request"
	stringToSign := "TC3-HMAC-SHA256\n" + timestamp + "\n" + scope + "\n" + hex.EncodeToString(crHash[:])
	secretDate := hmacSHA256([]byte("TC3"+secretKey), []byte(day))
	secretService := hmacSHA256(secretDate, []byte(dnspodService))
	secretSigning := hmacSHA256(secretService, []byte("tc3_request"))
	signature := hex.EncodeToString(hmacSHA256(secretSigning, []byte(stringToSign)))
	return fmt.Sprintf("TC3-HMAC-SHA256 Credential=%s/%s, SignedHeaders=%s, Signature=%s", secretID, scope, signedHeaders, signature)
}

func (c *dnspodClient) call(ctx context.Context, action string, payload any) (map[string]any, error) {
	body, err := json.Marshal(payload)
	if err != nil {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 请求体编码失败: %w", action, err)
	}
	timestamp := strconv.FormatInt(c.now().Unix(), 10)
	parsed, err := url.Parse(c.endpoint)
	if err != nil || parsed.Host == "" {
		return nil, fmt.Errorf("腾讯云 DNSPod endpoint %q 无效", c.endpoint)
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, strings.TrimRight(c.endpoint, "/")+"/", bytes.NewReader(body))
	if err != nil {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 请求构造失败: %w", action, err)
	}
	uriPath := parsed.EscapedPath()
	if uriPath == "" {
		uriPath = "/"
	} else {
		uriPath = strings.TrimRight(uriPath, "/") + "/"
	}
	req.Header.Set("Content-Type", "application/json; charset=utf-8")
	req.Header.Set("X-TC-Action", action)
	req.Header.Set("X-TC-Version", dnspodVersion)
	req.Header.Set("X-TC-Timestamp", timestamp)
	req.Header.Set("Authorization", dnspodAuthorization(c.secretID, c.secretKey, parsed.Host, uriPath, action, timestamp, body))
	req.Host = parsed.Host

	resp, err := c.httpClient.Do(req)
	if err != nil {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 请求失败: %w", action, err)
	}
	defer resp.Body.Close()
	raw, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 读取响应失败: %w", action, err)
	}
	trimmed := strings.TrimSpace(string(raw))
	if trimmed == "" {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 返回空响应（HTTP %d）", action, resp.StatusCode)
	}
	dec := json.NewDecoder(strings.NewReader(trimmed))
	dec.UseNumber()
	var result map[string]any
	if err := dec.Decode(&result); err != nil {
		if resp.StatusCode >= 400 {
			return nil, fmt.Errorf("腾讯云 DNSPod %s 请求失败（HTTP %d）: %s", action, resp.StatusCode, truncateText(trimmed, 200))
		}
		return nil, fmt.Errorf("腾讯云 DNSPod %s 响应解析失败（HTTP %d）: %w", action, resp.StatusCode, err)
	}
	inner, ok := result["Response"].(map[string]any)
	if !ok {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 响应缺少 Response", action)
	}
	if errObj, ok := inner["Error"].(map[string]any); ok {
		code := anyToString(errObj["Code"])
		msg := anyToString(errObj["Message"])
		reqID := anyToString(inner["RequestId"])
		return nil, fmt.Errorf("腾讯云 DNSPod %s 调用失败（Code=%s, RequestId=%s）: %s", action, code, reqID, msg)
	}
	if resp.StatusCode >= 400 {
		return nil, fmt.Errorf("腾讯云 DNSPod %s 请求失败（HTTP %d）", action, resp.StatusCode)
	}
	return inner, nil
}

func (c *dnspodClient) createRecord(ctx context.Context, zone, rr, value string, ttl int64) (string, error) {
	res, err := c.call(ctx, "CreateRecord", map[string]any{
		"Domain":     zone,
		"SubDomain":  rr,
		"RecordType": "TXT",
		"RecordLine": "默认",
		"Value":      value,
		"TTL":        ttl,
	})
	if err != nil {
		return "", err
	}
	recordID := anyToString(res["RecordId"])
	if recordID == "" {
		return "", fmt.Errorf("腾讯云 DNSPod CreateRecord 响应缺少 RecordId")
	}
	return recordID, nil
}

func (c *dnspodClient) deleteRecord(ctx context.Context, zone, recordID string) error {
	id, err := strconv.ParseUint(strings.TrimSpace(recordID), 10, 64)
	if err != nil || id == 0 {
		return fmt.Errorf("无效的 DNSPod 记录 ID %q", recordID)
	}
	_, err = c.call(ctx, "DeleteRecord", map[string]any{
		"Domain":   zone,
		"RecordId": id,
	})
	return err
}

func (c *dnspodClient) effectiveDNS(ctx context.Context, zone string) ([]string, error) {
	res, err := c.call(ctx, "DescribeDomainList", map[string]any{
		"Type":    "ALL",
		"Keyword": zone,
		"Limit":   100,
		"Offset":  0,
	})
	if err != nil {
		return nil, err
	}
	rawList, ok := res["DomainList"].([]any)
	if !ok {
		return nil, fmt.Errorf("腾讯云 DNSPod DescribeDomainList 响应缺少 DomainList")
	}
	want := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(zone)), ".")
	for _, item := range rawList {
		entry, ok := item.(map[string]any)
		if !ok {
			continue
		}
		name := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(anyToString(entry["Name"]))), ".")
		if name != want {
			continue
		}
		rawDNS, ok := entry["EffectiveDNS"].([]any)
		if !ok || len(rawDNS) == 0 {
			return nil, fmt.Errorf("腾讯云 DNSPod 域名 %q 缺少 EffectiveDNS", zone)
		}
		servers := make([]string, 0, len(rawDNS))
		for _, raw := range rawDNS {
			server := strings.TrimSuffix(strings.TrimSpace(anyToString(raw)), ".")
			if server != "" {
				servers = append(servers, server)
			}
		}
		if len(servers) == 0 {
			return nil, fmt.Errorf("腾讯云 DNSPod 域名 %q 缺少 EffectiveDNS", zone)
		}
		return servers, nil
	}
	return nil, fmt.Errorf("腾讯云 DNSPod 未找到域名 %q", zone)
}
