package main

import (
	"bytes"
	"errors"
	"fmt"
	"html/template"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strings"
)

func runtimeTemplateListingKey(siteDir string) string {
	return "<templates-list>:" + filepath.Clean(siteDir)
}

func runtimeTemplateListingSnapshot(siteDir string) string {
	dir := filepath.Join(siteDir, "templates")
	info, err := os.Lstat(dir)
	if errors.Is(err, os.ErrNotExist) {
		return "missing"
	}
	if err != nil {
		return "error"
	}
	if info.Mode()&os.ModeSymlink != 0 {
		return "symlink"
	}
	if !info.IsDir() {
		return "not-directory"
	}
	var entries []string
	walkErr := filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(dir, p)
		if err != nil {
			return err
		}
		entries = append(entries, filepath.ToSlash(rel))
		return nil
	})
	if walkErr != nil {
		return "error"
	}
	sort.Strings(entries)
	return "list:" + strings.Join(entries, "\x1f")
}

func listTemplateFiles(siteDir string) []string {
	dir := filepath.Join(siteDir, "templates")
	info, err := os.Stat(dir)
	if err != nil || !info.IsDir() {
		return nil
	}
	var files []string
	_ = filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return nil
		}
		if d.IsDir() {
			return nil
		}
		if strings.HasSuffix(strings.ToLower(d.Name()), ".html") {
			files = append(files, p)
		}
		return nil
	})
	sort.Strings(files)
	return files
}

func loadSiteTemplates(siteDir string) (*template.Template, []string, error) {
	dir := filepath.Join(siteDir, "templates")
	info, err := os.Stat(dir)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil, nil
	}
	if err != nil {
		return nil, nil, err
	}
	if !info.IsDir() {
		return nil, nil, fmt.Errorf("模板路径不是目录: %s", dir)
	}
	var files []string
	var walkErr error
	err = filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		rel, err := filepath.Rel(dir, p)
		if err != nil {
			return err
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		if !info.Mode().IsRegular() || !strings.HasSuffix(strings.ToLower(d.Name()), ".html") {
			walkErr = fmt.Errorf("模板目录只允许普通 .html 文件: %s", filepath.ToSlash(rel))
			return filepath.SkipAll
		}
		files = append(files, p)
		return nil
	})
	sort.Strings(files)
	if walkErr != nil {
		return nil, files, walkErr
	}
	if err != nil {
		return nil, files, err
	}
	if len(files) == 0 {
		return nil, nil, nil
	}
	tpl, err := template.New("site").ParseFiles(files...)
	if err != nil {
		return nil, files, err
	}
	return tpl, files, nil
}

func renderSiteTemplate(tpl *template.Template, name string, data map[string]any) ([]byte, error) {
	if tpl == nil {
		return nil, errors.New("站点没有可用模板")
	}
	if name == "" || !strings.HasSuffix(name, ".html") || strings.ContainsAny(name, "/\\\x00") || name == ".." || filepath.Base(name) != name {
		return nil, fmt.Errorf("模板名无效: %q", name)
	}
	var buf bytes.Buffer
	if err := tpl.ExecuteTemplate(&buf, name, data); err != nil {
		return nil, err
	}
	return buf.Bytes(), nil
}
