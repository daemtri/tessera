package main

import (
	"context"
	"embed"
	"errors"
	"flag"
	"fmt"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"
)

// web embeds all templates and static assets into the binary.
//
//go:embed web
var webFS embed.FS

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
		dataDir     = flag.String("data", envOr("XF_DATA_DIR", "data"), "留言数据保存目录")
		baseURL     = flag.String("base-url", envOr("XF_BASE_URL", ""), "站点对外访问地址，例如 https://www.example.com（用于 canonical、sitemap）")
		trustProxy  = flag.Bool("trust-proxy", envBool("XF_TRUST_PROXY"), "信任反向代理的 X-Real-IP / X-Forwarded-For（同机回环代理默认信任）")
		showVersion = flag.Bool("version", false, "打印版本号后退出")
	)
	flag.Parse()

	if *showVersion {
		fmt.Printf("xinfu-site %s\n", version)
		return
	}

	logger := slog.New(slog.NewTextHandler(os.Stdout, &slog.HandlerOptions{Level: slog.LevelInfo}))
	app, err := NewApp(webFS, Config{
		DataDir:    *dataDir,
		BaseURL:    *baseURL,
		Version:    version,
		TrustProxy: *trustProxy,
		Logger:     logger,
	})
	if err != nil {
		logger.Error("初始化失败", "err", err)
		os.Exit(1)
	}

	srv := &http.Server{
		Addr:              *addr,
		Handler:           app.Handler(),
		ReadHeaderTimeout: 5 * time.Second,
		ReadTimeout:       20 * time.Second,
		WriteTimeout:      40 * time.Second,
		IdleTimeout:       90 * time.Second,
	}

	errCh := make(chan error, 1)
	go func() {
		logger.Info("馨抚科技官网已启动",
			"addr", *addr,
			"version", version,
			"asset_version", app.AssetVersion(),
			"data_dir", *dataDir,
		)
		errCh <- srv.ListenAndServe()
	}()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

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
	}
}
