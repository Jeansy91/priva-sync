package webdav

import (
	"errors"
	"log/slog"
	"net/http"
	"strings"
	"sync"
	"time"

	gwebdav "golang.org/x/net/webdav"

	"privasync/server/internal/auth"
	"privasync/server/internal/config"
	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
	syncpkg "privasync/server/internal/sync"
)

var errUnauthorized = errors.New("unauthorized")

// Handler serves a user's files over WebDAV (RFC 4918) on the dedicated
// WebDAV port. Unlike a naive filesystem mount, every read is projected from
// the `files` repository and every mutation flows through the Sync
// Coordinator, so WebDAV writes are first-class mutations: quota-gated,
// visible in the web UI, and accompanied by SSE/conflict/last-modifier
// side-effects (see ADR-0018).
type Handler struct {
	users        *repository.UserRepository
	appPasswords *repository.AppPasswordRepository
	syncRoots    *repository.SyncRootRepository
	files        *repository.FileRepository
	stor         *storage.Service
	coord        syncpkg.Coordinator
	authCfg      config.AuthConfig
	maxUpload    int64
	locksMu      sync.Mutex
	locks        map[string]*userLocks
	lastSweep    time.Time
}

// lockSystem returns the per-user lock system, so one user's locks never
// affect another user's paths.
func (h *Handler) lockSystem(userID string) *userLocks {
	h.locksMu.Lock()
	defer h.locksMu.Unlock()
	now := time.Now()
	// Idle lock systems are dropped on the way past, so the map follows the
	// number of users that actually hold locks rather than every user ever seen.
	if now.Sub(h.lastSweep) >= lockSweepInterval {
		h.lastSweep = now
		for id, ls := range h.locks {
			if id != userID && ls.idle(now) {
				delete(h.locks, id)
			}
		}
	}
	ls, ok := h.locks[userID]
	if !ok {
		ls = newUserLocks()
		h.locks[userID] = ls
	}
	return ls
}

func NewHandler(
	users *repository.UserRepository,
	appPasswords *repository.AppPasswordRepository,
	syncRoots *repository.SyncRootRepository,
	files *repository.FileRepository,
	stor *storage.Service,
	coord syncpkg.Coordinator,
	authCfg config.AuthConfig,
	maxUploadMB int64,
) *Handler {
	return &Handler{
		users:        users,
		appPasswords: appPasswords,
		syncRoots:    syncRoots,
		files:        files,
		stor:         stor,
		coord:        coord,
		authCfg:      authCfg,
		maxUpload:    maxUploadMB * 1024 * 1024,
		locks:        map[string]*userLocks{},
		lastSweep:    time.Now(),
	}
}

func (h *Handler) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	setSecurityHeaders(w, r)

	userID, err := h.authenticate(r)
	if err != nil && !errors.Is(err, errUnauthorized) {
		slog.Error("webdav: authentication failed", "error", err)
		http.Error(w, "Internal Server Error", http.StatusInternalServerError)
		return
	}
	if err != nil {
		w.Header().Set("WWW-Authenticate", `Basic realm="PrivaSync WebDAV"`)
		http.Error(w, "Unauthorized", http.StatusUnauthorized)
		return
	}

	fsys := h.newFS(userID)
	if !fsys.checkPrecondition(w, r) {
		return
	}

	if r.Method == http.MethodPut {
		if h.maxUpload > 0 && r.ContentLength > h.maxUpload {
			http.Error(w, "Request Entity Too Large", http.StatusRequestEntityTooLarge)
			return
		}
		// The write handle learns from this whether the body arrived intact.
		r = trackPutBody(r)
	} else {
		// Every other method carries a small XML document at most.
		if r.ContentLength > maxBodyNonPut {
			http.Error(w, "Request Entity Too Large", http.StatusRequestEntityTooLarge)
			return
		}
		if r.Body != nil {
			r.Body = http.MaxBytesReader(w, r.Body, maxBodyNonPut)
		}
	}

	locks := h.lockSystem(userID)
	if r.Method == "LOCK" {
		// A LOCK on an unmapped URL creates an empty resource (RFC 4918 9.10.4,
		// x/net/webdav does the same). Office and Finder lock the name before
		// they PUT to it, so the empty file is kept on purpose; it is an
		// ordinary quota-neutral zero-byte file of the caller's own tree.
		capLockTimeoutHeader(r)
		// A fresh lock (no If header) over budget is refused with a proper
		// status; the lock system enforces the same bound atomically.
		if r.Header.Get("If") == "" && locks.full(time.Now()) {
			http.Error(w, "Too many locks", http.StatusInsufficientStorage)
			return
		}
	}

	// Unbounded-depth listings are refused (RFC 4918 propfind-finite-depth).
	// A missing Depth header is treated as 1 for client compatibility.
	if r.Method == "PROPFIND" {
		d := strings.TrimSpace(r.Header.Get("Depth"))
		if d == "" {
			r.Header.Set("Depth", "1")
		} else if strings.EqualFold(d, "infinity") {
			w.Header().Set("Content-Type", "application/xml; charset=utf-8")
			w.WriteHeader(http.StatusForbidden)
			_, _ = w.Write([]byte(`<?xml version="1.0" encoding="utf-8"?><D:error xmlns:D="DAV:"><D:propfind-finite-depth/></D:error>`))
			return
		}
	}

	dav := &gwebdav.Handler{
		Prefix:     "/",
		FileSystem: fsys,
		LockSystem: locks,
	}
	dav.ServeHTTP(w, r)
}

// authenticate checks Basic Auth or Bearer token and returns the user ID.
func (h *Handler) authenticate(r *http.Request) (string, error) {
	// Bearer token (desktop client).
	if authHeader := r.Header.Get("Authorization"); strings.HasPrefix(authHeader, "Bearer ") {
		token := authHeader[7:]
		claims, err := auth.ParseToken(h.authCfg.JWTSecret, token)
		if err != nil || claims.TokenType != auth.TokenTypeAccess {
			return "", errUnauthorized
		}
		// The same check as the API: a token from before a password change,
		// role change or deactivation is worth nothing here either.
		state, err := h.users.SessionState(r.Context(), claims.UserID)
		if errors.Is(err, repository.ErrNotFound) {
			return "", errUnauthorized
		}
		if err != nil {
			return "", err
		}
		if !state.IsActive || state.TokenVersion != claims.TokenVersion {
			return "", errUnauthorized
		}
		return claims.UserID.String(), nil
	}

	// Basic Auth (rclone, file managers). The credential is an app password,
	// never the account password: Basic Auth cannot ask for a second factor,
	// so accepting the account password here would make TOTP decoration --
	// the account would be fully reachable on this port with the password
	// alone (ADR-0040).
	username, secret, ok := r.BasicAuth()
	if !ok {
		return "", errUnauthorized
	}

	// The secret identifies its own credential, so this is one indexed lookup
	// rather than a hash comparison per stored credential.
	ap, err := h.appPasswords.FindBySecret(r.Context(), secret)
	if err != nil {
		return "", errUnauthorized
	}
	user, err := h.users.FindByID(r.Context(), ap.UserID)
	if err != nil || !user.IsActive {
		return "", errUnauthorized
	}
	// The presented name has to be the owner's. Not a security boundary --
	// the secret already is one -- but it stops a mistyped account from
	// silently working and writing into someone else's tree.
	if !strings.EqualFold(username, user.Username) {
		return "", errUnauthorized
	}

	if err := h.appPasswords.TouchLastUsed(r.Context(), ap.ID); err != nil {
		slog.Warn("webdav: recording app-password use failed", "app_password_id", ap.ID, "error", err)
	}
	return user.ID.String(), nil
}
