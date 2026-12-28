package main

import (
	"context"
	"fmt"
	"os"
	"strings"
)

type dnsProvider interface {
	AddTXTRecord(ctx context.Context, zone, rr, value string) (string, error)
	DeleteRecord(ctx context.Context, zone, recordID string) error
	AuthoritativeServers(ctx context.Context, zone string) ([]string, error)
}

type dnsProviderResolver func(target SSLCertTarget) (dnsProvider, error)

type aliyunDNSProvider struct {
	client *AliyunClient
	ttl    int64
}

func (p *aliyunDNSProvider) AddTXTRecord(ctx context.Context, zone, rr, value string) (string, error) {
	return p.client.AddDomainRecord(ctx, zone, rr, "TXT", value, p.ttl)
}

func (p *aliyunDNSProvider) DeleteRecord(ctx context.Context, zone, recordID string) error {
	return p.client.DeleteDomainRecord(ctx, recordID)
}

func (p *aliyunDNSProvider) AuthoritativeServers(ctx context.Context, zone string) ([]string, error) {
	return p.client.DescribeDomainInfo(ctx, zone)
}

func newDNSProviderResolver(getenv func(string) string) dnsProviderResolver {
	if getenv == nil {
		getenv = os.Getenv
	}
	return func(target SSLCertTarget) (dnsProvider, error) {
		dns := target.DNS
		switch strings.ToLower(strings.TrimSpace(dns.Type)) {
		case "aliyun":
			idEnv := strings.TrimSpace(dns.AccessKeyIDEnv)
			if idEnv == "" {
				idEnv = "ALIBABA_CLOUD_ACCESS_KEY_ID"
			}
			secretEnv := strings.TrimSpace(dns.AccessKeySecretEnv)
			if secretEnv == "" {
				secretEnv = "ALIBABA_CLOUD_ACCESS_KEY_SECRET"
			}
			id := strings.TrimSpace(getenv(idEnv))
			secret := strings.TrimSpace(getenv(secretEnv))
			if id == "" || secret == "" {
				return nil, fmt.Errorf("DNS provider aliyun 需要环境变量 %s 与 %s", idEnv, secretEnv)
			}
			client := NewAliyunClient(id, secret, defaultSSLRegion)
			if ep := strings.TrimRight(strings.TrimSpace(dns.Endpoint), "/"); ep != "" {
				client.endpoints.alidns = ep
			}
			ttl := dns.TTL
			if ttl == 0 {
				ttl = 600
			}
			return &aliyunDNSProvider{client: client, ttl: ttl}, nil
		case "dnspod":
			idEnv := strings.TrimSpace(dns.SecretIDEnv)
			if idEnv == "" {
				idEnv = "TENCENTCLOUD_SECRET_ID"
			}
			secretEnv := strings.TrimSpace(dns.SecretKeyEnv)
			if secretEnv == "" {
				secretEnv = "TENCENTCLOUD_SECRET_KEY"
			}
			id := strings.TrimSpace(getenv(idEnv))
			secret := strings.TrimSpace(getenv(secretEnv))
			if id == "" || secret == "" {
				return nil, fmt.Errorf("DNS provider dnspod 需要环境变量 %s 与 %s", idEnv, secretEnv)
			}
			p := newDNSPodProvider(id, secret)
			if ep := strings.TrimRight(strings.TrimSpace(dns.Endpoint), "/"); ep != "" {
				p.client.endpoint = ep
			}
			ttl := dns.TTL
			if ttl == 0 {
				ttl = 600
			}
			p.ttl = ttl
			return p, nil
		default:
			return nil, fmt.Errorf("不支持的 DNS provider %q", dns.Type)
		}
	}
}
