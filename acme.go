package main

import (
	"bytes"
	"context"
	"crypto"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"errors"
	"fmt"
	"log/slog"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"golang.org/x/crypto/acme"
)

// IssuedCertificate is a freshly issued certificate ready to upload to CAS.
type IssuedCertificate struct {
	CertPEM  string
	KeyPEM   string
	NotAfter time.Time
	IssuedAt time.Time
}

type certificateIssuer interface {
	Issue(ctx context.Context, domains []string) (IssuedCertificate, error)
}

type sslDNS interface {
	AddDomainRecord(ctx context.Context, domain, rr, recordType, value string, ttl int64) (string, error)
	DeleteDomainRecord(ctx context.Context, recordID string) error
	DescribeDomainInfo(ctx context.Context, domain string) ([]string, error)
}

type ACMEConfig struct {
	DirectoryURL string
	Email        string
	DataDir      string
	Zone         string
	UserAgent    string
	WaitTimeout  time.Duration
	PollInterval time.Duration
}

type txtRecord struct {
	rr    string
	fqdn  string
	value string
}

type txtQueryFunc func(ctx context.Context, fqdn, server string) ([]string, error)

type acmeIssuer struct {
	cfg          ACMEConfig
	dns          sslDNS
	log          *slog.Logger
	orderTimeout time.Duration
	queryTXT     txtQueryFunc
}

func newACMEIssuer(cfg ACMEConfig, dns sslDNS, log *slog.Logger) (*acmeIssuer, error) {
	if log == nil {
		log = slog.Default()
	}
	cfg.Zone = strings.TrimSuffix(strings.ToLower(strings.TrimSpace(cfg.Zone)), ".")
	if cfg.Zone == "" {
		return nil, errors.New("ACME 需要配置 DNS Zone")
	}
	cfg.DirectoryURL = strings.TrimSpace(cfg.DirectoryURL)
	if cfg.DirectoryURL == "" {
		cfg.DirectoryURL = acme.LetsEncryptURL
	}
	cfg.DataDir = strings.TrimSpace(cfg.DataDir)
	if cfg.DataDir == "" {
		cfg.DataDir = "data"
	}
	if cfg.WaitTimeout <= 0 {
		cfg.WaitTimeout = 2 * time.Minute
	}
	if cfg.PollInterval <= 0 {
		cfg.PollInterval = 2 * time.Second
	}
	return &acmeIssuer{
		cfg:          cfg,
		dns:          dns,
		log:          log,
		orderTimeout: 3 * time.Minute,
		queryTXT:     queryTXTFromServer,
	}, nil
}

func loadOrCreateAccountKey(dataDir string) (crypto.Signer, error) {
	path := filepath.Join(dataDir, "acme-account.key")
	raw, err := os.ReadFile(path)
	if err == nil {
		return parseAccountKey(raw)
	}
	if !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	if err := os.MkdirAll(dataDir, 0o700); err != nil {
		return nil, err
	}
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return nil, err
	}
	der, err := x509.MarshalPKCS8PrivateKey(key)
	if err != nil {
		return nil, err
	}
	pemBytes := pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: der})
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		return nil, err
	}
	if _, err := f.Write(pemBytes); err != nil {
		_ = f.Close()
		return nil, err
	}
	if err := f.Close(); err != nil {
		return nil, err
	}
	_ = os.Chmod(path, 0o600)
	return key, nil
}

func parseAccountKey(raw []byte) (crypto.Signer, error) {
	block, _ := pem.Decode(raw)
	if block == nil || block.Type != "PRIVATE KEY" {
		return nil, errors.New("ACME 账户密钥不是 PKCS#8 PEM")
	}
	parsed, err := x509.ParsePKCS8PrivateKey(block.Bytes)
	if err != nil {
		return nil, err
	}
	key, ok := parsed.(*ecdsa.PrivateKey)
	if !ok {
		return nil, fmt.Errorf("ACME 账户密钥类型 %T 不受支持", parsed)
	}
	return key, nil
}

// challengeRecord maps an ACME identifier to its Alidns RR and full TXT name.
func challengeRecord(zone, identifier string) (rr, fqdn string, err error) {
	zone = strings.TrimSuffix(strings.ToLower(strings.TrimSpace(zone)), ".")
	id := strings.TrimSuffix(strings.ToLower(strings.TrimSpace(identifier)), ".")
	if zone == "" || id == "" {
		return "", "", errors.New("DNS Zone 或域名标识为空")
	}
	id = strings.TrimPrefix(id, "*.")
	if id != zone && !strings.HasSuffix(id, "."+zone) {
		return "", "", fmt.Errorf("标识符 %q 不在 DNS Zone %q 内", identifier, zone)
	}
	fqdn = "_acme-challenge." + id
	if id == zone {
		return "_acme-challenge", fqdn, nil
	}
	return strings.TrimSuffix(fqdn, "."+zone), fqdn, nil
}

func addTXTRecords(ctx context.Context, dns sslDNS, zone string, records []txtRecord) ([]string, error) {
	ids := make([]string, 0, len(records))
	for _, rec := range records {
		id, err := dns.AddDomainRecord(ctx, zone, rec.rr, "TXT", rec.value, 600)
		if err != nil {
			cleanupTXTRecords(dns, ids)
			return nil, fmt.Errorf("添加 TXT 记录 %s: %w", rec.fqdn, err)
		}
		ids = append(ids, id)
	}
	return ids, nil
}

// cleanupTXTRecords deletes records with a fresh timeout context and returns
// the number of deletions that failed.
func cleanupTXTRecords(dns sslDNS, ids []string) int {
	if len(ids) == 0 {
		return 0
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	failed := 0
	for _, id := range ids {
		if err := dns.DeleteDomainRecord(ctx, id); err != nil {
			failed++
		}
	}
	return failed
}

func waitForTXT(ctx context.Context, lookup func(context.Context, string) ([]string, error), fqdn, want string, interval time.Duration) error {
	if interval <= 0 {
		interval = 2 * time.Second
	}
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	var lastErr error
	for {
		values, err := lookup(ctx, fqdn)
		if err == nil && slices.Contains(values, want) {
			return nil
		}
		if err != nil {
			lastErr = err
		}
		select {
		case <-ctx.Done():
			if lastErr != nil {
				return fmt.Errorf("等待 TXT 记录 %s 超时: %v", fqdn, lastErr)
			}
			return fmt.Errorf("等待 TXT 记录 %s 超时: %w", fqdn, ctx.Err())
		case <-ticker.C:
		}
	}
}

func queryTXTFromServer(ctx context.Context, fqdn, server string) ([]string, error) {
	resolver := &net.Resolver{
		PreferGo: true,
		Dial: func(ctx context.Context, network, address string) (net.Conn, error) {
			d := net.Dialer{Timeout: 5 * time.Second}
			return d.DialContext(ctx, "udp", net.JoinHostPort(server, "53"))
		},
	}
	qctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	return resolver.LookupTXT(qctx, fqdn)
}

// lookupTXTFromServers queries every authoritative nameserver and returns the
// intersection of their TXT answers, so a record is only reported as ready
// once all nameservers agree on it.
func lookupTXTFromServers(ctx context.Context, fqdn string, servers []string, query txtQueryFunc) ([]string, error) {
	if len(servers) == 0 {
		return nil, errors.New("没有可用的权威 DNS 服务器")
	}
	if query == nil {
		query = queryTXTFromServer
	}
	var intersection []string
	for idx, server := range servers {
		values, err := query(ctx, fqdn, server)
		if err != nil {
			return nil, fmt.Errorf("查询权威 DNS %s: %w", server, err)
		}
		if idx == 0 {
			intersection = append(intersection, values...)
			continue
		}
		next := intersection[:0]
		for _, v := range intersection {
			if slices.Contains(values, v) {
				next = append(next, v)
			}
		}
		intersection = next
	}
	return intersection, nil
}

func (i *acmeIssuer) Issue(ctx context.Context, domains []string) (IssuedCertificate, error) {
	if len(domains) == 0 {
		return IssuedCertificate{}, errors.New("ACME 域名列表为空")
	}
	accountKey, err := loadOrCreateAccountKey(i.cfg.DataDir)
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("加载 ACME 账户密钥: %w", err)
	}
	issueCtx, cancelIssue := context.WithTimeout(ctx, i.cfg.WaitTimeout+i.orderTimeout+time.Minute)
	defer cancelIssue()
	client := &acme.Client{
		Key:          accountKey,
		DirectoryURL: i.cfg.DirectoryURL,
		UserAgent:    i.cfg.UserAgent,
		HTTPClient:   &http.Client{Timeout: 30 * time.Second},
	}
	acct := &acme.Account{}
	if email := strings.TrimSpace(i.cfg.Email); email != "" {
		acct.Contact = []string{"mailto:" + email}
	}
	if _, err := client.Register(issueCtx, acct, acme.AcceptTOS); err != nil && !errors.Is(err, acme.ErrAccountAlreadyExists) {
		return IssuedCertificate{}, fmt.Errorf("注册 ACME 账户: %w", err)
	}

	order, err := client.AuthorizeOrder(issueCtx, acme.DomainIDs(domains...))
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("创建 ACME 订单: %w", err)
	}

	type pendingChallenge struct {
		authzURL string
		chal     *acme.Challenge
		rec      txtRecord
	}
	var pending []pendingChallenge
	for _, authzURL := range order.AuthzURLs {
		authz, err := client.GetAuthorization(issueCtx, authzURL)
		if err != nil {
			return IssuedCertificate{}, fmt.Errorf("获取 ACME 授权 %s: %w", authzURL, err)
		}
		if authz.Status == acme.StatusValid {
			continue
		}
		var chal *acme.Challenge
		for _, ch := range authz.Challenges {
			if ch.Type == "dns-01" {
				chal = ch
				break
			}
		}
		if chal == nil {
			return IssuedCertificate{}, fmt.Errorf("授权 %s 未提供 dns-01 挑战", authz.Identifier.Value)
		}
		value, err := client.DNS01ChallengeRecord(chal.Token)
		if err != nil {
			return IssuedCertificate{}, fmt.Errorf("计算 DNS-01 记录值: %w", err)
		}
		rr, fqdn, err := challengeRecord(i.cfg.Zone, authz.Identifier.Value)
		if err != nil {
			return IssuedCertificate{}, err
		}
		pending = append(pending, pendingChallenge{
			authzURL: authzURL,
			chal:     chal,
			rec:      txtRecord{rr: rr, fqdn: fqdn, value: value},
		})
	}

	records := make([]txtRecord, 0, len(pending))
	for _, p := range pending {
		records = append(records, p.rec)
	}
	recordIDs, err := addTXTRecords(issueCtx, i.dns, i.cfg.Zone, records)
	if err != nil {
		return IssuedCertificate{}, err
	}
	defer func() {
		if failed := cleanupTXTRecords(i.dns, recordIDs); failed > 0 {
			i.log.Warn("清理 ACME TXT 记录部分失败", "failed", failed)
		}
	}()

	if len(records) > 0 {
		servers, err := i.dns.DescribeDomainInfo(issueCtx, i.cfg.Zone)
		if err != nil {
			return IssuedCertificate{}, fmt.Errorf("查询权威 DNS: %w", err)
		}
		waitCtx, cancelWait := context.WithTimeout(issueCtx, i.cfg.WaitTimeout)
		defer cancelWait()
		for _, rec := range records {
			lookup := func(lctx context.Context, fqdn string) ([]string, error) {
				return lookupTXTFromServers(lctx, fqdn, servers, i.queryTXT)
			}
			if err := waitForTXT(waitCtx, lookup, rec.fqdn, rec.value, i.cfg.PollInterval); err != nil {
				return IssuedCertificate{}, err
			}
		}
	}

	orderCtx, cancelOrder := context.WithTimeout(issueCtx, i.orderTimeout)
	defer cancelOrder()
	for _, p := range pending {
		if _, err := client.Accept(orderCtx, p.chal); err != nil {
			return IssuedCertificate{}, fmt.Errorf("接受 ACME 挑战 %s: %w", p.rec.fqdn, err)
		}
	}
	for _, p := range pending {
		if _, err := client.WaitAuthorization(orderCtx, p.authzURL); err != nil {
			return IssuedCertificate{}, fmt.Errorf("ACME 授权验证失败 %s: %w", p.rec.fqdn, err)
		}
	}

	if len(pending) > 0 {
		if _, err := client.WaitOrder(orderCtx, order.URI); err != nil {
			return IssuedCertificate{}, fmt.Errorf("等待 ACME 订单就绪: %w", err)
		}
	}

	certKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("生成证书私钥: %w", err)
	}
	csrDER, err := x509.CreateCertificateRequest(rand.Reader, &x509.CertificateRequest{
		Subject:  pkix.Name{CommonName: domains[0]},
		DNSNames: domains,
	}, certKey)
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("生成 CSR: %w", err)
	}
	derChain, _, err := client.CreateOrderCert(orderCtx, order.FinalizeURL, csrDER, true)
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("完成 ACME 订单: %w", err)
	}
	if len(derChain) == 0 {
		return IssuedCertificate{}, errors.New("ACME 未返回证书")
	}
	leaf, err := x509.ParseCertificate(derChain[0])
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("解析签发的证书: %w", err)
	}
	var certPEM bytes.Buffer
	for _, der := range derChain {
		if err := pem.Encode(&certPEM, &pem.Block{Type: "CERTIFICATE", Bytes: der}); err != nil {
			return IssuedCertificate{}, fmt.Errorf("编码证书 PEM: %w", err)
		}
	}
	keyDER, err := x509.MarshalPKCS8PrivateKey(certKey)
	if err != nil {
		return IssuedCertificate{}, fmt.Errorf("编码证书私钥: %w", err)
	}
	keyPEM := pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: keyDER})
	return IssuedCertificate{
		CertPEM:  certPEM.String(),
		KeyPEM:   string(keyPEM),
		NotAfter: leaf.NotAfter,
		IssuedAt: time.Now().UTC(),
	}, nil
}
