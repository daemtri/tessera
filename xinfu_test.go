package main

import (
	"net/http"
	"path/filepath"
	"strings"
	"testing"
)

func generatedXinfuServer(t *testing.T) http.Handler {
	t.Helper()
	root := t.TempDir()
	siteDir := filepath.Join(root, "guizhouxinfu")
	if err := generateSite(filepath.Join("sites", "guizhouxinfu"), siteDir); err != nil {
		t.Fatalf("generateSite xinfu: %v", err)
	}
	return newTestServer(t, root).Handler()
}

func TestXinfuPagesAndRoutes(t *testing.T) {
	h := generatedXinfuServer(t)
	cases := []struct {
		path      string
		want      []string
		forbidden []string
	}{
		{"/", []string{"黔ICP备2026025921号-1", `class="page-home"`, "馨抚科技 · 让技术有温度"}, nil},
		{"/services", []string{`class="page-services"`, "服务矩阵"}, nil},
		{"/about", []string{`class="page-about"`, "关于我们", "91520102MAKRN3DA6F"}, nil},
		{"/scope", []string{`class="page-scope"`, "经营范围"}, nil},
		{"/contact", []string{`class="page-contact"`, "提交成功", "1 年", "自动删除", "保存"}, []string{"不会保存", "不保存留言", "仅用于提交时的即时校验", "不会用于后续联系", "会尽快与您联系", "已记录"}},
		{"/privacy", []string{`class="page-privacy"`, "办公地址", "负责人", "1 年", "到期自动删除", "查阅", "更正", "删除", "保存期限"}, []string{"提交项目咨询或隐私请求", "通过联系页面", "通过本网站", "不会保存", "不保存留言", "仅用于提交时的即时校验"}},
	}
	for _, tc := range cases {
		rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", tc.path, nil)
		if rec.Code != http.StatusOK {
			t.Fatalf("GET %s => %d %q", tc.path, rec.Code, rec.Body.String())
		}
		if ct := rec.Header().Get("Content-Type"); !strings.Contains(ct, "text/html") {
			t.Fatalf("GET %s content-type = %q", tc.path, ct)
		}
		if cc := rec.Header().Get("Cache-Control"); cc != "no-cache" {
			t.Fatalf("GET %s cache-control = %q", tc.path, cc)
		}
		body := rec.Body.String()
		for _, want := range tc.want {
			if !strings.Contains(body, want) {
				t.Fatalf("GET %s missing %q:\n%s", tc.path, want, body)
			}
		}
		for _, bad := range tc.forbidden {
			if strings.Contains(body, bad) {
				t.Fatalf("GET %s contains forbidden %q", tc.path, bad)
			}
		}
		for _, bad := range []string{"不会保存", "不保存留言", "仅用于提交时的即时校验", "不会用于后续联系"} {
			if strings.Contains(body, bad) {
				t.Fatalf("GET %s still contains old non-persistent copy %q", tc.path, bad)
			}
		}
	}

	rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", "/nope", nil)
	if rec.Code != http.StatusNotFound || !strings.Contains(rec.Body.String(), "notfound-code") {
		t.Fatalf("GET /nope => %d %q", rec.Code, rec.Body.String())
	}
	if cc := rec.Header().Get("Cache-Control"); cc != "no-cache" {
		t.Fatalf("GET /nope cache-control = %q", cc)
	}
	if rec = doRequest(h, http.MethodHead, "guizhouxinfu.com", "/nope", nil); rec.Code != http.StatusNotFound || rec.Body.Len() != 0 {
		t.Fatalf("HEAD /nope => %d len=%d", rec.Code, rec.Body.Len())
	}

	rec = doRequest(h, http.MethodGet, "guizhouxinfu.com", "/sitemap.xml", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /sitemap.xml => %d", rec.Code)
	}
	if ct := rec.Header().Get("Content-Type"); ct != "application/xml; charset=utf-8" {
		t.Fatalf("sitemap content-type = %q", ct)
	}
	sitemap := rec.Body.String()
	for _, p := range []string{"/", "/services", "/about", "/scope", "/contact", "/privacy"} {
		if !strings.Contains(sitemap, "https://guizhouxinfu.com"+p+"</loc>") {
			t.Fatalf("sitemap missing path %q:\n%s", p, sitemap)
		}
	}
	if strings.Contains(sitemap, "/404") || strings.Contains(sitemap, "/api") {
		t.Fatalf("sitemap should not contain /404 or /api:\n%s", sitemap)
	}

	rec = doRequest(h, http.MethodGet, "guizhouxinfu.com", "/robots.txt", nil)
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /robots.txt => %d", rec.Code)
	}
	robots := rec.Body.String()
	for _, want := range []string{"User-agent: *", "Disallow: /api/", "Sitemap: https://guizhouxinfu.com/sitemap.xml"} {
		if !strings.Contains(robots, want) {
			t.Fatalf("robots missing %q:\n%s", want, robots)
		}
	}

	rec = doRequest(h, http.MethodGet, "guizhouxinfu.com", "/static/css/site.css", nil)
	if rec.Code != http.StatusOK || rec.Header().Get("Cache-Control") != "public, max-age=31536000, immutable" {
		t.Fatalf("css => %d cache=%q", rec.Code, rec.Header().Get("Cache-Control"))
	}
	for _, target := range []string{"/index.js", "/lib/contact.js", "/lib/pages.js", "/lib/site-data.js", "/templates/home.html", "/templates/privacy.html", "/site.toml", "/site.json", "/static/"} {
		if rec := doRequest(h, http.MethodGet, "guizhouxinfu.com", target, nil); rec.Code != http.StatusNotFound {
			t.Fatalf("GET %s => %d, want 404", target, rec.Code)
		}
	}
}
