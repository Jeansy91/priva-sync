package handler

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"net/http"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/go-chi/chi/v5"
	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/audit"
	"privasync/server/internal/auth"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	sseevents "privasync/server/internal/sse/events"
	syncpkg "privasync/server/internal/sync"
)

// Single public link per path with a switchable role and optional password
// (ADR-0090). Supersedes the dual-link lifecycle of ADR-0015; the old
// /public-links endpoints stay for older clients.

const (
	sharePasswordMinLen = 6
	sharePasswordMaxLen = 256
	unlockCookieTTL     = 12 * time.Hour
)

// PUT /api/v1/sync-roots/{rootID}/public-link
//
// body {path, can_write, expires_at, password?}. Idempotent upsert of the one
// public link of a path: the active kind (write/read) keeps its token across
// calls, the other kind is cleared, expiry is edited in place. `password`
// absent keeps the current one; null or "" removes it.
func (h *ShareHandler) UpsertPublicLink(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	root, ok := requireSyncRoot(w, r, h.syncRoots)
	if !ok {
		return
	}
	rootID := root.ID
	var req struct {
		Path      string          `json:"path"`
		CanWrite  bool            `json:"can_write"`
		ExpiresAt *string         `json:"expires_at"`
		Password  json.RawMessage `json:"password"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil || req.Path == "" {
		writeError(w, http.StatusBadRequest, ErrShareFieldsMiss, "path required")
		return
	}
	cleanPath, err := sanitizePath(req.Path)
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidPath, "invalid path")
		return
	}
	req.Path = cleanPath
	if req.CanWrite {
		isFile, err := isFileShare(r.Context(), h.files, &model.Share{SyncRootID: &rootID, Path: req.Path})
		if err != nil {
			writeInternalError(w, "public link: file lookup failed", err)
			return
		}
		if isFile {
			writeError(w, http.StatusBadRequest, ErrShareFieldsMiss, "write link not allowed for files")
			return
		}
	}
	expiresAt, ok := parseOptionalExpiry(req.ExpiresAt)
	if !ok {
		writeError(w, http.StatusBadRequest, ErrInvalidExpiresAt, "invalid expires_at format (RFC3339 required)")
		return
	}

	params := repository.PublicLinkParams{Write: req.CanWrite, ExpiresAt: expiresAt}
	if req.Password != nil { // key present
		params.SetPassword = true
		var pw *string
		if err := json.Unmarshal(req.Password, &pw); err != nil {
			writeError(w, http.StatusBadRequest, ErrShareFieldsMiss, "password must be a string or null")
			return
		}
		if pw != nil && *pw != "" {
			if n := utf8.RuneCountInString(*pw); n < sharePasswordMinLen || n > sharePasswordMaxLen {
				writeError(w, http.StatusBadRequest, ErrSharePasswordLength, "password must be 6 to 256 characters")
				return
			}
			hash, err := auth.HashPassword(*pw)
			if err != nil {
				writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
				return
			}
			params.PasswordHash = &hash
		}
	}

	agg, err := h.shares.EnsurePublicShare(r.Context(), claims.UserID, rootID, req.Path)
	if err != nil {
		writeLookupError(w, err, ErrFileNotFound, "file not found")
		return
	}
	created := agg.ReadToken == nil && agg.WriteToken == nil
	if params.NewToken, err = generateToken(); err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	updated, err := h.shares.UpsertPublicLink(r.Context(), agg.ID, claims.UserID, params)
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	kind := "read"
	if req.CanWrite {
		kind = "write"
	}
	event := audit.EventShareUpdated
	if created {
		event = audit.EventShareCreated
	}
	// The password itself is never logged, only whether one is set.
	_ = h.audits.Log(r.Context(), audit.FromRequest(r, &claims.UserID, event, map[string]any{
		"share_id": updated.ID, "share_type": "public", "kind": kind, "path": req.Path,
		"expires_at": expiresAt, "password_protected": updated.PasswordHash != nil,
	}))
	resp := toShareResponse(updated)
	if created {
		syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.ShareAdded{Share: shareResponseToRef(resp)})
	} else {
		syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.ShareUpdated{Share: shareResponseToRef(resp)})
	}
	writeJSON(w, http.StatusOK, resp)
}

// DELETE /api/v1/sync-roots/{rootID}/public-link?path=<p>
//
// Removes the public link (the whole public aggregate, both tokens and the
// password). Idempotent.
func (h *ShareHandler) DeletePublicLinkAll(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	root, ok := requireSyncRoot(w, r, h.syncRoots)
	if !ok {
		return
	}
	rootID := root.ID
	path := strings.TrimSpace(r.URL.Query().Get("path"))
	if path == "" {
		writeError(w, http.StatusBadRequest, ErrShareFieldsMiss, "path required")
		return
	}
	share, err := h.findPublicShare(r.Context(), claims.UserID, rootID, path)
	if errors.Is(err, repository.ErrNotFound) {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	if err := h.shares.Delete(r.Context(), share.ID, claims.UserID); err != nil && !errors.Is(err, repository.ErrNotFound) {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	_ = h.audits.Log(r.Context(), audit.FromRequest(r, &claims.UserID, audit.EventShareDeleted, map[string]any{
		"share_id": share.ID, "share_type": "public", "path": path,
	}))
	syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.ShareRevoked{ShareID: share.ID})
	w.WriteHeader(http.StatusNoContent)
}

// findPublicShare looks a link up by the path as given, which matches shares
// stored before paths were cleaned, and then by the cleaned one, under which
// they are created now.
func (h *ShareHandler) findPublicShare(ctx context.Context, ownerID, rootID uuid.UUID, p string) (*model.Share, error) {
	share, err := h.shares.FindPublicShare(ctx, ownerID, rootID, p)
	if !errors.Is(err, repository.ErrNotFound) {
		return share, err
	}
	clean, cerr := sanitizePath(p)
	if cerr != nil || clean == p {
		return nil, err
	}
	return h.shares.FindPublicShare(ctx, ownerID, rootID, clean)
}

// POST /api/v1/public/shares/{token}/unlock  body {password}
//
// Anonymous. Verifies the link password and answers with a signed, path-scoped
// unlock cookie. Rate limited per IP in the router and per share by unlockFails.
func (h *ShareHandler) PublicShareUnlock(w http.ResponseWriter, r *http.Request) {
	token := chi.URLParam(r, "token")
	share, err := h.shares.FindByToken(r.Context(), token)
	if errors.Is(err, repository.ErrNotFound) {
		writeError(w, http.StatusNotFound, ErrShareNotFound, "share not found")
		return
	}
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	if publicLinkExpired(share, token) {
		writeError(w, http.StatusGone, ErrShareExpired, "share expired")
		return
	}
	if share.PasswordHash == nil || *share.PasswordHash == "" {
		w.WriteHeader(http.StatusNoContent)
		return
	}
	var req struct {
		Password string `json:"password"`
	}
	r.Body = http.MaxBytesReader(w, r.Body, 4096)
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeError(w, http.StatusBadRequest, ErrShareFieldsMiss, "password required")
		return
	}
	// The attempt is counted before the hash check runs, per share rather than
	// per token, so concurrent guesses and the two links of one share all draw
	// from the same budget.
	limitKey := share.ID.String()
	if !h.unlockFails.reserve(limitKey, time.Now()) {
		writeError(w, http.StatusTooManyRequests, ErrTooManyAttempts, "too many failed attempts")
		return
	}
	if auth.VerifyPassword(req.Password, *share.PasswordHash) != nil {
		writeError(w, http.StatusUnauthorized, ErrSharePasswordInvalid, "wrong password")
		return
	}
	h.unlockFails.release(limitKey, time.Now())

	expiry := time.Now().Add(unlockCookieTTL)
	// nosemgrep: go.lang.security.audit.net.cookie-missing-secure.cookie-missing-secure -- Secure is proxy-aware (https baseURL or direct TLS); deliberately dynamic so dev over plain HTTP still works
	http.SetCookie(w, &http.Cookie{ //#nosec G124 -- Secure follows the same proxy-aware rule as the auth cookies
		Name:     unlockCookieName(token),
		Value:    h.signUnlock(token, *share.PasswordHash, expiry.Unix()),
		Path:     "/api/v1/public/shares/" + token,
		MaxAge:   int(unlockCookieTTL.Seconds()),
		Expires:  expiry,
		HttpOnly: true,
		Secure:   r.TLS != nil || strings.HasPrefix(h.baseURL, "https://"),
		SameSite: http.SameSiteLaxMode,
	})
	w.WriteHeader(http.StatusNoContent)
}

func unlockCookieName(token string) string {
	sum := sha256.Sum256([]byte(token))
	return "psu_" + hex.EncodeToString(sum[:])[:16]
}

// signUnlock builds "<unix-expiry>.<base64url(HMAC)>". The password hash is
// part of the MAC input, so changing or removing the password invalidates
// every previously issued cookie.
func (h *ShareHandler) signUnlock(token, passwordHash string, expiry int64) string {
	exp := strconv.FormatInt(expiry, 10)
	return exp + "." + base64.RawURLEncoding.EncodeToString(h.unlockMAC(token, passwordHash, exp))
}

func (h *ShareHandler) unlockMAC(token, passwordHash, exp string) []byte {
	m := hmac.New(sha256.New, h.unlockSecret)
	m.Write([]byte("public-share-unlock|" + token + "|" + passwordHash + "|" + exp))
	return m.Sum(nil)
}

// publicShareUnlocked reports whether the request may see a share. Shares
// without a password are always open; otherwise a valid, unexpired unlock
// cookie is required.
func (h *ShareHandler) publicShareUnlocked(r *http.Request, share *model.Share, token string) bool {
	if share.PasswordHash == nil || *share.PasswordHash == "" {
		return true
	}
	c, err := r.Cookie(unlockCookieName(token))
	if err != nil {
		return false
	}
	exp, sig, ok := strings.Cut(c.Value, ".")
	if !ok {
		return false
	}
	expUnix, err := strconv.ParseInt(exp, 10, 64)
	if err != nil || time.Now().Unix() > expUnix {
		return false
	}
	got, err := base64.RawURLEncoding.DecodeString(sig)
	if err != nil {
		return false
	}
	return hmac.Equal(got, h.unlockMAC(token, *share.PasswordHash, exp))
}

// requirePublicUnlock writes the 401 and returns false when the share is
// password protected and not unlocked. Call after the expiry check.
func (h *ShareHandler) requirePublicUnlock(w http.ResponseWriter, r *http.Request, share *model.Share, token string) bool {
	if h.publicShareUnlocked(r, share, token) {
		return true
	}
	writeError(w, http.StatusUnauthorized, ErrSharePasswordRequired, "share password required")
	return false
}
