package main

import (
	"context"
	"fmt"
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

func newDNSProviderResolver() dnsProviderResolver {
	return func(target SSLCertTarget) (dnsProvider, error) {
		dns := target.DNS
		switch strings.ToLower(strings.TrimSpace(dns.Type)) {
		case "aliyun":
			id := strings.TrimSpace(dns.AccessKeyID)
			secret := strings.TrimSpace(dns.AccessKeySecret)
			if id == "" || secret == "" {
				return nil, fmt.Errorf("DNS provider aliyun 需要在 site.toml 配置 access_key_id 与 access_key_secret")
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
			id := strings.TrimSpace(dns.SecretID)
			secret := strings.TrimSpace(dns.SecretKey)
			if id == "" || secret == "" {
				return nil, fmt.Errorf("DNS provider dnspod 需要在 site.toml 配置 secret_id 与 secret_key")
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
