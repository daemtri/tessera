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

const sslStateVersion = 2

func (t SSLCertTarget) ID() string {
	return t.SiteID + "/" + t.Name
}

func (t SSLCertTarget) CASPrefix() string {
	return t.SiteID + "-" + t.Name
}

type sslCertState struct {
	Domains                []string  `json:"domains"`
	CertIdentifier         string    `json:"cert_identifier"`
	PreviousCertIdentifier string    `json:"previous_cert_identifier,omitempty"`
	NotAfter               time.Time `json:"not_after"`
	IssuedAt               time.Time `json:"issued_at"`
}

type sslStateFile struct {
	Version      int                     `json:"version"`
	Certificates map[string]sslCertState `json:"certificates"`
}

type sslCertStore interface {
	UploadUserCertificate(ctx context.Context, name, certPEM, keyPEM string) (string, error)
}

type sslALB interface {
	ListListenerCertificates(ctx context.Context, listenerID string) ([]ListenerCertificate, error)
	UpdateListenerAttribute(ctx context.Context, listenerID, certIdentifier string) error
	AssociateAdditionalCertificatesWithListener(ctx context.Context, listenerID string, certIdentifiers []string) error
	DissociateAdditionalCertificatesFromListener(ctx context.Context, listenerID string, certIdentifiers []string) error
}

type sslManager struct {
	cfg             SSLConfig
	log             *slog.Logger
	issuer          certificateIssuer
	dnsResolver     dnsProviderResolver
	certs           sslCertStore
	alb             sslALB
	now             func() time.Time
	renewBefore     time.Duration
	checkInterval   time.Duration
	albPollInterval time.Duration
	albSyncTimeout  time.Duration
}

func newSSLManager(cfg SSLConfig, log *slog.Logger, issuer certificateIssuer, certs sslCertStore, alb sslALB) *sslManager {
	if log == nil {
		log = slog.Default()
	}
	return &sslManager{
		cfg:             cfg,
		log:             log,
		issuer:          issuer,
		dnsResolver:     newDNSProviderResolver(os.Getenv),
		certs:           certs,
		alb:             alb,
		now:             time.Now,
		renewBefore:     30 * 24 * time.Hour,
		checkInterval:   12 * time.Hour,
		albPollInterval: 2 * time.Second,
		albSyncTimeout:  60 * time.Second,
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

func loadSSLState(path string) (*sslStateFile, error) {
	raw, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var st sslStateFile
	if err := json.Unmarshal(raw, &st); err != nil {
		return nil, fmt.Errorf("解析 SSL 状态文件: %w", err)
	}
	if st.Version != sslStateVersion || st.Certificates == nil {
		return nil, nil
	}
	return &st, nil
}

func saveSSLState(path string, st sslStateFile) error {
	st.Version = sslStateVersion
	if st.Certificates == nil {
		st.Certificates = map[string]sslCertState{}
	}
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

func (m *sslManager) stateValid(target SSLCertTarget, st sslCertState) bool {
	if st.CertIdentifier == "" || len(st.Domains) != len(target.Domains) {
		return false
	}
	for i, domain := range target.Domains {
		if st.Domains[i] != domain {
			return false
		}
	}
	return st.NotAfter.After(m.now().Add(m.renewBefore))
}

func (m *sslManager) orderedTargets() []SSLCertTarget {
	ordered := make([]SSLCertTarget, 0, len(m.cfg.Certificates))
	for _, target := range m.cfg.Certificates {
		if target.Deploy.Default {
			ordered = append(ordered, target)
		}
	}
	for _, target := range m.cfg.Certificates {
		if !target.Deploy.Default {
			ordered = append(ordered, target)
		}
	}
	return ordered
}

func (m *sslManager) ensure(ctx context.Context) error {
	state, err := loadSSLState(m.statePath())
	if err != nil {
		m.log.Warn("读取 SSL 状态失败，将重新签发", "err", err)
		state = nil
	}
	if state == nil {
		state = &sslStateFile{Version: sslStateVersion, Certificates: map[string]sslCertState{}}
	}
	var errs []error
	for _, target := range m.orderedTargets() {
		if err := m.ensureTarget(ctx, target, state); err != nil {
			m.log.Error("SSL 证书处理失败", "certificate", target.ID(), "err", err)
			errs = append(errs, fmt.Errorf("证书 %s: %w", target.ID(), err))
		}
	}
	return errors.Join(errs...)
}

func (m *sslManager) ensureTarget(ctx context.Context, target SSLCertTarget, state *sslStateFile) error {
	id := target.ID()
	prev := state.Certificates[id]
	if m.stateValid(target, prev) {
		if err := m.syncTarget(ctx, target, state, prev.CertIdentifier, prev.PreviousCertIdentifier); err != nil {
			return err
		}
		if prev.PreviousCertIdentifier != "" {
			prev.PreviousCertIdentifier = ""
			state.Certificates[id] = prev
			if err := saveSSLState(m.statePath(), *state); err != nil {
				return fmt.Errorf("保存 SSL 状态: %w", err)
			}
		}
		return nil
	}

	dns, err := m.dnsResolver(target.DNSProvider)
	if err != nil {
		return fmt.Errorf("获取 DNS provider %q: %w", target.DNSProvider, err)
	}
	issued, err := m.issuer.Issue(ctx, dns, target.DNSZone, target.Domains)
	if err != nil {
		return fmt.Errorf("签发证书: %w", err)
	}
	name := target.CASPrefix() + "-" + m.now().UTC().Format("20060102T150405Z")
	certIdentifier, err := m.certs.UploadUserCertificate(ctx, name, issued.CertPEM, issued.KeyPEM)
	if err != nil {
		return fmt.Errorf("上传证书到 CAS: %w", err)
	}
	previousID := prev.CertIdentifier
	newState := sslCertState{
		Domains:        append([]string(nil), target.Domains...),
		CertIdentifier: certIdentifier,
		NotAfter:       issued.NotAfter,
		IssuedAt:       issued.IssuedAt,
	}
	if !target.Deploy.Default && previousID != "" && previousID != certIdentifier {
		newState.PreviousCertIdentifier = previousID
	}
	state.Certificates[id] = newState
	if err := saveSSLState(m.statePath(), *state); err != nil {
		return fmt.Errorf("保存 SSL 状态: %w", err)
	}
	m.log.Info("SSL 证书已更新",
		"certificate", id,
		"domains", strings.Join(target.Domains, ","),
		"cert_identifier", certIdentifier,
		"not_after", issued.NotAfter.UTC().Format(time.RFC3339),
	)
	if err := m.syncTarget(ctx, target, state, certIdentifier, newState.PreviousCertIdentifier); err != nil {
		return err
	}
	if newState.PreviousCertIdentifier != "" {
		newState.PreviousCertIdentifier = ""
		state.Certificates[id] = newState
		if err := saveSSLState(m.statePath(), *state); err != nil {
			return fmt.Errorf("保存 SSL 状态: %w", err)
		}
	}
	return nil
}

func (m *sslManager) certUsedByOtherTarget(state *sslStateFile, targetName, certID string) bool {
	for name, st := range state.Certificates {
		if name == targetName {
			continue
		}
		if st.CertIdentifier == certID {
			return true
		}
	}
	return false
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

func (m *sslManager) waitForCertActive(ctx context.Context, certID string) error {
	deadline, cancel := context.WithTimeout(ctx, m.albSyncTimeout)
	defer cancel()
	for {
		certs, err := m.alb.ListListenerCertificates(deadline, m.cfg.ALBListenerID)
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
		case <-time.After(m.albPollInterval):
		}
	}
}

func (m *sslManager) waitForCertRemoved(ctx context.Context, certID string) error {
	deadline, cancel := context.WithTimeout(ctx, m.albSyncTimeout)
	defer cancel()
	for {
		certs, err := m.alb.ListListenerCertificates(deadline, m.cfg.ALBListenerID)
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
		case <-time.After(m.albPollInterval):
		}
	}
}

func (m *sslManager) syncTarget(ctx context.Context, target SSLCertTarget, state *sslStateFile, certID, previousID string) error {
	if strings.TrimSpace(m.cfg.ALBListenerID) == "" {
		return nil
	}
	certs, err := m.alb.ListListenerCertificates(ctx, m.cfg.ALBListenerID)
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
		if err := m.alb.UpdateListenerAttribute(ctx, m.cfg.ALBListenerID, certID); err != nil {
			return fmt.Errorf("更新 ALB 默认证书 %s: %w", target.ID(), err)
		}
		m.log.Info("ALB 监听默认证书已同步",
			"certificate", target.ID(),
			"listener", m.cfg.ALBListenerID,
			"cert_identifier", certID,
		)
		return nil
	}

	if cert, ok := entries[certID]; ok {
		if !isActiveCertStatus(cert.Status) {
			if err := m.waitForCertActive(ctx, certID); err != nil {
				return err
			}
		}
	} else {
		if err := m.alb.AssociateAdditionalCertificatesWithListener(ctx, m.cfg.ALBListenerID, []string{certID}); err != nil {
			return fmt.Errorf("绑定 ALB 扩展证书 %s: %w", target.ID(), err)
		}
		m.log.Info("ALB 监听扩展证书已绑定",
			"certificate", target.ID(),
			"listener", m.cfg.ALBListenerID,
			"cert_identifier", certID,
		)
		if err := m.waitForCertActive(ctx, certID); err != nil {
			return err
		}
	}

	if previousID == "" || previousID == certID || previousID == defaultID || m.certUsedByOtherTarget(state, target.ID(), previousID) {
		return nil
	}
	prevCert, ok := entries[previousID]
	if !ok {
		return nil
	}
	if isActiveCertStatus(prevCert.Status) {
		if err := m.alb.DissociateAdditionalCertificatesFromListener(ctx, m.cfg.ALBListenerID, []string{previousID}); err != nil {
			return fmt.Errorf("解绑 ALB 旧扩展证书 %s: %w", target.ID(), err)
		}
		m.log.Info("ALB 监听旧扩展证书已解绑",
			"certificate", target.ID(),
			"listener", m.cfg.ALBListenerID,
			"cert_identifier", previousID,
		)
	}
	if err := m.waitForCertRemoved(ctx, previousID); err != nil {
		return err
	}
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
