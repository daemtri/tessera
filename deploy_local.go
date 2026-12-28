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
	dataDir    string
	renameFile func(oldPath, newPath string) error
}

func newLocalDeployer(dataDir string) *localDeployer {
	if dataDir == "" {
		dataDir = "data"
	}
	return &localDeployer{dataDir: dataDir, renameFile: os.Rename}
}

func (d *localDeployer) certDir(target SSLCertTarget) string {
	return filepath.Join(d.dataDir, "certs", target.SiteID, target.Name)
}

func localCertFingerprint(certPEM string) string {
	sum := sha256.Sum256([]byte(certPEM))
	return "local:" + hex.EncodeToString(sum[:])
}

func (d *localDeployer) rename(oldPath, newPath string) error {
	if d.renameFile != nil {
		return d.renameFile(oldPath, newPath)
	}
	return os.Rename(oldPath, newPath)
}

func writeCertTempFile(dir, prefix string, data []byte, mode os.FileMode) (string, error) {
	tmp, err := os.CreateTemp(dir, prefix)
	if err != nil {
		return "", err
	}
	name := tmp.Name()
	cleanup := func() {
		_ = tmp.Close()
		_ = os.Remove(name)
	}
	if err := tmp.Chmod(mode); err != nil {
		cleanup()
		return "", err
	}
	if _, err := tmp.Write(data); err != nil {
		cleanup()
		return "", err
	}
	if err := tmp.Sync(); err != nil {
		cleanup()
		return "", err
	}
	if err := tmp.Close(); err != nil {
		_ = os.Remove(name)
		return "", err
	}
	return name, nil
}

func (d *localDeployer) backupExisting(path string) (string, error) {
	if _, err := os.Lstat(path); errors.Is(err, os.ErrNotExist) {
		return "", nil
	} else if err != nil {
		return "", err
	}
	dir := filepath.Dir(path)
	tmp, err := os.CreateTemp(dir, ".cert-old-*")
	if err != nil {
		return "", err
	}
	backup := tmp.Name()
	_ = tmp.Close()
	_ = os.Remove(backup)
	if err := d.rename(path, backup); err != nil {
		return "", err
	}
	return backup, nil
}

func (d *localDeployer) restore(path, backup string) {
	_ = os.Remove(path)
	if backup != "" {
		_ = d.rename(backup, path)
	}
}

func removeIfExists(path string) {
	if path != "" {
		_ = os.Remove(path)
	}
}

func (d *localDeployer) Provision(ctx context.Context, target SSLCertTarget, issued IssuedCertificate) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	dir := d.certDir(target)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return "", fmt.Errorf("创建本地证书目录 %s: %w", dir, err)
	}
	if err := os.Chmod(dir, 0o700); err != nil {
		return "", fmt.Errorf("设置本地证书目录权限 %s: %w", dir, err)
	}
	certTmp, err := writeCertTempFile(dir, ".cert-fullchain-*", []byte(issued.CertPEM), 0o644)
	if err != nil {
		return "", fmt.Errorf("写入本地证书临时 fullchain.pem: %w", err)
	}
	defer removeIfExists(certTmp)
	keyTmp, err := writeCertTempFile(dir, ".cert-privkey-*", []byte(issued.KeyPEM), 0o600)
	if err != nil {
		return "", fmt.Errorf("写入本地证书临时 privkey.pem: %w", err)
	}
	defer removeIfExists(keyTmp)

	certPath := filepath.Join(dir, "fullchain.pem")
	keyPath := filepath.Join(dir, "privkey.pem")
	backupCert, err := d.backupExisting(certPath)
	if err != nil {
		return "", fmt.Errorf("备份本地证书 fullchain.pem: %w", err)
	}
	backupKey, err := d.backupExisting(keyPath)
	if err != nil {
		if backupCert != "" {
			_ = d.rename(backupCert, certPath)
		}
		return "", fmt.Errorf("备份本地证书 privkey.pem: %w", err)
	}
	rollback := func() {
		d.restore(certPath, backupCert)
		d.restore(keyPath, backupKey)
	}
	if err := d.rename(certTmp, certPath); err != nil {
		rollback()
		return "", fmt.Errorf("替换本地证书 fullchain.pem: %w", err)
	}
	certTmp = ""
	if err := d.rename(keyTmp, keyPath); err != nil {
		rollback()
		return "", fmt.Errorf("替换本地证书 privkey.pem: %w", err)
	}
	keyTmp = ""
	removeIfExists(backupCert)
	removeIfExists(backupKey)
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
