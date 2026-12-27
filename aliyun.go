package main

import (
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha1"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"net/http"
	"net/url"
	"sort"
	"strconv"
	"strings"
	"time"
)

const (
	alidnsEndpoint   = "https://alidns.aliyuncs.com"
	alidnsVersion    = "2015-01-09"
	casEndpoint      = "https://cas.aliyuncs.com"
	casVersion       = "2020-04-07"
	albVersion       = "2020-06-16"
	certIDSiteSuffix = "cn-hangzhou"
)

type aliyunEndpoints struct {
	alidns string
	cas    string
	alb    string
}

// AliyunClient calls the small set of Alibaba Cloud RPC APIs needed for
// automatic SSL: Alidns, CAS and ALB.
type AliyunClient struct {
	accessKeyID     string
	accessKeySecret string
	region          string
	httpClient      *http.Client
	endpoints       aliyunEndpoints
	now             func() time.Time
	nonce           func() string
}

func NewAliyunClient(accessKeyID, accessKeySecret, region string) *AliyunClient {
	region = strings.TrimSpace(region)
	if region == "" {
		region = "cn-hangzhou"
	}
	return &AliyunClient{
		accessKeyID:     strings.TrimSpace(accessKeyID),
		accessKeySecret: strings.TrimSpace(accessKeySecret),
		region:          region,
		httpClient:      &http.Client{Timeout: 30 * time.Second},
		endpoints: aliyunEndpoints{
			alidns: alidnsEndpoint,
			cas:    casEndpoint,
			alb:    "https://alb." + region + ".aliyuncs.com",
		},
		now:   time.Now,
		nonce: randomNonce,
	}
}

func randomNonce() string {
	b := make([]byte, 16)
	if _, err := rand.Read(b); err != nil {
		return strconv.FormatInt(time.Now().UnixNano(), 10)
	}
	return hex.EncodeToString(b)
}

func percentEncode(s string) string {
	e := url.QueryEscape(s)
	e = strings.ReplaceAll(e, "+", "%20")
	e = strings.ReplaceAll(e, "*", "%2A")
	e = strings.ReplaceAll(e, "%7E", "~")
	return e
}

// signRPC computes the Alibaba Cloud RPC signature v1 (HMAC-SHA1).
func signRPC(method, accessKeySecret string, params map[string]string) string {
	keys := make([]string, 0, len(params))
	for k := range params {
		if k != "Signature" {
			keys = append(keys, k)
		}
	}
	sort.Strings(keys)
	parts := make([]string, 0, len(keys))
	for _, k := range keys {
		parts = append(parts, percentEncode(k)+"="+percentEncode(params[k]))
	}
	canonical := strings.Join(parts, "&")
	stringToSign := method + "&" + percentEncode("/") + "&" + percentEncode(canonical)
	mac := hmac.New(sha1.New, []byte(accessKeySecret+"&"))
	_, _ = mac.Write([]byte(stringToSign))
	return base64.StdEncoding.EncodeToString(mac.Sum(nil))
}

func (c *AliyunClient) callRPC(ctx context.Context, endpoint, version, action string, params map[string]string) (map[string]any, error) {
	all := make(map[string]string, len(params)+10)
	for k, v := range params {
		all[k] = v
	}
	all["Action"] = action
	all["Version"] = version
	all["Format"] = "JSON"
	all["AccessKeyId"] = c.accessKeyID
	all["SignatureMethod"] = "HMAC-SHA1"
	all["SignatureVersion"] = "1.0"
	all["SignatureNonce"] = c.nonce()
	all["Timestamp"] = c.now().UTC().Format("2006-01-02T15:04:05Z")
	all["Signature"] = signRPC(http.MethodPost, c.accessKeySecret, all)

	form := url.Values{}
	for k, v := range all {
		form.Set(k, v)
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, strings.TrimRight(endpoint, "/")+"/", strings.NewReader(form.Encode()))
	if err != nil {
		return nil, fmt.Errorf("阿里云 %s 请求构造失败: %w", action, err)
	}
	req.Header.Set("Content-Type", "application/x-www-form-urlencoded")
	req.Header.Set("Accept", "application/json")

	resp, err := c.httpClient.Do(req)
	if err != nil {
		return nil, fmt.Errorf("阿里云 %s 请求失败: %w", action, err)
	}
	defer resp.Body.Close()

	body, err := io.ReadAll(io.LimitReader(resp.Body, 1<<20))
	if err != nil {
		return nil, fmt.Errorf("阿里云 %s 读取响应失败: %w", action, err)
	}
	trimmed := strings.TrimSpace(string(body))
	if trimmed == "" {
		return nil, fmt.Errorf("阿里云 %s 返回空响应（HTTP %d）", action, resp.StatusCode)
	}
	var result map[string]any
	if err := json.Unmarshal([]byte(trimmed), &result); err != nil {
		if resp.StatusCode >= 400 {
			return nil, fmt.Errorf("阿里云 %s 请求失败（HTTP %d）: %s", action, resp.StatusCode, truncateText(trimmed, 200))
		}
		return nil, fmt.Errorf("阿里云 %s 响应解析失败（HTTP %d）: %w; body=%s", action, resp.StatusCode, err, truncateText(trimmed, 200))
	}
	code := anyToString(result["Code"])
	if resp.StatusCode >= 400 || code != "" {
		reqID := anyToString(result["RequestId"])
		if reqID == "" {
			reqID = anyToString(result["requestId"])
		}
		return nil, fmt.Errorf("阿里云 %s 调用失败（HTTP %d, Code=%s, RequestId=%s）: %s",
			action, resp.StatusCode, code, reqID, anyToString(result["Message"]))
	}
	return result, nil
}

func truncateText(s string, max int) string {
	if len(s) <= max {
		return s
	}
	return s[:max] + "..."
}

func anyToString(v any) string {
	switch x := v.(type) {
	case string:
		return x
	case json.Number:
		return x.String()
	case float64:
		if x == math.Trunc(x) {
			return strconv.FormatInt(int64(x), 10)
		}
		return strconv.FormatFloat(x, 'f', -1, 64)
	case int:
		return strconv.Itoa(x)
	case int64:
		return strconv.FormatInt(x, 10)
	case bool:
		return strconv.FormatBool(x)
	case nil:
		return ""
	default:
		return fmt.Sprintf("%v", x)
	}
}

func (c *AliyunClient) AddDomainRecord(ctx context.Context, domain, rr, recordType, value string, ttl int64) (string, error) {
	res, err := c.callRPC(ctx, c.endpoints.alidns, alidnsVersion, "AddDomainRecord", map[string]string{
		"DomainName": domain,
		"RR":         rr,
		"Type":       recordType,
		"Value":      value,
		"TTL":        strconv.FormatInt(ttl, 10),
	})
	if err != nil {
		return "", err
	}
	recordID := anyToString(res["RecordId"])
	if recordID == "" {
		return "", fmt.Errorf("阿里云 AddDomainRecord 响应缺少 RecordId")
	}
	return recordID, nil
}

func (c *AliyunClient) DeleteDomainRecord(ctx context.Context, recordID string) error {
	_, err := c.callRPC(ctx, c.endpoints.alidns, alidnsVersion, "DeleteDomainRecord", map[string]string{
		"RecordId": recordID,
	})
	return err
}

func (c *AliyunClient) DescribeDomainInfo(ctx context.Context, domain string) ([]string, error) {
	res, err := c.callRPC(ctx, c.endpoints.alidns, alidnsVersion, "DescribeDomainInfo", map[string]string{
		"DomainName": domain,
	})
	if err != nil {
		return nil, err
	}
	servers := make([]string, 0, 2)
	if dnsServers, ok := res["DnsServers"].(map[string]any); ok {
		if list, ok := dnsServers["DnsServer"].([]any); ok {
			for _, item := range list {
				if s := anyToString(item); s != "" {
					servers = append(servers, s)
				}
			}
		}
	}
	if len(servers) == 0 {
		return nil, fmt.Errorf("阿里云 DescribeDomainInfo 响应缺少 DnsServers")
	}
	return servers, nil
}

func (c *AliyunClient) UploadUserCertificate(ctx context.Context, name, certPEM, keyPEM string) (string, error) {
	res, err := c.callRPC(ctx, c.endpoints.cas, casVersion, "UploadUserCertificate", map[string]string{
		"Name": name,
		"Cert": certPEM,
		"Key":  keyPEM,
	})
	if err != nil {
		return "", err
	}
	certID := anyToString(res["CertId"])
	if certID == "" {
		return "", fmt.Errorf("阿里云 UploadUserCertificate 响应缺少 CertId")
	}
	return certID + "-" + certIDSiteSuffix, nil
}

type ListenerCertificate struct {
	CertificateID string
	IsDefault     bool
	Status        string
}

func (c *AliyunClient) ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error) {
	certs := make([]ListenerCertificate, 0)
	nextToken := ""
	for page := 0; page < 100; page++ {
		params := map[string]string{
			"ListenerId": listenerID,
			"MaxResults": "100",
		}
		if nextToken != "" {
			params["NextToken"] = nextToken
		}
		res, err := c.callRPC(ctx, c.endpoints.alb, albVersion, "ListListenerCertificates", params)
		if err != nil {
			return nil, err
		}
		raw, ok := res["Certificates"]
		if !ok {
			return nil, fmt.Errorf("阿里云 ListListenerCertificates 响应缺少 Certificates")
		}
		list, ok := raw.([]any)
		if !ok {
			return nil, fmt.Errorf("阿里云 ListListenerCertificates 响应 Certificates 格式无效")
		}
		for _, item := range list {
			entry, ok := item.(map[string]any)
			if !ok {
				return nil, fmt.Errorf("阿里云 ListListenerCertificates 响应证书条目格式无效")
			}
			certID := anyToString(entry["CertificateId"])
			if certID == "" {
				return nil, fmt.Errorf("阿里云 ListListenerCertificates 响应缺少 CertificateId")
			}
			isDefault, _ := entry["IsDefault"].(bool)
			certs = append(certs, ListenerCertificate{
				CertificateID: certID,
				IsDefault:     isDefault,
				Status:        anyToString(entry["Status"]),
			})
		}
		nextToken = anyToString(res["NextToken"])
		if nextToken == "" {
			return certs, nil
		}
	}
	return nil, fmt.Errorf("阿里云 ListListenerCertificates 分页数量超过上限")
}

func additionalCertificateParams(listenerID string, certIdentifiers []string) map[string]string {
	params := map[string]string{"ListenerId": listenerID}
	for idx, certID := range certIdentifiers {
		params[fmt.Sprintf("Certificates.%d.CertificateId", idx+1)] = certID
	}
	return params
}

func (c *AliyunClient) AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error {
	if len(certIdentifiers) == 0 {
		return nil
	}
	_, err := c.callRPC(ctx, c.endpoints.alb, albVersion, "AssociateAdditionalCertificatesWithListener", additionalCertificateParams(listenerID, certIdentifiers))
	return err
}

func (c *AliyunClient) DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error {
	if len(certIdentifiers) == 0 {
		return nil
	}
	_, err := c.callRPC(ctx, c.endpoints.alb, albVersion, "DissociateAdditionalCertificatesFromListener", additionalCertificateParams(listenerID, certIdentifiers))
	return err
}

func (c *AliyunClient) UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error {
	_, err := c.callRPC(ctx, c.endpoints.alb, albVersion, "UpdateListenerAttribute", map[string]string{
		"ListenerId":                   listenerID,
		"Certificates.1.CertificateId": certIdentifier,
	})
	return err
}
