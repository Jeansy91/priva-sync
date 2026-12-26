package handler

import (
	"context"
	"crypto/rand"
	"encoding/base64"
	"encoding/json"
	"errors"
	"log/slog"
	"net/http"

	"github.com/go-chi/chi/v5"
	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
)

// isLiveFile reports whether a FindByPath lookup landed on a regular file
// that still exists: no error, no tombstone, and not a directory.
//
// The handlers that serve bytes used to ask only the first two, because a row
// at a path meant a file -- directories had no rows to find. Since ADR-0041
// they do, so the short check answers "is there anything here", which is a
// different question and turns every directory share into a file share.
func isLiveFile(f *model.File, err error) bool {
	return err == nil && !f.IsDeleted && !f.IsDir
}

// newSecureToken returns a 256-bit random token, base64url-encoded — the
// format shared by reset and invite links.
func newSecureToken() (string, error) {
	raw := make([]byte, 32)
	if _, err := rand.Read(raw); err != nil {
		return "", err
	}
	return base64.URLEncoding.EncodeToString(raw), nil
}

func writeJSON(w http.ResponseWriter, status int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(v)
}

func writeError(w http.ResponseWriter, status int, code, msg string) {
	writeJSON(w, status, map[string]string{"error": msg, "code": code})
}

// writeInternalError logs err and answers 500.
func writeInternalError(w http.ResponseWriter, what string, err error) {
	slog.Error(what, "error", err)
	writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
}

// writeLookupError answers a failed lookup: 404 only when there is nothing to
// find. Anything else is our failure -- a client would take a 404 to mean the
// thing is gone, and a delete would count it as done.
func writeLookupError(w http.ResponseWriter, err error, code, msg string) {
	if errors.Is(err, repository.ErrNotFound) {
		writeError(w, http.StatusNotFound, code, msg)
		return
	}
	writeInternalError(w, "lookup failed: "+msg, err)
}

// requireLiveFile is isLiveFile with the response written when it fails.
func requireLiveFile(w http.ResponseWriter, f *model.File, err error) bool {
	if err != nil {
		writeLookupError(w, err, ErrFileNotFound, "file not found")
		return false
	}
	if !isLiveFile(f, err) {
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return false
	}
	return true
}

// syncRootGetter is the one lookup requireSyncRoot needs (ADR-0029).
type syncRootGetter interface {
	GetSyncRoot(ctx context.Context, id, userID uuid.UUID) (*model.SyncRoot, error)
}

// requireSyncRoot validates the {rootID} param and loads that sync root for the
// caller. Writes the 400/404/500 response and returns ok=false on failure.
func requireSyncRoot(w http.ResponseWriter, r *http.Request, roots syncRootGetter) (*model.SyncRoot, bool) {
	claims := middleware.ClaimsFromContext(r.Context())
	rootID, err := uuid.Parse(chi.URLParam(r, "rootID"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidRootID, "invalid root id")
		return nil, false
	}
	root, err := roots.GetSyncRoot(r.Context(), rootID, claims.UserID)
	if err != nil {
		writeLookupError(w, err, ErrSyncRootNotFound, "sync root not found")
		return nil, false
	}
	return root, true
}
