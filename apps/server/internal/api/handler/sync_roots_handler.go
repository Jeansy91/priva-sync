package handler

import (
	"encoding/json"
	"errors"
	"log/slog"
	"net/http"
	"os"
	"path"
	"strings"
	"time"

	"github.com/go-chi/chi/v5"
	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	sseevents "privasync/server/internal/sse/events"
	syncpkg "privasync/server/internal/sync"
)

// HTTP handlers for the sync-root aggregate: listing, creation, deletion,
// and full-root ZIP download. File-level operations live elsewhere (see
// files.go and friends).

// GET /api/v1/sync-roots
func (h *FileHandler) ListSyncRoots(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	roots, err := h.syncRoots.ListSyncRootsWithOwner(r.Context(), claims.UserID)
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	type ownerResponse struct {
		ID        uuid.UUID `json:"id"`
		Username  string    `json:"username"`
		AvatarURL *string   `json:"avatar_url"`
	}
	type syncRootResponse struct {
		ID    uuid.UUID          `json:"id"`
		Name  string             `json:"name"`
		Path  string             `json:"path"`
		Kind  model.SyncRootKind `json:"kind"`
		Owner ownerResponse      `json:"owner"`
	}
	resp := make([]syncRootResponse, 0, len(roots))
	for _, r := range roots {
		var avatarURL *string
		if r.OwnerAvatarPath != nil {
			s := "/api/v1/auth/avatar/" + r.UserID.String()
			avatarURL = &s
		}
		resp = append(resp, syncRootResponse{
			ID: r.ID, Name: r.Name, Path: r.Path, Kind: r.Kind,
			Owner: ownerResponse{
				ID: r.UserID, Username: r.OwnerUsername, AvatarURL: avatarURL,
			},
		})
	}
	writeJSON(w, http.StatusOK, resp)
}

// POST /api/v1/sync-roots
// Body: {"name":"...","kind":"folder"|"device"}; kind is optional.
func (h *FileHandler) CreateSyncRoot(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	var req struct {
		Name string              `json:"name"`
		Kind *model.SyncRootKind `json:"kind"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil || req.Name == "" {
		writeError(w, http.StatusBadRequest, ErrNameRequired, "name required")
		return
	}
	kind := model.SyncRootKindFolder
	if req.Kind != nil {
		kind = *req.Kind
	}
	if !kind.Valid() {
		writeError(w, http.StatusBadRequest, ErrInvalidRootKind, "unknown sync root kind")
		return
	}

	safePath := sanitizeName(req.Name)
	root, err := h.syncRoots.CreateSyncRoot(r.Context(), claims.UserID, req.Name, safePath, kind)
	if errors.Is(err, repository.ErrConflict) {
		writeError(w, http.StatusConflict, ErrSyncRootExists, "sync root already exists")
		return
	}
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	if err := h.storage.CreateRootDir(claims.UserID, root.ID.String()); err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	type syncRootResponse struct {
		ID        uuid.UUID          `json:"id"`
		Name      string             `json:"name"`
		Path      string             `json:"path"`
		Kind      model.SyncRootKind `json:"kind"`
		CreatedAt time.Time          `json:"created_at"`
	}
	syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.SyncRootAdded{
		Root: sseevents.SyncRootRef{
			ID: root.ID, Name: root.Name, Path: root.Path, Kind: string(root.Kind), CreatedAt: root.CreatedAt,
		},
	})
	writeJSON(w, http.StatusCreated, syncRootResponse{
		ID: root.ID, Name: root.Name, Path: root.Path, Kind: root.Kind, CreatedAt: root.CreatedAt,
	})
}

// PATCH /api/v1/sync-roots/{rootID}
// Body: {"name":"New name","kind":"device"}, at least one of the two. Changes
// the sync root's display name and/or kind. No bytes move — the storage dir is
// keyed by id, not name (see UpdateSyncRoot).
func (h *FileHandler) RenameSyncRoot(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	rootID, err := uuid.Parse(chi.URLParam(r, "rootID"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidRootID, "invalid root id")
		return
	}

	var req struct {
		Name *string             `json:"name"`
		Kind *model.SyncRootKind `json:"kind"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil || (req.Name == nil && req.Kind == nil) {
		writeError(w, http.StatusBadRequest, ErrNameRequired, "name or kind required")
		return
	}
	var name string
	if req.Name != nil {
		if name = strings.TrimSpace(*req.Name); name == "" {
			writeError(w, http.StatusBadRequest, ErrNameRequired, "name required")
			return
		}
	}
	var kind model.SyncRootKind
	if req.Kind != nil {
		if kind = *req.Kind; !kind.Valid() {
			writeError(w, http.StatusBadRequest, ErrInvalidRootKind, "unknown sync root kind")
			return
		}
	}

	root, err := h.syncRoots.UpdateSyncRoot(r.Context(), rootID, claims.UserID, name, kind)
	if errors.Is(err, repository.ErrNotFound) {
		writeError(w, http.StatusNotFound, ErrSyncRootNotFound, "sync root not found")
		return
	}
	if errors.Is(err, repository.ErrConflict) {
		writeError(w, http.StatusConflict, ErrSyncRootExists, "sync root already exists")
		return
	}
	if err != nil {
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.SyncRootRenamed{
		RootID: root.ID, Name: root.Name, Kind: string(root.Kind),
	})

	type syncRootResponse struct {
		ID   uuid.UUID          `json:"id"`
		Name string             `json:"name"`
		Path string             `json:"path"`
		Kind model.SyncRootKind `json:"kind"`
	}
	writeJSON(w, http.StatusOK, syncRootResponse{ID: root.ID, Name: root.Name, Path: root.Path, Kind: root.Kind})
}

// DELETE /api/v1/sync-roots/{rootID}
// Deletes the sync root with all its file rows, conflicts, shares and stored
// bytes. Destructive -- the client must confirm beforehand.
func (h *FileHandler) DeleteSyncRoot(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	rootID, err := uuid.Parse(chi.URLParam(r, "rootID"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidRootID, "invalid root id")
		return
	}

	result, err := h.coordinator.DeleteSyncRoot(r.Context(), syncpkg.DeleteSyncRootCmd{
		UserID:     claims.UserID,
		SyncRootID: rootID,
	})
	if err != nil {
		if errors.Is(err, repository.ErrNotFound) {
			writeError(w, http.StatusNotFound, ErrSyncRootNotFound, "sync root not found")
			return
		}
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	rootDir := h.storage.RootDir(claims.UserID, rootID.String())
	//#nosec G703 -- rootDir is composed from the caller's uuid and a parsed uuid.UUID (rootID); neither can carry path separators
	if err := os.RemoveAll(rootDir); err != nil {
		slog.Warn("delete sync root: storage cleanup failed",
			"user_id", claims.UserID, "root_id", rootID, "error", err)
	}

	syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.QuotaUpdated{})
	syncpkg.PublishEphemeral(h.hub, claims.UserID, sseevents.SyncRootDeleted{RootID: rootID})

	// Notify mount recipients so their sidebar doesn't point at a dead
	// share row. See ADR-0010.
	for _, s := range result.RevokedShares {
		if s.TargetUserID == nil {
			continue
		}
		syncpkg.PublishEphemeral(h.hub, *s.TargetUserID, sseevents.ShareRevoked{ShareID: s.ID})
	}

	w.WriteHeader(http.StatusNoContent)
}

// GET /api/v1/sync-roots/{rootID}/download
// Streams all non-deleted files of the sync root as a ZIP. Mostly used by
// programmatic clients and small roots — browsers use the token path
// (/download/{token}) so the native save dialog starts without buffering.
func (h *FileHandler) DownloadSyncRoot(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	rootID, err := uuid.Parse(chi.URLParam(r, "rootID"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidRootID, "invalid root id")
		return
	}
	h.streamSyncRootZip(w, r, claims.UserID, rootID, "")
}

// streamSyncRootZip serialises a sync root (or a subtree thereof) as a ZIP
// stream into the response. subtreePath "" or "/" means the whole root; any
// other value scopes the ZIP to that directory and rewrites entry names so
// they are relative to the subtree root. The caller has already performed
// authorisation.
func (h *FileHandler) streamSyncRootZip(
	w http.ResponseWriter,
	r *http.Request,
	userID uuid.UUID,
	rootID uuid.UUID,
	subtreePath string,
) {
	root, err := h.syncRoots.GetSyncRoot(r.Context(), rootID, userID)
	if err != nil {
		writeLookupError(w, err, ErrSyncRootNotFound, "sync root not found")
		return
	}
	release, ok := acquireZipStream(w, "user:"+userID.String())
	if !ok {
		return
	}
	defer release()
	// Archive-relative naming needs one spelling of the root; the repository
	// accepts both.
	queryPath := strings.TrimSuffix(subtreePath, "/")

	// Unlike the share ZIP an empty root is a legitimate empty archive: the
	// caller is the owner.
	name := root.Name
	if queryPath != "" {
		name = path.Base(queryPath)
	}
	z := &zipStream{w: w, name: name, idx: h.files, stor: h.storage, ownerID: userID, rootID: rootID}

	// Written as the subtree is walked, so the archive costs one page of rows
	// rather than the whole tree.
	err = h.files.EachInSubtree(r.Context(), rootID, subtreePath, func(f model.File) error {
		var entryName string
		if queryPath == "" {
			entryName = strings.TrimPrefix(f.Path, "/")
		} else {
			// Skip the subtree's own dir row — it has no payload and would
			// produce an empty entry name.
			if f.Path == queryPath {
				return nil
			}
			entryName = strings.TrimPrefix(f.Path, queryPath+"/")
		}
		if entryName == "" || f.IsDir {
			return nil
		}
		return z.add(r.Context(), entryName, f)
	})
	if err == nil {
		z.start()
	}
	z.finish(err)
}
