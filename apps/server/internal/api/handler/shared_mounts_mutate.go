package handler

import (
	"errors"
	"log/slog"
	"net/http"
	"path"

	"privasync/server/internal/audit"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	syncpkg "privasync/server/internal/sync"
)

// POST /api/v1/shared-mounts/{shareID}/files?path=<rel>
//
// Streams the body to staging, then commits via the coordinator under
// the Sync-Root-owner's user so quota and trash stay with the owner.
func (h *ShareHandler) UploadMountFile(w http.ResponseWriter, r *http.Request) {
	mc, basePath, ok := h.resolveMountMutation(w, r)
	if !ok {
		return
	}
	cleanPath, ok := resolveMutationPath(w, r, basePath)
	if !ok {
		return
	}
	// Only a file share may be written at its root: that is the shared file.
	if cleanPath == path.Clean("/"+basePath) && !isFileShare(r.Context(), h.files, &model.Share{SyncRootID: &mc.RootID, Path: basePath}) {
		writeError(w, http.StatusForbidden, ErrMountRootLocked, "share root cannot be modified")
		return
	}
	uploadResolved(w, r, h.mutationDeps(), mc, basePath)
}

// PATCH /api/v1/shared-mounts/{shareID}/files
//
// Move/rename inside the mount. Both `from` and `to` must resolve under
// share.path — otherwise an attacker could rename a mount file into
// adjacent giver directories.
func (h *ShareHandler) MoveMountFile(w http.ResponseWriter, r *http.Request) {
	mc, basePath, ok := h.resolveMountMutation(w, r)
	if !ok {
		return
	}
	// Both from and to are joined and escape-checked against share.Path so a
	// rename can't reach adjacent giver directories.
	op, fromPath, toPath, ok := decodeMoveRequest(w, r, basePath)
	if !ok {
		return
	}
	// A folder share root belongs to the giver; recipients only change its contents.
	if fromPath == basePath {
		isFile, err := isFileShare(r.Context(), h.files, &model.Share{SyncRootID: &mc.RootID, Path: basePath})
		if err != nil {
			writeInternalError(w, "mount mutation: file lookup failed", err)
			return
		}
		if !isFile {
			writeError(w, http.StatusForbidden, ErrMountRootLocked, "share root cannot be modified")
			return
		}
	}
	// Nothing is moved onto the root either: it is taken, and the conflict copy
	// for a taken destination is made next to it, outside the share.
	if toPath == path.Clean("/"+basePath) {
		writeError(w, http.StatusForbidden, ErrMountRootLocked, "share root cannot be modified")
		return
	}
	if op != "move" {
		writeError(w, http.StatusBadRequest, ErrUnsupportedOp, "unsupported op (only 'move' is supported)")
		return
	}
	// If-Match (RFC 7232) — same shape as the own-root move handler so
	// move-move conflicts surface as 409 instead of a silent loser copy.
	ifMatch, ok := parseIfMatch(w, r)
	if !ok {
		return
	}
	// mc.Actor is the recipient, not the giver — last_modifier_user_id records
	// who actually wrote even though the file lives in the giver's root (ADR-0013).
	result, err := h.coordinator.MoveFile(r.Context(), syncpkg.MoveCmd{
		UserID:      mc.Owner,
		ActorUserID: mc.Actor,
		SyncRootID:  mc.RootID,
		From:        fromPath,
		To:          toPath,
		IfMatch:     ifMatch,
	})
	if errors.Is(err, repository.ErrNotFound) {
		writeError(w, http.StatusNotFound, ErrSourceNotInDB, "source file not found in database")
		return
	}
	if writeDomainError(w, err) {
		return
	}
	if err != nil {
		slog.Error("mount move: coordinator failed", "root_id", mc.RootID, "from", fromPath, "to", toPath, "error", err)
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	// The recipient never sees the giver's absolute layout: every path in the
	// answer is relative to the mount root.
	if result.File != nil {
		rel := *result.File
		rel.Path = relativizeToMount(rel.Path, basePath)
		result.File = &rel
	}
	if result.ConflictPath != "" {
		result.ConflictPath = relativizeToMount(result.ConflictPath, basePath)
	}
	writeMoveResult(w, result, map[string]any{
		"id":   result.File.ID,
		"path": result.File.Path,
	})
}

// DELETE /api/v1/shared-mounts/{shareID}/files?path=<rel>
//
// Routes the soft-delete through the coordinator under the owner's user
// so the file lands in the owner's trash.
func (h *ShareHandler) DeleteMountFile(w http.ResponseWriter, r *http.Request) {
	mc, basePath, ok := h.resolveMountMutation(w, r)
	if !ok {
		return
	}
	cleanPath, ok := resolveMutationPath(w, r, basePath)
	if !ok {
		return
	}
	if cleanPath == basePath {
		isFile, err := isFileShare(r.Context(), h.files, &model.Share{SyncRootID: &mc.RootID, Path: basePath})
		if err != nil {
			writeInternalError(w, "mount mutation: file lookup failed", err)
			return
		}
		if !isFile {
			writeError(w, http.StatusForbidden, ErrMountRootLocked, "share root cannot be modified")
			return
		}
	}
	existing, err := h.files.FindByPath(r.Context(), mc.RootID, cleanPath)
	if errors.Is(err, repository.ErrNotFound) {
		writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
		return
	}
	if err != nil {
		slog.Error("mount delete: lookup failed", "root_id", mc.RootID, "path", cleanPath, "error", err)
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	// mc.Actor is the recipient — last_modifier_user_id records the actual
	// writer even though the file lives in the giver's root. See ADR-0013.
	audited := map[string]any{"sync_root_id": mc.RootID, "path": cleanPath, "share_path": basePath}
	if existing.IsDir {
		// A folder goes like one in an own root: file by file into the trash.
		res, err := h.coordinator.DeleteSubtree(r.Context(), syncpkg.DeleteSubtreeCmd{
			UserID: mc.Owner, ActorUserID: mc.Actor, SyncRootID: mc.RootID, Path: cleanPath,
		})
		if err != nil {
			slog.Error("mount delete dir: coordinator failed", "root_id", mc.RootID, "path", cleanPath, "error", err)
			writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
			return
		}
		audited["is_dir"], audited["descendants"], audited["size"] = true, res.Count, res.Bytes
	} else {
		ifMatch, ok := parseIfMatch(w, r)
		if !ok {
			return
		}
		res, err := h.coordinator.DeleteFile(r.Context(), syncpkg.DeleteCmd{
			UserID: mc.Owner, ActorUserID: mc.Actor, SyncRootID: mc.RootID, Path: cleanPath,
			IfMatch: ifMatch,
		})
		if errors.Is(err, repository.ErrNotFound) {
			writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
			return
		}
		if writeDomainError(w, err) {
			return
		}
		if err != nil {
			slog.Error("mount delete: coordinator failed", "root_id", mc.RootID, "path", cleanPath, "error", err)
			writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
			return
		}
		if res.Conflict == syncpkg.ConflictVersionMismatch {
			writeJSON(w, http.StatusConflict, map[string]any{
				"error":          "version conflict",
				"server_version": res.File.ServerVersion,
			})
			return
		}
		audited["size"] = existing.Size
	}
	_ = h.audits.Log(r.Context(), audit.FromRequest(r, &mc.Actor, audit.EventFileDeleted, audited))
	w.WriteHeader(http.StatusNoContent)
}
