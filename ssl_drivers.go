package main

import (
	"context"
	"fmt"
	"os"
	"strings"
)

type dnsProvider interface {
	AddTXTRecord(ctx context.Context, zone, rr, value string, ttl int64) (string, error)
	DeleteRecord(ctx context.Context, zone, recordID string) error
	AuthoritativeServers(ctx context.Context, zone string) ([]string, error)
}

type dnsProviderResolver func(name string) (dnsProvider, error)

type aliyunDNSProvider struct {
	client *AliyunClient
}

func (p *aliyunDNSProvider) AddTXTRecord(ctx context.Context, zone, rr, value string, ttl int64) (string, error) {
	return p.client.AddDomainRecord(ctx, zone, rr, "TXT", value, ttl)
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
	return func(name string) (dnsProvider, error) {
		switch strings.ToLower(strings.TrimSpace(name)) {
		case "aliyun":
			id := strings.TrimSpace(getenv("ALIBABA_CLOUD_ACCESS_KEY_ID"))
			secret := strings.TrimSpace(getenv("ALIBABA_CLOUD_ACCESS_KEY_SECRET"))
			if id == "" || secret == "" {
				return nil, fmt.Errorf("DNS provider aliyun 需要环境变量 ALIBABA_CLOUD_ACCESS_KEY_ID 与 ALIBABA_CLOUD_ACCESS_KEY_SECRET")
			}
			return &aliyunDNSProvider{client: NewAliyunClient(id, secret, defaultSSLRegion)}, nil
		case "dnspod":
			id := strings.TrimSpace(getenv("TENCENTCLOUD_SECRET_ID"))
			secret := strings.TrimSpace(getenv("TENCENTCLOUD_SECRET_KEY"))
			if id == "" || secret == "" {
				return nil, fmt.Errorf("DNS provider dnspod 需要环境变量 TENCENTCLOUD_SECRET_ID 与 TENCENTCLOUD_SECRET_KEY")
			}
			return newDNSPodProvider(id, secret), nil
		default:
			return nil, fmt.Errorf("不支持的 DNS provider %q", name)
		}
	}
}
