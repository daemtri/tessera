package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"os"
	"path/filepath"
	"strings"
	"time"
)

type SSLConfig struct {
	Domain        string
	Email         string
	ALBListenerID string
	Region        string
	ACMEDirectory string
	DataDir       string
	Version       string
}

type sslState struct {
	Domain         string    `json:"domain"`
	Domains        []string  `json:"domains"`
	CertIdentifier string    `json:"cert_identifier"`
	NotAfter       time.Time `json:"not_after"`
	IssuedAt       time.Time `json:"issued_at"`
}

type sslCertStore interface {
	UploadUserCertificate(ctx context.Context, name, certPEM, keyPEM string) (string, error)
}

type sslALB interface {
	ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error)
	UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error
}

type sslManager struct {
	cfg           SSLConfig
	log           *slog.Logger
	issuer        certificateIssuer
	certs         sslCertStore
	alb           sslALB
	now           func() time.Time
	renewBefore   time.Duration
	checkInterval time.Duration
}

func newSSLManager(cfg SSLConfig, log *slog.Logger, issuer certificateIssuer, certs sslCertStore, alb sslALB) *sslManager {
	if log == nil {
		log = slog.Default()
	}
	return &sslManager{
		cfg:           cfg,
		log:           log,
		issuer:        issuer,
		certs:         certs,
		alb:           alb,
		now:           time.Now,
		renewBefore:   30 * 24 * time.Hour,
		checkInterval: 12 * time.Hour,
	}
}

func (m *sslManager) statePath() string {
	return filepath.Join(m.cfg.DataDir, "ssl-state.json")
}

func normalizeDomain(raw string) (string, error) {
	d := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(raw)), ".")
	if d == "" {
		return "", errors.New("域名不能为空")
	}
	if strings.Contains(d, "://") || strings.ContainsAny(d, " /\\:*?#") {
		return "", fmt.Errorf("域名 %q 无效", raw)
	}
	labels := strings.Split(d, ".")
	if len(labels) < 2 {
		return "", fmt.Errorf("域名 %q 无效", raw)
	}
	for _, label := range labels {
		if len(label) < 1 || len(label) > 63 {
			return "", fmt.Errorf("域名 %q 无效", raw)
		}
		if strings.HasPrefix(label, "-") || strings.HasSuffix(label, "-") {
			return "", fmt.Errorf("域名 %q 无效", raw)
		}
		for _, r := range label {
			if !(r >= 'a' && r <= 'z') && !(r >= '0' && r <= '9') && r != '-' {
				return "", fmt.Errorf("域名 %q 无效", raw)
			}
		}
	}
	return d, nil
}

func sslDomains(domain string) []string {
	return []string{domain, "www." + domain}
}

func loadSSLState(path string) (*sslState, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var st sslState
	if err := json.Unmarshal(raw, &st); err != nil {
		return nil, fmt.Errorf("解析 SSL 状态文件: %w", err)
	}
	return &st, nil
}

func saveSSLState(path string, st sslState) error {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	raw, err := json.MarshalIndent(st, "", "  ")
	if err != nil {
		return err
	}
	raw = append(raw, '\n')
	tmp, err := os.CreateTemp(dir, ".ssl-state-*.tmp")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	cleanup := func() {
		_ = tmp.Close()
		_ = os.Remove(tmpName)
	}
	if err := tmp.Chmod(0o600); err != nil {
		cleanup()
		return err
	}
	if _, err := tmp.Write(raw); err != nil {
		cleanup()
		return err
	}
	if err := tmp.Sync(); err != nil {
		cleanup()
		return err
	}
	if err := tmp.Close(); err != nil {
		_ = os.Remove(tmpName)
		return err
	}
	if err := os.Rename(tmpName, path); err != nil {
		_ = os.Remove(tmpName)
		return err
	}
	return nil
}

func (m *sslManager) stateValid(st *sslState) bool {
	if st == nil || st.CertIdentifier == "" {
		return false
	}
	if st.Domain != m.cfg.Domain || len(st.Domains) != len(sslDomains(m.cfg.Domain)) {
		return false
	}
	for i, d := range sslDomains(m.cfg.Domain) {
		if st.Domains[i] != d {
			return false
		}
	}
	return st.NotAfter.After(m.now().Add(m.renewBefore))
}

func (m *sslManager) ensure(ctx context.Context) error {
	st, err := loadSSLState(m.statePath())
	if err != nil {
		m.log.Warn("读取 SSL 状态失败，将重新签发", "err", err)
		st = nil
	}
	if m.stateValid(st) {
		return m.syncALB(ctx, st.CertIdentifier)
	}

	issued, err := m.issuer.Issue(ctx, m.cfg.Domain, sslDomains(m.cfg.Domain))
	if err != nil {
		return fmt.Errorf("签发证书: %w", err)
	}
	name := m.cfg.Domain + "-" + m.now().UTC().Format("20060102T150405Z")
	certIdentifier, err := m.certs.UploadUserCertificate(ctx, name, issued.CertPEM, issued.KeyPEM)
	if err != nil {
		return fmt.Errorf("上传证书到 CAS: %w", err)
	}
	newState := sslState{
		Domain:         m.cfg.Domain,
		Domains:        sslDomains(m.cfg.Domain),
		CertIdentifier: certIdentifier,
		NotAfter:       issued.NotAfter,
		IssuedAt:       issued.IssuedAt,
	}
	if err := saveSSLState(m.statePath(), newState); err != nil {
		return fmt.Errorf("保存 SSL 状态: %w", err)
	}
	m.log.Info("SSL 证书已更新",
		"domain", m.cfg.Domain,
		"cert_identifier", certIdentifier,
		"not_after", issued.NotAfter.UTC().Format(time.RFC3339),
	)
	return m.syncALB(ctx, certIdentifier)
}

func (m *sslManager) syncALB(ctx context.Context, certIdentifier string) error {
	if strings.TrimSpace(m.cfg.ALBListenerID) == "" {
		return nil
	}
	current, err := m.alb.ListListenerCertificates(ctx, m.cfg.ALBListenerID)
	if err != nil {
		return fmt.Errorf("查询 ALB 监听证书: %w", err)
	}
	defaultCert := ""
	for _, cert := range current {
		if cert.IsDefault {
			defaultCert = cert.CertificateID
			break
		}
	}
	if defaultCert == certIdentifier {
		return nil
	}
	if err := m.alb.UpdateListenerAttribute(ctx, m.cfg.ALBListenerID, certIdentifier); err != nil {
		return fmt.Errorf("更新 ALB 监听证书: %w", err)
	}
	m.log.Info("ALB 监听证书已同步",
		"listener", m.cfg.ALBListenerID,
		"cert_identifier", certIdentifier,
	)
	return nil
}

func (m *sslManager) Run(ctx context.Context) {
	check := func() {
		if err := m.ensure(ctx); err != nil {
			if ctx.Err() != nil {
				return
			}
			m.log.Error("SSL 证书检查失败", "err", err)
		}
	}
	check()
	ticker := time.NewTicker(m.checkInterval)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
			check()
		}
	}
}
