package main

import (
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"
)

// Lead is one contact-form submission persisted as a JSON line.
type Lead struct {
	ID        string `json:"id"`
	CreatedAt string `json:"created_at"`
	Name      string `json:"name"`
	Company   string `json:"company,omitempty"`
	Phone     string `json:"phone,omitempty"`
	Email     string `json:"email,omitempty"`
	Interest  string `json:"interest"`
	Message   string `json:"message"`
}

// LeadStore appends leads to a JSONL file inside the data directory.
type LeadStore struct {
	mu   sync.Mutex
	path string
}

func NewLeadStore(dataDir string) (*LeadStore, error) {
	if err := os.MkdirAll(dataDir, 0o700); err != nil {
		return nil, err
	}
	return &LeadStore{path: filepath.Join(dataDir, "leads.jsonl")}, nil
}

func (s *LeadStore) Append(l Lead) error {
	b, err := json.Marshal(l)
	if err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	f, err := os.OpenFile(s.path, os.O_CREATE|os.O_APPEND|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	defer f.Close()
	if _, err := f.Write(append(b, '\n')); err != nil {
		return err
	}
	return f.Sync()
}

// Path exposes the storage path for logging/diagnostics without exposing contents.
func (s *LeadStore) Path() string { return s.path }

type rateLimiter struct {
	mu     sync.Mutex
	hits   map[string][]time.Time
	limit  int
	window time.Duration
}

func newRateLimiter(limit int, window time.Duration) *rateLimiter {
	return &rateLimiter{hits: make(map[string][]time.Time), limit: limit, window: window}
}

func (rl *rateLimiter) allow(key string) bool {
	now := time.Now()
	cutoff := now.Add(-rl.window)
	rl.mu.Lock()
	defer rl.mu.Unlock()
	if len(rl.hits) > 2048 {
		for k, ts := range rl.hits {
			if len(ts) == 0 || ts[len(ts)-1].Before(cutoff) {
				delete(rl.hits, k)
			}
		}
	}
	recent := rl.hits[key][:0]
	for _, t := range rl.hits[key] {
		if t.After(cutoff) {
			recent = append(recent, t)
		}
	}
	if len(recent) >= rl.limit {
		rl.hits[key] = recent
		return false
	}
	rl.hits[key] = append(recent, now)
	return true
}

type contactRequest struct {
	Name     string `json:"name"`
	Company  string `json:"company"`
	Phone    string `json:"phone"`
	Email    string `json:"email"`
	Interest string `json:"interest"`
	Message  string `json:"message"`
	Consent  bool   `json:"consent"`
	Website  string `json:"website"` // honeypot field; real users leave it empty
}

type apiErrorBody struct {
	OK     bool              `json:"ok"`
	Error  string            `json:"error"`
	Fields map[string]string `json:"fields,omitempty"`
}

var (
	phoneRe = regexp.MustCompile(`^[0-9+() -]+$`)
	emailRe = regexp.MustCompile(`^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$`)
)

func singleLine(s string) string {
	return strings.Join(strings.Fields(s), " ")
}

func multiline(s string) string {
	s = strings.ReplaceAll(s, "\r\n", "\n")
	s = strings.ReplaceAll(s, "\r", "\n")
	s = strings.Map(func(r rune) rune {
		if r == '\n' || r == '\t' {
			return r
		}
		if r < 0x20 || r == 0x7f {
			return -1
		}
		return r
	}, s)
	return strings.TrimSpace(s)
}

func validateContact(req contactRequest, interests []string) (Lead, map[string]string) {
	fields := make(map[string]string)

	name := singleLine(req.Name)
	switch n := utf8.RuneCountInString(name); {
	case n == 0:
		fields["name"] = "请填写您的称呼。"
	case n > 40:
		fields["name"] = "称呼请控制在 40 个字以内。"
	}

	company := singleLine(req.Company)
	if utf8.RuneCountInString(company) > 100 {
		fields["company"] = "公司或机构名称请控制在 100 个字以内。"
	}

	phone := singleLine(req.Phone)
	if phone != "" {
		digits := 0
		for _, r := range phone {
			if r >= '0' && r <= '9' {
				digits++
			}
		}
		if utf8.RuneCountInString(phone) > 24 || !phoneRe.MatchString(phone) || digits < 6 || digits > 20 {
			fields["phone"] = "请填写有效的手机号码或固定电话。"
		}
	}

	email := singleLine(req.Email)
	if email != "" {
		if utf8.RuneCountInString(email) > 120 || !emailRe.MatchString(email) {
			fields["email"] = "请填写有效的电子邮箱地址。"
		}
	}

	if phone == "" && email == "" {
		fields["contact"] = "手机号与邮箱至少填写一项，方便我们与您联系。"
	}

	interest := singleLine(req.Interest)
	if !slices.Contains(interests, interest) {
		fields["interest"] = "请选择想咨询的方向。"
	}

	message := multiline(req.Message)
	switch n := utf8.RuneCountInString(message); {
	case n < 10:
		fields["message"] = "请再详细描述一下您的需求（至少 10 个字）。"
	case n > 2000:
		fields["message"] = "需求描述请控制在 2000 个字以内。"
	}

	if !req.Consent {
		fields["consent"] = "请先阅读并同意《隐私说明》。"
	}

	if len(fields) > 0 {
		return Lead{}, fields
	}

	return Lead{
		CreatedAt: time.Now().Format(time.RFC3339),
		Name:      name,
		Company:   company,
		Phone:     phone,
		Email:     email,
		Interest:  interest,
		Message:   message,
	}, nil
}

func newLeadID(t time.Time) string {
	buf := make([]byte, 3)
	if _, err := rand.Read(buf); err != nil {
		return "XF-" + t.Format("20060102-150405")
	}
	return "XF-" + t.Format("20060102") + "-" + strings.ToUpper(hex.EncodeToString(buf))
}

func clientIP(r *http.Request, trustProxy bool) string {
	host, _, err := net.SplitHostPort(strings.TrimSpace(r.RemoteAddr))
	if err != nil {
		host = strings.TrimSpace(r.RemoteAddr)
	}
	// Only honour forwarding headers when the direct peer is a trusted proxy.
	// Loopback proxies (for example Nginx on the same host) are trusted by default;
	// set -trust-proxy (or XF_TRUST_PROXY=1) for proxies on other hosts or containers.
	fromProxy := trustProxy
	if !fromProxy {
		if ip := net.ParseIP(host); ip != nil && ip.IsLoopback() {
			fromProxy = true
		}
	}
	if fromProxy {
		if xri := strings.TrimSpace(strings.Split(r.Header.Get("X-Real-IP"), ",")[0]); xri != "" {
			if ip := net.ParseIP(xri); ip != nil {
				return ip.String()
			}
		}
		if xff := r.Header.Get("X-Forwarded-For"); xff != "" {
			first := strings.TrimSpace(strings.Split(xff, ",")[0])
			if ip := net.ParseIP(first); ip != nil {
				return ip.String()
			}
		}
	}
	return host
}

func (a *App) handleContact(w http.ResponseWriter, r *http.Request) {
	if !a.limiter.allow(clientIP(r, a.cfg.TrustProxy)) {
		w.Header().Set("Retry-After", "60")
		writeJSON(w, http.StatusTooManyRequests, apiErrorBody{OK: false, Error: "提交过于频繁，请稍后再试。"})
		return
	}

	r.Body = http.MaxBytesReader(w, r.Body, 16<<10)
	dec := json.NewDecoder(r.Body)
	dec.DisallowUnknownFields()

	var req contactRequest
	if err := dec.Decode(&req); err != nil {
		var maxErr *http.MaxBytesError
		if errors.As(err, &maxErr) {
			writeJSON(w, http.StatusRequestEntityTooLarge, apiErrorBody{OK: false, Error: "提交内容过长，请精简后重试。"})
			return
		}
		writeJSON(w, http.StatusBadRequest, apiErrorBody{OK: false, Error: "请求格式有误，请刷新页面后重试。"})
		return
	}
	if err := dec.Decode(&struct{}{}); !errors.Is(err, io.EOF) {
		writeJSON(w, http.StatusBadRequest, apiErrorBody{OK: false, Error: "请求格式有误，请刷新页面后重试。"})
		return
	}

	now := time.Now()
	// Honeypot triggered: pretend success so bots do not learn the trap.
	if strings.TrimSpace(req.Website) != "" {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "id": newLeadID(now)})
		return
	}

	lead, fieldErrs := validateContact(req, a.interests)
	if len(fieldErrs) > 0 {
		writeJSON(w, http.StatusUnprocessableEntity, apiErrorBody{
			OK:     false,
			Error:  "请检查表单中标出的内容。",
			Fields: fieldErrs,
		})
		return
	}

	lead.ID = newLeadID(now)
	if err := a.store.Append(lead); err != nil {
		a.log.Error("保存留言失败", "err", err)
		writeJSON(w, http.StatusInternalServerError, apiErrorBody{OK: false, Error: "留言暂时无法保存，请稍后重试。"})
		return
	}
	a.log.Info("收到新的项目咨询", "id", lead.ID, "interest", lead.Interest)
	writeJSON(w, http.StatusOK, map[string]any{"ok": true, "id": lead.ID})
}
