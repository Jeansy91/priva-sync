package middleware

import (
	"net/http"
	"net/url"
	"strings"
)

// SecurityHeaders setzt alle sicherheitsrelevanten HTTP-Response-Header, ohne
// Wissen ueber die oeffentliche Adresse: HSTS nur bei direktem TLS, keine
// Document-Server-Origin in der CSP. Der API-Router nutzt SecurityHeadersFor.
func SecurityHeaders(next http.Handler) http.Handler {
	return SecurityHeadersFor("", "")(next)
}

// SecurityHeadersFor is SecurityHeaders configured for a deployment.
//
// baseURL is the public address the server is reached at (server.base_url) and
// documentServerURL the optional office document server. HSTS follows the same
// rule as the cookie Secure flag: it is sent when the connection is TLS or the
// configured public address is https, because behind a TLS-terminating proxy
// r.TLS is nil for every request.
func SecurityHeadersFor(baseURL, documentServerURL string) func(http.Handler) http.Handler {
	httpsBase := strings.HasPrefix(strings.ToLower(baseURL), "https://")
	csp := contentSecurityPolicy(documentServerURL)
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			h := w.Header()
			h.Set("X-Content-Type-Options", "nosniff")
			h.Set("X-Frame-Options", "DENY")
			h.Set("Referrer-Policy", "strict-origin-when-cross-origin")
			h.Set("Permissions-Policy", "camera=(), microphone=(), geolocation=()")
			h.Set("Content-Security-Policy", csp)
			if r.TLS != nil || httpsBase {
				h.Set("Strict-Transport-Security", "max-age=31536000; includeSubDomains")
			}
			next.ServeHTTP(w, r)
		})
	}
}

// contentSecurityPolicy builds the page policy. What the web app needs beyond
// 'self' (checked against apps/web/src/pages/files):
//
//   - frame-src blob:   PreviewDialog shows PDFs in an <iframe> on a blob: URL
//   - object-src blob:  the browser's PDF viewer inside that iframe is a plugin
//     document and is checked against object-src, not frame-src
//   - media-src blob:   PreviewDialog plays video/audio from blob: object URLs
//   - worker-src blob:  Monaco's editor workers (Vite ?worker) may be inlined
//     as blob: workers
//   - font-src blob:    FontViewer's url(blob:) fallback for FontFace
//   - the document server origin, when configured: its api.js is loaded as a
//     script and the editor lives in an iframe
//
// No 'unsafe-eval'. base-uri, form-action and frame-ancestors do not fall back
// to default-src and are therefore set explicitly.
func contentSecurityPolicy(documentServerURL string) string {
	docOrigin := originOf(documentServerURL)

	script := "script-src 'self'"
	frame := "frame-src 'self' blob:"
	if docOrigin != "" {
		script += " " + docOrigin
		frame += " " + docOrigin
	}
	return strings.Join([]string{
		"default-src 'self'",
		script,
		"style-src 'self' 'unsafe-inline'",
		"img-src 'self' data: blob:",
		"media-src 'self' blob:",
		"font-src 'self' blob:",
		"worker-src 'self' blob:",
		"object-src 'self' blob:",
		frame,
		"base-uri 'self'",
		"form-action 'self'",
		"frame-ancestors 'none'",
	}, "; ")
}

// originOf returns scheme://host[:port] for a configured URL, or "" when the
// value is empty or not an absolute http(s) URL (nothing is then allowed).
func originOf(raw string) string {
	if raw == "" {
		return ""
	}
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" || (u.Scheme != "http" && u.Scheme != "https") {
		return ""
	}
	return u.Scheme + "://" + u.Host
}
