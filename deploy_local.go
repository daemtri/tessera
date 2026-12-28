package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"os"
	"path/filepath"
)

type localDeployer struct {
	dataDir string
}

func newLocalDeployer(dataDir string) *localDeployer {
	if dataDir == "" {
		dataDir = "data"
	}
	return &localDeployer{dataDir: dataDir}
}

func (d *localDeployer) certDir(target SSLCertTarget) string {
	return filepath.Join(d.dataDir, "certs", target.SiteID, target.Name)
}

func localCertFingerprint(certPEM string) string {
	sum := sha256.Sum256([]byte(certPEM))
	return "local:" + hex.EncodeToString(sum[:])
}

func writeFileAtomic(path string, data []byte, mode os.FileMode) error {
	dir := filepath.Dir(path)
	tmp, err := os.CreateTemp(dir, ".cert-*.tmp")
	if err != nil {
		return err
	}
	tmpName := tmp.Name()
	cleanup := func() {
		_ = tmp.Close()
		_ = os.Remove(tmpName)
	}
	if err := tmp.Chmod(mode); err != nil {
		cleanup()
		return err
	}
	if _, err := tmp.Write(data); err != nil {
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

func (d *localDeployer) Provision(ctx context.Context, target SSLCertTarget, issued IssuedCertificate) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	dir := d.certDir(target)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return "", fmt.Errorf("创建本地证书目录 %s: %w", dir, err)
	}
	if err := writeFileAtomic(filepath.Join(dir, "fullchain.pem"), []byte(issued.CertPEM), 0o644); err != nil {
		return "", fmt.Errorf("写入本地证书 fullchain.pem: %w", err)
	}
	if err := writeFileAtomic(filepath.Join(dir, "privkey.pem"), []byte(issued.KeyPEM), 0o600); err != nil {
		return "", fmt.Errorf("写入本地证书 privkey.pem: %w", err)
	}
	return localCertFingerprint(issued.CertPEM), nil
}

func (d *localDeployer) Validate(ctx context.Context, target SSLCertTarget, certID string) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	dir := d.certDir(target)
	rawCert, err := os.ReadFile(filepath.Join(dir, "fullchain.pem"))
	if err != nil {
		return fmt.Errorf("读取本地证书完整链失败: %w", err)
	}
	if got := localCertFingerprint(string(rawCert)); got != certID {
		return fmt.Errorf("本地证书指纹不匹配（当前 %s，期望 %s）", got, certID)
	}
	info, err := os.Stat(filepath.Join(dir, "privkey.pem"))
	if err != nil {
		return fmt.Errorf("读取本地证书私钥失败: %w", err)
	}
	if !info.Mode().IsRegular() || info.Size() == 0 {
		return errors.New("本地证书私钥不是非空普通文件")
	}
	return nil
}

func (d *localDeployer) Sync(ctx context.Context, target SSLCertTarget, certID, previousID string, otherTargetUses func(string) bool) error {
	return d.Validate(ctx, target, certID)
}
