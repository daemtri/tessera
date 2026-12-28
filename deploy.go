package main

import (
	"context"
	"fmt"
	"log/slog"
	"os"
	"strings"
)

type certificateDeployer interface {
	Provision(ctx context.Context, target SSLCertTarget, issued IssuedCertificate) (string, error)
	Validate(ctx context.Context, target SSLCertTarget, certID string) error
	Sync(ctx context.Context, target SSLCertTarget, certID, previousID string, otherTargetUses func(string) bool) error
}

type deployerResolver func(target SSLCertTarget) (certificateDeployer, error)

func newDeployerResolver(dataDir string, getenv func(string) string, log *slog.Logger) deployerResolver {
	if getenv == nil {
		getenv = os.Getenv
	}
	if log == nil {
		log = slog.Default()
	}
	return func(target SSLCertTarget) (certificateDeployer, error) {
		driver := strings.ToLower(strings.TrimSpace(target.Deploy.Driver))
		switch driver {
		case "local":
			return newLocalDeployer(dataDir), nil
		case "aliyun-alb":
			id := strings.TrimSpace(getenv("ALIBABA_CLOUD_ACCESS_KEY_ID"))
			secret := strings.TrimSpace(getenv("ALIBABA_CLOUD_ACCESS_KEY_SECRET"))
			if id == "" || secret == "" {
				return nil, fmt.Errorf("部署驱动 aliyun-alb 需要环境变量 ALIBABA_CLOUD_ACCESS_KEY_ID 与 ALIBABA_CLOUD_ACCESS_KEY_SECRET")
			}
			region := strings.TrimSpace(target.Deploy.Region)
			if region == "" {
				region = defaultSSLRegion
			}
			client := NewAliyunClient(id, secret, region)
			return newAliyunALBDeployer(client, client, log), nil
		default:
			return nil, fmt.Errorf("不支持的部署驱动 %q", target.Deploy.Driver)
		}
	}
}
