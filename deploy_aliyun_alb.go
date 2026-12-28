package main

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"strings"
	"time"
)

type sslCertStore interface {
	UploadUserCertificate(ctx context.Context, name, certPEM, keyPEM string) (string, error)
}

type sslALB interface {
	ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error)
	UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error
	AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error
	DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error
}

type aliyunALBDeployer struct {
	certs           sslCertStore
	alb             sslALB
	log             *slog.Logger
	now             func() time.Time
	albPollInterval time.Duration
	albSyncTimeout  time.Duration
}

func newAliyunALBDeployer(certs sslCertStore, alb sslALB, log *slog.Logger) *aliyunALBDeployer {
	if log == nil {
		log = slog.Default()
	}
	return &aliyunALBDeployer{
		certs:           certs,
		alb:             alb,
		log:             log,
		now:             time.Now,
		albPollInterval: 2 * time.Second,
		albSyncTimeout:  60 * time.Second,
	}
}

func (d *aliyunALBDeployer) Provision(ctx context.Context, target SSLCertTarget, issued IssuedCertificate) (string, error) {
	name := target.CASPrefix() + "-" + d.now().UTC().Format("20060102T150405Z")
	certID, err := d.certs.UploadUserCertificate(ctx, name, issued.CertPEM, issued.KeyPEM)
	if err != nil {
		return "", fmt.Errorf("上传证书到 CAS: %w", err)
	}
	return certID, nil
}

func (d *aliyunALBDeployer) Validate(ctx context.Context, target SSLCertTarget, certID string) error {
	if target.Deploy.Driver != "aliyun-alb" {
		return fmt.Errorf("目标部署驱动不是 aliyun-alb: %q", target.Deploy.Driver)
	}
	if strings.HasPrefix(certID, "local:") {
		return errors.New("本地证书标识不能用于 aliyun-alb 部署")
	}
	return nil
}

func isActiveCertStatus(status string) bool {
	return status == "" || strings.EqualFold(status, "Associated")
}

func findListenerCert(certs []ListenerCertificate, certID string) (ListenerCertificate, bool) {
	for _, cert := range certs {
		if cert.CertificateID == certID {
			return cert, true
		}
	}
	return ListenerCertificate{}, false
}

func (d *aliyunALBDeployer) waitForCertActive(ctx context.Context, listenerID, certID string) error {
	deadline, cancel := context.WithTimeout(ctx, d.albSyncTimeout)
	defer cancel()
	for {
		certs, err := d.alb.ListListenerCertificates(deadline, listenerID)
		if err != nil {
			return fmt.Errorf("查询 ALB 监听证书: %w", err)
		}
		cert, ok := findListenerCert(certs, certID)
		if ok && isActiveCertStatus(cert.Status) {
			return nil
		}
		select {
		case <-deadline.Done():
			if !ok {
				return fmt.Errorf("等待 ALB 扩展证书生效 %s 超时: 证书未出现在监听中", certID)
			}
			return fmt.Errorf("等待 ALB 扩展证书生效 %s 超时: 当前状态 %q", certID, cert.Status)
		case <-time.After(d.albPollInterval):
		}
	}
}

func (d *aliyunALBDeployer) waitForCertRemoved(ctx context.Context, listenerID, certID string) error {
	deadline, cancel := context.WithTimeout(ctx, d.albSyncTimeout)
	defer cancel()
	for {
		certs, err := d.alb.ListListenerCertificates(deadline, listenerID)
		if err != nil {
			return fmt.Errorf("查询 ALB 监听证书: %w", err)
		}
		cert, ok := findListenerCert(certs, certID)
		if !ok {
			return nil
		}
		select {
		case <-deadline.Done():
			return fmt.Errorf("等待 ALB 旧扩展证书解绑 %s 超时: 当前状态 %q", certID, cert.Status)
		case <-time.After(d.albPollInterval):
		}
	}
}

func (d *aliyunALBDeployer) Sync(ctx context.Context, target SSLCertTarget, certID, previousID string, otherTargetUses func(string) bool) error {
	listenerID := strings.TrimSpace(target.Deploy.ListenerID)
	if listenerID == "" {
		return errors.New("aliyun-alb 部署缺少 listener_id")
	}
	certs, err := d.alb.ListListenerCertificates(ctx, listenerID)
	if err != nil {
		return fmt.Errorf("查询 ALB 监听证书: %w", err)
	}
	entries := make(map[string]ListenerCertificate, len(certs))
	defaultID := ""
	for _, cert := range certs {
		if cert.CertificateID == "" {
			continue
		}
		entries[cert.CertificateID] = cert
		if cert.IsDefault {
			defaultID = cert.CertificateID
		}
	}

	if target.Deploy.Default {
		if defaultID == certID {
			return nil
		}
		if err := d.alb.UpdateListenerAttribute(ctx, listenerID, certID); err != nil {
			return fmt.Errorf("更新 ALB 默认证书 %s: %w", target.ID(), err)
		}
		d.log.Info("ALB 监听默认证书已同步",
			"certificate", target.ID(),
			"listener", listenerID,
			"cert_identifier", certID,
		)
		return nil
	}

	if cert, ok := entries[certID]; ok {
		if !isActiveCertStatus(cert.Status) {
			if err := d.waitForCertActive(ctx, listenerID, certID); err != nil {
				return err
			}
		}
	} else {
		if err := d.alb.AssociateAdditionalCertificatesWithListener(ctx, listenerID, []string{certID}); err != nil {
			return fmt.Errorf("绑定 ALB 扩展证书 %s: %w", target.ID(), err)
		}
		d.log.Info("ALB 监听扩展证书已绑定",
			"certificate", target.ID(),
			"listener", listenerID,
			"cert_identifier", certID,
		)
		if err := d.waitForCertActive(ctx, listenerID, certID); err != nil {
			return err
		}
	}

	if previousID == "" || previousID == certID || previousID == defaultID || (otherTargetUses != nil && otherTargetUses(previousID)) {
		return nil
	}
	prevCert, ok := entries[previousID]
	if !ok {
		return nil
	}
	if isActiveCertStatus(prevCert.Status) {
		if err := d.alb.DissociateAdditionalCertificatesFromListener(ctx, listenerID, []string{previousID}); err != nil {
			return fmt.Errorf("解绑 ALB 旧扩展证书 %s: %w", target.ID(), err)
		}
		d.log.Info("ALB 监听旧扩展证书已解绑",
			"certificate", target.ID(),
			"listener", listenerID,
			"cert_identifier", previousID,
		)
	}
	if err := d.waitForCertRemoved(ctx, listenerID, previousID); err != nil {
		return err
	}
	return nil
}
