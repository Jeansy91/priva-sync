package middleware

import (
	"net/http"
	"strings"
)

// Body ceilings for the JSON API. Handlers decode request bodies with
// json.Decoder, which buffers whatever it is given; without a ceiling a single
// request can make the process hold gigabytes.
const (
	// AuthBodyLimit covers the credential endpoints, which are reachable
	// without logging in and carry a handful of short strings.
	AuthBodyLimit int64 = 64 << 10
	// JSONBodyLimit covers every other JSON route.
	JSONBodyLimit int64 = 1 << 20
)

// BodyLimit caps request bodies on API routes. Bodies announced as larger than
// the ceiling are refused up front with 413; everything else is wrapped in
// http.MaxBytesReader so an undeclared (chunked) or lying body is cut off at
// the same ceiling and the handler's decode fails.
//
// Routes that stream file content are exempt because they enforce their own,
// much larger limits (see ownsBodyLimit).
func BodyLimit(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Body == nil || r.Body == http.NoBody || ownsBodyLimit(r.Method, r.URL.Path) {
			next.ServeHTTP(w, r)
			return
		}
		limit := JSONBodyLimit
		if isAuthPath(r.URL.Path) {
			limit = AuthBodyLimit
		}
		if r.ContentLength > limit {
			http.Error(w, `{"error":"request body too large"}`, http.StatusRequestEntityTooLarge)
			return
		}
		r.Body = http.MaxBytesReader(w, r.Body, limit)
		next.ServeHTTP(w, r)
	})
}

// isAuthPath reports whether the route is one of the small-body credential
// endpoints: login, 2FA, refresh, password flows, passkey ceremonies, setup and
// the public share unlock.
func isAuthPath(path string) bool {
	if strings.HasPrefix(path, "/api/v1/auth/") || path == "/api/v1/setup" || strings.HasPrefix(path, "/api/v1/setup/") {
		return true
	}
	return strings.HasPrefix(path, "/api/v1/public/shares/") && strings.HasSuffix(path, "/unlock")
}

// ownsBodyLimit lists the routes that carry file bytes or a delta plan and
// bound the body themselves:
//
//	PUT  /api/v1/sync-roots/{id}/files                      whole-file upload (max_upload_size)
//	PUT  /api/v1/sync-roots/{id}/uploads/{up}/chunks/{off}  chunk upload (declared length)
//	POST /api/v1/sync-roots/{id}/files/delta/apply          delta plan with literal data
//	POST|PUT /api/v1/shared-mounts/{id}/files               upload into a mount
//	PUT  /api/v1/auth/avatar                                multipart, own 1 MiB cap
//
// The delta route stays out on purpose: its plan can legitimately exceed the
// JSON ceiling, and its limit is owned by the delta handler.
func ownsBodyLimit(method, path string) bool {
	if method != http.MethodPut && method != http.MethodPost {
		return false
	}
	if path == "/api/v1/auth/avatar" && method == http.MethodPut {
		return true
	}
	segs := strings.Split(strings.Trim(path, "/"), "/")
	// api v1 <ns> <id> ...
	if len(segs) < 5 || segs[0] != "api" || segs[1] != "v1" {
		return false
	}
	ns, rest := segs[2], segs[4:]
	switch ns {
	case "sync-roots":
		switch {
		case method == http.MethodPut && len(rest) == 1 && rest[0] == "files":
			return true
		case method == http.MethodPut && len(rest) == 4 && rest[0] == "uploads" && rest[2] == "chunks":
			return true
		case method == http.MethodPost && len(rest) == 3 && rest[0] == "files" && rest[1] == "delta" && rest[2] == "apply":
			return true
		}
	case "shared-mounts":
		return len(rest) == 1 && rest[0] == "files"
	}
	return false
}
