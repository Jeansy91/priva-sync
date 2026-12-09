package middleware

import (
	"crypto/tls"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestSecurityHeaders_SetsExpectedHeaders(t *testing.T) {
	next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusOK)
	})
	h := SecurityHeaders(next)

	r := httptest.NewRequest("GET", "/", nil)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)

	want := map[string]string{
		"X-Content-Type-Options": "nosniff",
		"X-Frame-Options":        "DENY",
		"Referrer-Policy":        "strict-origin-when-cross-origin",
		"Permissions-Policy":     "camera=(), microphone=(), geolocation=()",
	}
	for header, expected := range want {
		if got := w.Header().Get(header); got != expected {
			t.Errorf("header %s = %q, want %q", header, got, expected)
		}
	}
	if csp := w.Header().Get("Content-Security-Policy"); csp == "" {
		t.Error("Content-Security-Policy header not set")
	}
	if hsts := w.Header().Get("Strict-Transport-Security"); hsts != "" {
		t.Errorf("Strict-Transport-Security = %q, want empty for a non-TLS request", hsts)
	}
}

func TestSecurityHeaders_SetsHSTSOnlyOverTLS(t *testing.T) {
	next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {})
	h := SecurityHeaders(next)

	r := httptest.NewRequest("GET", "/", nil)
	r.TLS = &tls.ConnectionState{}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)

	if hsts := w.Header().Get("Strict-Transport-Security"); hsts == "" {
		t.Error("Strict-Transport-Security header not set for a TLS request")
	}
}

// Fix #32: behind a TLS-terminating proxy r.TLS is nil for every request, so an
// https base_url has to switch HSTS on, the same rule the cookie Secure flag
// follows.
func TestSecurityHeaders_HSTSFollowsHTTPSBaseURL(t *testing.T) {
	next := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {})
	cases := []struct {
		name    string
		baseURL string
		want    bool
	}{
		{"https base url", "https://priva.example.com", true},
		{"uppercase scheme", "HTTPS://priva.example.com", true},
		{"http base url", "http://localhost:8080", false},
		{"empty base url", "", false},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			w := httptest.NewRecorder()
			SecurityHeadersFor(c.baseURL, "")(next).ServeHTTP(w, httptest.NewRequest("GET", "/", nil))
			got := w.Header().Get("Strict-Transport-Security") != ""
			if got != c.want {
				t.Errorf("HSTS set = %v, want %v", got, c.want)
			}
		})
	}
}

func cspOf(t *testing.T, documentServerURL string) string {
	t.Helper()
	w := httptest.NewRecorder()
	SecurityHeadersFor("", documentServerURL)(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {})).
		ServeHTTP(w, httptest.NewRequest("GET", "/", nil))
	return w.Header().Get("Content-Security-Policy")
}

func hasDirective(csp, want string) bool {
	for _, d := range strings.Split(csp, ";") {
		if strings.TrimSpace(d) == want {
			return true
		}
	}
	return false
}

// The web app previews PDFs in a blob: iframe, plays media from blob: URLs and
// starts Monaco workers from blob:; the policy has to allow exactly that, and
// must close the directives that have no default-src fallback.
func TestSecurityHeaders_CSPAllowsBlobPreviewsAndClosesNavigation(t *testing.T) {
	csp := cspOf(t, "")
	for _, want := range []string{
		"frame-src 'self' blob:",
		"media-src 'self' blob:",
		"worker-src 'self' blob:",
		"base-uri 'self'",
		"form-action 'self'",
		"frame-ancestors 'none'",
		"script-src 'self'",
	} {
		if !hasDirective(csp, want) {
			t.Errorf("CSP lacks directive %q; got %q", want, csp)
		}
	}
	if strings.Contains(csp, "unsafe-eval") {
		t.Errorf("CSP must not allow unsafe-eval: %q", csp)
	}
}

func TestSecurityHeaders_CSPAddsConfiguredDocumentServerOrigin(t *testing.T) {
	csp := cspOf(t, "https://docs.example.com/some/path/")
	if !hasDirective(csp, "script-src 'self' https://docs.example.com") {
		t.Errorf("script-src lacks the document server origin: %q", csp)
	}
	if !hasDirective(csp, "frame-src 'self' blob: https://docs.example.com") {
		t.Errorf("frame-src lacks the document server origin: %q", csp)
	}
	for _, bad := range []string{"javascript:alert(1)", "not a url", "ftp://docs.example.com"} {
		if got := cspOf(t, bad); strings.Contains(got, bad) || !hasDirective(got, "script-src 'self'") {
			t.Errorf("unusable document server URL %q leaked into the CSP: %q", bad, got)
		}
	}
}
