package middleware

import (
	"bytes"
	"context"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"golang.org/x/time/rate"
)

// ─── Fix #7: request log carries no secrets ──────────────────────────────────

func TestMaskPath(t *testing.T) {
	const tok = "q3Zr8bV0kT1mXw5Ls7uYpA9cEhJdNfGi2oRtUvBxCzM"
	cases := []struct{ in, want string }{
		{"/s/" + tok, "/s/{token}"},
		{"/download/" + tok, "/download/{token}"},
		{"/media/" + tok, "/media/{token}"},
		{"/office/documents/" + tok, "/office/documents/{token}"},
		{"/office/documents/callback", "/office/documents/callback"},
		{"/api/v1/public/shares/" + tok, "/api/v1/public/shares/{token}"},
		{"/api/v1/public/shares/" + tok + "/unlock", "/api/v1/public/shares/{token}/unlock"},
		{"/api/v1/public/shares/" + tok + "/entries", "/api/v1/public/shares/{token}/entries"},
		// Short tokens on known routes are masked as well.
		{"/s/abc", "/s/{token}"},
		// Unknown route, but an opaque long segment: masked by the safety net.
		{"/something/new/" + tok, "/something/new/{token}"},
		// Ordinary paths and UUID ids stay readable.
		{"/api/v1/auth/login", "/api/v1/auth/login"},
		{"/api/v1/sync-roots/0b0c6a63-0f1c-4a8e-9f3a-8d9a2d2e7b11/files", "/api/v1/sync-roots/0b0c6a63-0f1c-4a8e-9f3a-8d9a2d2e7b11/files"},
		{"/healthz", "/healthz"},
		// A query that slipped into the path is cut off.
		{"/password-reset?token=" + tok, "/password-reset"},
	}
	for _, c := range cases {
		if got := MaskPath(c.in); got != c.want {
			t.Errorf("MaskPath(%q) = %q, want %q", c.in, got, c.want)
		}
	}
}

type recHandler struct {
	mu   sync.Mutex
	buf  bytes.Buffer
	text slog.Handler
}

func newRecHandler() *recHandler {
	h := &recHandler{}
	h.text = slog.NewTextHandler(&h.buf, &slog.HandlerOptions{Level: slog.LevelDebug})
	return h
}
func (h *recHandler) Enabled(ctx context.Context, l slog.Level) bool { return h.text.Enabled(ctx, l) }
func (h *recHandler) Handle(ctx context.Context, r slog.Record) error {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.text.Handle(ctx, r)
}
func (h *recHandler) WithAttrs(a []slog.Attr) slog.Handler { return h }
func (h *recHandler) WithGroup(string) slog.Handler        { return h }
func (h *recHandler) String() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.buf.String()
}

// The request log must contain neither the query string (reset, invite,
// e-mail-change and callback tokens) nor path tokens.
func TestRequestLogger_NeverLogsQueryOrPathTokens(t *testing.T) {
	rec := newRecHandler()
	prev := slog.Default()
	slog.SetDefault(slog.New(rec))
	t.Cleanup(func() { slog.SetDefault(prev) })

	h := RequestLogger(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusTeapot)
	}))

	const secret = "SUPERSECRETTOKENVALUE0123456789abcdef"
	for _, target := range []string{
		"/password-reset?token=" + secret,
		"/api/v1/office?callback=" + secret,
		"/s/" + secret,
		"/download/" + secret + "?x=1",
		"/media/" + secret,
		"/office/documents/" + secret,
		"/api/v1/public/shares/" + secret + "/download",
	} {
		h.ServeHTTP(httptest.NewRecorder(), httptest.NewRequest(http.MethodGet, target, nil))
	}

	out := rec.String()
	if strings.Contains(out, secret) {
		t.Fatalf("request log leaks a token:\n%s", out)
	}
	if strings.Contains(out, "token=") || strings.Contains(out, "?") {
		t.Fatalf("request log carries a query string:\n%s", out)
	}
	if !strings.Contains(out, "status=418") || !strings.Contains(out, "path=/s/{token}") {
		t.Fatalf("request log lacks status/masked path:\n%s", out)
	}
}

// ─── Fix #9: JSON bodies are capped ──────────────────────────────────────────

func echoLen(t *testing.T) (http.Handler, *int, *error) {
	t.Helper()
	var n int
	var rerr error
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		b, err := io.ReadAll(r.Body)
		n, rerr = len(b), err
		if err != nil {
			http.Error(w, "read failed", http.StatusBadRequest)
			return
		}
		w.WriteHeader(http.StatusOK)
	}), &n, &rerr
}

func TestBodyLimit_CapsAuthAndJSONRoutes(t *testing.T) {
	next, _, _ := echoLen(t)
	h := BodyLimit(next)

	cases := []struct {
		name   string
		method string
		path   string
		size   int64
		want   int
	}{
		{"login under the auth limit", http.MethodPost, "/api/v1/auth/login", AuthBodyLimit, http.StatusOK},
		{"login over the auth limit", http.MethodPost, "/api/v1/auth/login", AuthBodyLimit + 1, http.StatusRequestEntityTooLarge},
		{"setup over the auth limit", http.MethodPost, "/api/v1/setup", AuthBodyLimit + 1, http.StatusRequestEntityTooLarge},
		{"share unlock over the auth limit", http.MethodPost, "/api/v1/public/shares/abc/unlock", AuthBodyLimit + 1, http.StatusRequestEntityTooLarge},
		{"json route under 1 MiB", http.MethodPost, "/api/v1/sync-roots/r/directories", JSONBodyLimit, http.StatusOK},
		{"json route over 1 MiB", http.MethodPost, "/api/v1/sync-roots/r/directories", JSONBodyLimit + 1, http.StatusRequestEntityTooLarge},
		{"patch over 1 MiB", http.MethodPatch, "/api/v1/sync-roots/r/files", JSONBodyLimit + 1, http.StatusRequestEntityTooLarge},
		{"admin json over 1 MiB", http.MethodPost, "/api/v1/admin/users", JSONBodyLimit + 1, http.StatusRequestEntityTooLarge},
		{"office callback over 1 MiB", http.MethodPost, "/office/documents/callback", JSONBodyLimit + 1, http.StatusRequestEntityTooLarge},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			r := httptest.NewRequest(c.method, c.path, bytes.NewReader(make([]byte, c.size)))
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != c.want {
				t.Fatalf("status = %d, want %d", w.Code, c.want)
			}
		})
	}
}

// A body that does not announce its length (chunked) is cut off at the same
// ceiling while it is read.
func TestBodyLimit_CutsOffUndeclaredBodies(t *testing.T) {
	next, n, rerr := echoLen(t)
	r := httptest.NewRequest(http.MethodPost, "/api/v1/auth/login", io.NopCloser(io.LimitReader(zeroReader{}, 10<<20)))
	r.ContentLength = -1
	w := httptest.NewRecorder()
	BodyLimit(next).ServeHTTP(w, r)
	if *rerr == nil {
		t.Fatalf("read %d bytes of an unbounded body without error", *n)
	}
	if int64(*n) > AuthBodyLimit {
		t.Fatalf("handler saw %d bytes, ceiling is %d", *n, AuthBodyLimit)
	}
}

type zeroReader struct{}

func (zeroReader) Read(p []byte) (int, error) { return len(p), nil }

// File content and delta plans enforce their own limits and must not be capped
// at the JSON ceiling.
func TestBodyLimit_LeavesFileContentRoutesAlone(t *testing.T) {
	next, _, _ := echoLen(t)
	h := BodyLimit(next)
	big := JSONBodyLimit + 4096
	for _, c := range []struct{ method, path string }{
		{http.MethodPut, "/api/v1/sync-roots/r/files"},
		{http.MethodPut, "/api/v1/sync-roots/r/uploads/u/chunks/0"},
		{http.MethodPost, "/api/v1/sync-roots/r/files/delta/apply"},
		{http.MethodPost, "/api/v1/shared-mounts/s/files"},
		{http.MethodPut, "/api/v1/shared-mounts/s/files"},
		{http.MethodPut, "/api/v1/auth/avatar"},
	} {
		r := httptest.NewRequest(c.method, c.path, bytes.NewReader(make([]byte, big)))
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		if w.Code != http.StatusOK {
			t.Errorf("%s %s: status = %d, want 200 (own limit applies)", c.method, c.path, w.Code)
		}
	}
	// The same paths with other verbs are plain JSON routes.
	r := httptest.NewRequest(http.MethodPatch, "/api/v1/sync-roots/r/files", bytes.NewReader(make([]byte, big)))
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code != http.StatusRequestEntityTooLarge {
		t.Errorf("PATCH files: status = %d, want 413", w.Code)
	}
}

// ─── Fix #22: IPv6 callers share one bucket per /64 ──────────────────────────

func TestRateLimitKey(t *testing.T) {
	cases := []struct{ in, want string }{
		{"203.0.113.7", "203.0.113.7"},
		{"2001:db8:1:2:aaaa:bbbb:cccc:dddd", "2001:db8:1:2::/64"},
		{"2001:db8:1:2:1111:2222:3333:4444", "2001:db8:1:2::/64"},
		{"2001:db8:1:3::1", "2001:db8:1:3::/64"},
		{"::ffff:203.0.113.7", "::ffff:203.0.113.7"}, // v4-mapped stays an IPv4 key
		{"not-an-ip", "not-an-ip"},
	}
	for _, c := range cases {
		if got := rateLimitKey(c.in); got != c.want {
			t.Errorf("rateLimitKey(%q) = %q, want %q", c.in, got, c.want)
		}
	}
}

func TestRateLimiter_Middleware_SharesOneBucketAcrossAnIPv6Prefix(t *testing.T) {
	rl := NewRateLimiter(rate.Limit(0.001), 1)
	h := rl.Middleware(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusOK) }))
	send := func(addr string) int {
		r := httptest.NewRequest(http.MethodGet, "/", nil)
		r.RemoteAddr = addr
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		return w.Code
	}

	if code := send("[2001:db8:5:5:1::1]:1000"); code != http.StatusOK {
		t.Fatalf("first request: %d", code)
	}
	// Every other address of the same /64 is the same caller.
	for _, a := range []string{"[2001:db8:5:5:2::9]:1", "[2001:db8:5:5:ffff:ffff:ffff:ffff]:2", "[2001:db8:5:5::1]:3"} {
		if code := send(a); code != http.StatusTooManyRequests {
			t.Fatalf("%s: status = %d, want 429 — a /64 hands out 2^64 addresses", a, code)
		}
	}
	// A different /64 has its own allowance.
	if code := send("[2001:db8:5:6::1]:1"); code != http.StatusOK {
		t.Fatalf("other /64: status = %d, want 200", code)
	}
}
