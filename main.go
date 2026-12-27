package main

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"
	"time"
)

// version can be overridden at build time with -ldflags "-X main.version=1.0.0".
var version = "dev"

func envOr(key, fallback string) string {
	if v := strings.TrimSpace(os.Getenv(key)); v != "" {
		return v
	}
	return fallback
}

func envBool(key string) bool {
	switch strings.ToLower(strings.TrimSpace(os.Getenv(key))) {
	case "1", "true", "yes", "on":
		return true
	}
	return false
}

func main() {
	var (
		addr        = flag.String("addr", envOr("XF_ADDR", ":8080"), "HTTP 监听地址，例如 :8080")
		dataDir     = flag.String("data", envOr("XF_DATA_DIR", "data"), "自动 SSL 数据目录（保存证书状态与 ACME 账户密钥）")
		baseURL     = flag.String("base-url", envOr("XF_BASE_URL", ""), "站点对外访问地址，例如 https://www.example.com（HTTP→HTTPS 重定向使用）")
		trustProxy  = flag.Bool("trust-proxy", envBool("XF_TRUST_PROXY"), "信任反向代理头（保留兼容）")
		showVersion = flag.Bool("version", false, "打印版本号后退出")

		generate   = flag.String("generate", "", "生成静态站点：站点源目录（如 sites/guizhouxinfu）")
		outDir     = flag.String("out", "", "生成静态站点：输出目录")
		sitesDir   = flag.String("sites-dir", envOr("XF_SITES_DIR", ""), "站点根目录（覆盖 config.toml 的 [sites].root）")
		configPath = flag.String("config", envOr("XF_CONFIG", ""), "应用配置文件路径（默认读取可执行文件同目录 config.toml）")

		sslDomain        = flag.String("ssl-domain", envOr("XF_SSL_DOMAIN", ""), "旧版兼容：自动 SSL 主域名，例如 guizhouxinfu.com（无 config.toml 时生效）")
		sslEmail         = flag.String("ssl-email", envOr("XF_SSL_EMAIL", ""), "旧版兼容：Let's Encrypt 账户联系邮箱（可选）")
		albListenerID    = flag.String("alb-listener-id", envOr("XF_ALB_LISTENER_ID", ""), "旧版兼容：需要更新默认证书的 ALB HTTPS 监听 ID")
		sslRegion        = flag.String("ssl-region", envOr("XF_SSL_REGION", "cn-hangzhou"), "旧版兼容：阿里云地域")
		sslACMEDirectory = flag.String("ssl-acme-directory", envOr("XF_SSL_ACME_DIRECTORY", ""), "旧版兼容：ACME 目录地址（默认 Let's Encrypt 生产环境）")
	)
	flag.Parse()

	if *showVersion {
		fmt.Printf("xinfu-site %s\n", version)
		return
	}

	if strings.TrimSpace(*generate) != "" {
		if strings.TrimSpace(*outDir) == "" {
			fmt.Fprintln(os.Stderr, "使用 -generate 时必须同时指定 -out <输出目录>")
			os.Exit(1)
		}
		if err := generateSite(*generate, *outDir); err != nil {
			fmt.Fprintf(os.Stderr, "生成站点失败: %v\n", err)
			os.Exit(1)
		}
		return
	}

	logger := slog.New(slog.NewTextHandler(os.Stdout, &slog.HandlerOptions{Level: slog.LevelInfo}))

	normalizedBaseURL, err := normalizeBaseURL(*baseURL)
	if err != nil {
		logger.Error("base-url 无效", "base_url", *baseURL, "err", err)
		os.Exit(1)
	}

	exePath, exeErr := os.Executable()
	if exeErr != nil {
		logger.Warn("获取可执行文件路径失败，无法自动发现 config.toml", "err", exeErr)
	}

	if err := os.MkdirAll(*dataDir, 0o700); err != nil {
		logger.Error("创建数据目录失败", "data_dir", *dataDir, "err", err)
		os.Exit(1)
	}

	var sslMgr *sslManager
	sslCfg, sslSource, sslErr := resolveSSLConfig(SSLStartupOptions{
		ExplicitConfigPath: *configPath,
		ExecutablePath:     exePath,
		LegacyDomain:       *sslDomain,
		Email:              *sslEmail,
		ListenerID:         *albListenerID,
		Region:             *sslRegion,
		ACMEDirectory:      *sslACMEDirectory,
		DataDir:            *dataDir,
		Version:            version,
	})
	if sslErr != nil {
		logger.Error("加载 SSL 配置失败，跳过自动 SSL", "err", sslErr)
	} else if len(sslCfg.Certificates) > 0 {
		if sslSource == "config" && strings.TrimSpace(*sslDomain) != "" {
			logger.Warn("已加载 config.toml，忽略 -ssl-domain 等旧 SSL 参数")
		}
		ak := strings.TrimSpace(os.Getenv("ALIBABA_CLOUD_ACCESS_KEY_ID"))
		sk := strings.TrimSpace(os.Getenv("ALIBABA_CLOUD_ACCESS_KEY_SECRET"))
		if ak == "" || sk == "" {
			logger.Error("自动 SSL 需要 ALIBABA_CLOUD_ACCESS_KEY_ID 和 ALIBABA_CLOUD_ACCESS_KEY_SECRET，已跳过自动 SSL")
		} else {
			aliyun := NewAliyunClient(ak, sk, sslCfg.Region)
			issuer, err := newACMEIssuer(ACMEConfig{
				DirectoryURL: sslCfg.ACMEDirectory,
				Email:        sslCfg.Email,
				DataDir:      *dataDir,
				UserAgent:    "xinfu-site/" + version,
			}, aliyun, logger)
			if err != nil {
				logger.Error("初始化自动 SSL 失败，已跳过自动 SSL", "err", err)
			} else {
				sslMgr = newSSLManager(sslCfg, logger, issuer, aliyun, aliyun)
			}
		}
	}

	sitesRoot, sitesErr := resolveSitesRoot(*configPath, exePath, *sitesDir)
	if sitesErr != nil {
		logger.Error("解析站点根目录配置失败，使用默认站点根目录", "err", sitesErr)
		if exeErr == nil && strings.TrimSpace(exePath) != "" {
			sitesRoot = filepath.Join(filepath.Dir(exePath), "sites")
		} else {
			sitesRoot = "sites"
		}
	}
	siteServer := NewSiteServer(ServerConfig{
		BaseURL:    normalizedBaseURL,
		TrustProxy: *trustProxy,
		Version:    version,
		SitesRoot:  sitesRoot,
		Logger:     logger,
	})

	srv := &http.Server{
		Addr:              *addr,
		Handler:           siteServer.Handler(),
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       20 * time.Second,
		WriteTimeout:      40 * time.Second,
		IdleTimeout:       90 * time.Second,
	}

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	if sslMgr != nil {
		go sslMgr.Run(ctx)
	}

	errCh := make(chan error, 1)
	go func() {
		logger.Info("静态站点服务已启动",
			"addr", *addr,
			"version", version,
			"sites_root", sitesRoot,
			"data_dir", *dataDir,
		)
		errCh <- srv.ListenAndServe()
	}()

	select {
	case err := <-errCh:
		if err != nil && !errors.Is(err, http.ErrServerClosed) {
			logger.Error("服务异常退出", "err", err)
			os.Exit(1)
		}
	case <-ctx.Done():
		logger.Info("正在优雅关闭服务")
		shutdownCtx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		if err := srv.Shutdown(shutdownCtx); err != nil {
			logger.Error("优雅关闭超时", "err", err)
		}
		siteServer.Stop()
	}
}
