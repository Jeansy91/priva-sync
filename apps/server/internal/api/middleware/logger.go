package middleware

import (
	"log/slog"
	"net/http"
	"strings"
	"time"

	chimiddleware "github.com/go-chi/chi/v5/middleware"
	"github.com/google/uuid"

	"privasync/server/internal/httpx"
)

// maskedSegment replaces a secret path segment in the request log.
const maskedSegment = "{token}"

// tokenPrefixes are the routes whose first following path segment is a
// bearer-style secret: whoever reads it can use it. The segment after the
// prefix is masked; anything further down (".../unlock", ".../entries") stays.
var tokenPrefixes = []string{
	"/s/",
	"/download/",
	"/media/",
	"/office/documents/",
	"/api/v1/public/shares/",
}

// looksOpaque is the safety net for secrets on routes the list above does not
// know: a long path segment that is neither a UUID nor a plain word is treated
// as a credential and masked. IDs in this API are UUIDs (36 chars), so they
// survive; tokens are base64/hex strings of 32+ characters.
func looksOpaque(seg string) bool {
	if len(seg) < 24 {
		return false
	}
	if _, err := uuid.Parse(seg); err == nil {
		return false
	}
	for _, c := range seg {
		switch {
		case c >= 'a' && c <= 'z', c >= 'A' && c <= 'Z', c >= '0' && c <= '9', c == '-', c == '_', c == '=':
		default:
			return false
		}
	}
	return true
}

// MaskPath returns the request path in a form that is safe to log: the query
// string is never part of it (reset, invite, e-mail-change and callback tokens
// travel there), and token segments are replaced.
func MaskPath(path string) string {
	// Defensive: callers pass URL.Path, but never let a query slip through.
	if i := strings.IndexAny(path, "?#"); i >= 0 {
		path = path[:i]
	}
	for _, prefix := range tokenPrefixes {
		if !strings.HasPrefix(path, prefix) {
			continue
		}
		rest := path[len(prefix):]
		seg, tail, hasTail := strings.Cut(rest, "/")
		if seg == "" {
			break
		}
		// Fixed sub-routes that are not tokens ("/office/documents/callback").
		if prefix == "/office/documents/" && seg == "callback" {
			break
		}
		path = prefix + maskedSegment
		if hasTail {
			path += "/" + tail
		}
		break
	}
	segs := strings.Split(path, "/")
	for i, seg := range segs {
		if looksOpaque(seg) {
			segs[i] = maskedSegment
		}
	}
	return strings.Join(segs, "/")
}

// RequestLogger logs one line per request without leaking credentials. It
// replaces chi's Logger, which prints the full request URI: that put query
// tokens and path tokens (/s/{token}, /download/{token}, ...) into the log.
func RequestLogger(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		start := time.Now()
		ww := chimiddleware.NewWrapResponseWriter(w, r.ProtoMajor)
		next.ServeHTTP(ww, r)
		status := ww.Status()
		if status == 0 {
			status = http.StatusOK
		}
		slog.Info("http request",
			"method", r.Method,
			"path", MaskPath(r.URL.Path),
			"status", status,
			"bytes", ww.BytesWritten(),
			"duration_ms", time.Since(start).Milliseconds(),
			"remote", httpx.ClientIP(r),
			"request_id", chimiddleware.GetReqID(r.Context()),
		)
	})
}
