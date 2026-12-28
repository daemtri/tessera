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
	DeployDriver           string    `json:"deploy_driver,omitempty"`
	DeployRegion           string    `json:"deploy_region,omitempty"`
}

type sslStateFile struct {
	Version      int                     `json:"version"`
	Certificates map[string]sslCertState `json:"certificates"`
}

type sslManager struct {
	cfg              SSLConfig
	log              *slog.Logger
	issuer           certificateIssuer
	dnsResolver      dnsProviderResolver
	deployerResolver deployerResolver
	now              func() time.Time
	renewBefore      time.Duration
	checkInterval    time.Duration
}

func newSSLManager(cfg SSLConfig, log *slog.Logger, issuer certificateIssuer, dnsResolver dnsProviderResolver, deployerResolver deployerResolver) *sslManager {
	if log == nil {
		log = slog.Default()
	}
	if dnsResolver == nil {
		dnsResolver = newDNSProviderResolver(os.Getenv)
	}
	if deployerResolver == nil {
		deployerResolver = newDeployerResolver(cfg.DataDir, os.Getenv, log)
	}
	return &sslManager{
		cfg:              cfg,
		log:              log,
		issuer:           issuer,
		dnsResolver:      dnsResolver,
		deployerResolver: deployerResolver,
		now:              time.Now,
		renewBefore:      30 * 24 * time.Hour,
		checkInterval:    12 * time.Hour,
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
	if st.DeployDriver != "" && st.DeployDriver != target.Deploy.Driver {
		return false
	}
	if target.Deploy.Driver == "aliyun-alb" {
		if strings.HasPrefix(st.CertIdentifier, "local:") {
			return false
		}
		if st.DeployRegion != "" && st.DeployRegion != target.Deploy.Region {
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
			m.log.Error("SSL 证书处理失败",
				"certificate", target.ID(),
				"dns_provider", target.DNSProvider,
				"deploy_driver", target.Deploy.Driver,
				"err", err,
			)
			errs = append(errs, fmt.Errorf("证书 %s: %w", target.ID(), err))
		}
	}
	return errors.Join(errs...)
}

func (m *sslManager) ensureTarget(ctx context.Context, target SSLCertTarget, state *sslStateFile) error {
	id := target.ID()
	prev := state.Certificates[id]
	deployer, err := m.deployerResolver(target)
	if err != nil {
		return fmt.Errorf("获取部署驱动 %q: %w", target.Deploy.Driver, err)
	}
	valid := m.stateValid(target, prev)
	if valid {
		if err := deployer.Validate(ctx, target, prev.CertIdentifier); err != nil {
			valid = false
		}
	}
	if valid {
		otherTargetUses := func(certID string) bool {
			return m.certUsedByOtherTarget(state, id, certID)
		}
		if err := deployer.Sync(ctx, target, prev.CertIdentifier, prev.PreviousCertIdentifier, otherTargetUses); err != nil {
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
	certIdentifier, err := deployer.Provision(ctx, target, issued)
	if err != nil {
		return fmt.Errorf("部署证书: %w", err)
	}
	previousID := prev.CertIdentifier
	deployRegion := ""
	if target.Deploy.Driver == "aliyun-alb" {
		deployRegion = target.Deploy.Region
	}
	newState := sslCertState{
		Domains:        append([]string(nil), target.Domains...),
		CertIdentifier: certIdentifier,
		NotAfter:       issued.NotAfter,
		IssuedAt:       issued.IssuedAt,
		DeployDriver:   target.Deploy.Driver,
		DeployRegion:   deployRegion,
	}
	if target.Deploy.Driver == "aliyun-alb" && !target.Deploy.Default && previousID != "" && previousID != certIdentifier {
		newState.PreviousCertIdentifier = previousID
	}
	state.Certificates[id] = newState
	if err := saveSSLState(m.statePath(), *state); err != nil {
		return fmt.Errorf("保存 SSL 状态: %w", err)
	}
	m.log.Info("SSL 证书已更新",
		"certificate", id,
		"dns_provider", target.DNSProvider,
		"deploy_driver", target.Deploy.Driver,
		"domains", strings.Join(target.Domains, ","),
		"cert_identifier", certIdentifier,
		"not_after", issued.NotAfter.UTC().Format(time.RFC3339),
	)
	otherTargetUses := func(certID string) bool {
		return m.certUsedByOtherTarget(state, id, certID)
	}
	if err := deployer.Sync(ctx, target, certIdentifier, newState.PreviousCertIdentifier, otherTargetUses); err != nil {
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
