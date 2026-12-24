package handler

import (
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"log/slog"
	"net/http"
	"strconv"
	"sync"
	"time"

	"github.com/go-chi/chi/v5"
	"github.com/google/uuid"

	"privasync/server/internal/api/middleware"
	"privasync/server/internal/delta"
	"privasync/server/internal/quota"
	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
	syncpkg "privasync/server/internal/sync"
)

// DeltaHandler serves the rsync-style delta-sync endpoints (ADR-0002):
// block signatures of an existing server file and reconstruction from a
// client-supplied plan. Reconstruction reuses the Sync Coordinator so version
// checks, conflicts, quota and SSE behave exactly like a full upload.
type DeltaHandler struct {
	files       *repository.FileRepository
	syncRoots   *repository.SyncRootRepository
	storage     *storage.Service
	coordinator syncpkg.Coordinator
	quota       *quota.Service
	maxBytes    int64 // upper bound for a reconstructed file

	// maxBody bounds the JSON plan. Literal data rides inside it, so this is
	// also the ceiling for the literal payload of one apply call.
	maxBody int64
	maxOps  int

	mu     sync.Mutex
	active map[uuid.UUID]int // in-flight applies per user
}

const (
	// deltaMaxBodyBytes caps a delta-apply body. The desktop client limits its
	// literal payload to 10 MiB (~14 MiB base64) and coalesces copy ops, so
	// real plans are far below this; anything bigger falls back to a chunked
	// upload on the client.
	deltaMaxBodyBytes = 64 << 20
	// deltaMaxOps caps the number of ops in one plan.
	deltaMaxOps = 100_000
	// deltaMaxConcurrentPerUser bounds simultaneous reconstructions per user.
	deltaMaxConcurrentPerUser = 2
)

func NewDeltaHandler(
	files *repository.FileRepository,
	syncRoots *repository.SyncRootRepository,
	stor *storage.Service,
	coord syncpkg.Coordinator,
	maxUploadMB int64,
	q *quota.Service,
) *DeltaHandler {
	return &DeltaHandler{
		files: files, syncRoots: syncRoots, storage: stor, coordinator: coord, quota: q,
		maxBytes: maxUploadMB * 1024 * 1024,
		maxBody:  deltaMaxBodyBytes, maxOps: deltaMaxOps,
		active: make(map[uuid.UUID]int),
	}
}

// acquire reserves one reconstruction slot for the user; false means the
// per-user limit is reached.
func (h *DeltaHandler) acquire(userID uuid.UUID) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.active[userID] >= deltaMaxConcurrentPerUser {
		return false
	}
	h.active[userID]++
	return true
}

func (h *DeltaHandler) release(userID uuid.UUID) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.active[userID] <= 1 {
		delete(h.active, userID)
		return
	}
	h.active[userID]--
}

// plannedSize returns the size the plan would produce, or ok=false when a
// range is negative or the sum exceeds limit (overflow-safe).
func plannedSize(ops []delta.Op, limit int64) (total int64, ok bool) {
	for _, op := range ops {
		var n int64
		switch o := op.(type) {
		case delta.Copy:
			if o.Length < 0 || o.SrcOffset < 0 {
				return 0, false
			}
			n = o.Length
		case delta.Data:
			n = int64(len(o.Bytes))
		}
		if n > limit-total {
			return 0, false
		}
		total += n
	}
	return total, true
}

// GET /api/v1/sync-roots/{rootID}/files/delta?path=/foo.bin
// Returns per-block signatures of the current server version so the client can
// diff locally and upload only changed blocks. When no server version exists or
// it is at/below the delta threshold, responds delta_available=false so the
// client falls back to a full upload.
func (h *DeltaHandler) DeltaRequest(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	rootID, err := uuid.Parse(chi.URLParam(r, "rootID"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidRootID, "invalid root id")
		return
	}
	root, err := h.syncRoots.GetSyncRoot(r.Context(), rootID, claims.UserID)
	if err != nil {
		writeError(w, http.StatusNotFound, ErrSyncRootNotFound, "sync root not found")
		return
	}

	cleanPath, err := sanitizePath(r.URL.Query().Get("path"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidPath, "invalid path")
		return
	}

	dbFile, err := h.files.FindByPath(r.Context(), rootID, cleanPath)
	if errors.Is(err, repository.ErrNotFound) || (err == nil && (dbFile.IsDeleted || dbFile.IsDir)) {
		// No usable server version — client must upload in full.
		writeJSON(w, http.StatusOK, map[string]any{"delta_available": false})
		return
	}
	if err != nil {
		slog.Error("delta request: file lookup failed", "path", cleanPath, "error", err)
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	if dbFile.Size <= delta.MinDeltaSize {
		writeJSON(w, http.StatusOK, map[string]any{"delta_available": false})
		return
	}

	// Prefer the persisted block-signature cache (files.block_hashes):
	// UploadFile fills it on every write, so the hot read path serves it
	// directly without re-hashing the file. A NULL/unparsable cache (pre-migration
	// rows, sub-threshold history) falls back to on-the-fly hashing below.
	sigs, ok := decodeBlockHashes(dbFile.BlockHashes)
	if !ok {
		f, err := h.storage.Open(claims.UserID, root.ID.String(), cleanPath)
		if err != nil {
			writeError(w, http.StatusNotFound, ErrFileNotFound, "file not found")
			return
		}
		defer f.Close()

		sigs, err = delta.BlockSignatures(f, delta.BlockSize)
		if err != nil {
			slog.Error("delta request: block signatures failed", "path", cleanPath, "error", err)
			writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
			return
		}
	}

	writeJSON(w, http.StatusOK, map[string]any{
		"delta_available": true,
		"block_size":      delta.BlockSize,
		"server_version":  dbFile.ServerVersion,
		"signatures":      sigs,
	})
}

// decodeBlockHashes parses a file row's cached block_hashes JSONB into
// signatures. ok is false when the cache is absent (NULL) or unparsable, so the
// caller falls back to hashing the file on the fly.
func decodeBlockHashes(raw []byte) (sigs []delta.Signature, ok bool) {
	if len(raw) == 0 {
		return nil, false
	}
	if err := json.Unmarshal(raw, &sigs); err != nil {
		return nil, false
	}
	return sigs, true
}

// deltaApplyRequest is the wire body of a delta-apply call. Each op carries
// exactly one of copy or data; literal data is base64 so the plan stays JSON.
type deltaApplyRequest struct {
	Path         string `json:"path"`
	ExpectedHash string `json:"expected_hash"` // hex BLAKE3 of the reconstructed file
	MTime        string `json:"mtime"`         // RFC3339, optional
	Ops          []struct {
		Copy *struct {
			Offset int64 `json:"offset"`
			Length int64 `json:"length"`
		} `json:"copy"`
		Data string `json:"data"` // base64
	} `json:"ops"`
}

// decodeOps translates the wire ops into delta.Op values, rejecting any op that
// is neither a clean copy nor data.
func decodeOps(req *deltaApplyRequest) ([]delta.Op, error) {
	ops := make([]delta.Op, 0, len(req.Ops))
	for i, o := range req.Ops {
		switch {
		case o.Copy != nil && o.Data == "":
			ops = append(ops, delta.Copy{SrcOffset: o.Copy.Offset, Length: o.Copy.Length})
		case o.Copy == nil && o.Data != "":
			raw, err := base64.StdEncoding.DecodeString(o.Data)
			if err != nil {
				return nil, errors.New("op " + strconv.Itoa(i) + ": invalid base64 data")
			}
			ops = append(ops, delta.Data{Bytes: raw})
		default:
			return nil, errors.New("op " + strconv.Itoa(i) + ": must carry exactly one of copy/data")
		}
	}
	return ops, nil
}

// POST /api/v1/sync-roots/{rootID}/files/delta/apply
// Reconstructs the full file from the client's copy/data plan against the
// current server version, verifies the declared content hash, then commits
// through the Sync Coordinator (version check, conflict, quota, SSE). If-Match
// carries the client's known server_version (RFC 7232).
func (h *DeltaHandler) DeltaApply(w http.ResponseWriter, r *http.Request) {
	claims := middleware.ClaimsFromContext(r.Context())
	rootID, err := uuid.Parse(chi.URLParam(r, "rootID"))
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidRootID, "invalid root id")
		return
	}
	root, err := h.syncRoots.GetSyncRoot(r.Context(), rootID, claims.UserID)
	if err != nil {
		writeError(w, http.StatusNotFound, ErrSyncRootNotFound, "sync root not found")
		return
	}

	if !h.acquire(claims.UserID) {
		w.Header().Set("Retry-After", "5")
		writeError(w, http.StatusTooManyRequests, ErrDeltaBusy, "too many concurrent delta requests")
		return
	}
	defer h.release(claims.UserID)

	var req deltaApplyRequest
	bodyLimit := h.maxBody
	if lim := h.maxBytes*2 + (1 << 20); lim < bodyLimit {
		bodyLimit = lim
	}
	r.Body = http.MaxBytesReader(w, r.Body, bodyLimit)
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		var tooBig *http.MaxBytesError
		if errors.As(err, &tooBig) {
			writeError(w, http.StatusRequestEntityTooLarge, ErrDeltaTooLarge, "delta plan too large")
			return
		}
		writeError(w, http.StatusBadRequest, ErrInvalidBody, "invalid request body")
		return
	}
	if len(req.Ops) > h.maxOps {
		writeError(w, http.StatusUnprocessableEntity, ErrDeltaTooLarge, "too many delta ops")
		return
	}
	cleanPath, err := sanitizePath(req.Path)
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrInvalidPath, "invalid path")
		return
	}
	expectedHash, err := hex.DecodeString(req.ExpectedHash)
	if err != nil || len(expectedHash) == 0 {
		writeError(w, http.StatusBadRequest, ErrUploadFields, "expected_hash required")
		return
	}
	ops, err := decodeOps(&req)
	if err != nil {
		writeError(w, http.StatusBadRequest, ErrDeltaInvalidOp, err.Error())
		return
	}

	// Delta only applies against an existing, non-deleted server version — the
	// copy ops reference its bytes. A vanished base means the client must fall
	// back to a full upload.
	base, err := h.files.FindByPath(r.Context(), rootID, cleanPath)
	if errors.Is(err, repository.ErrNotFound) || (err == nil && (base.IsDeleted || base.IsDir)) {
		writeError(w, http.StatusUnprocessableEntity, ErrDeltaNoBase, "no server base for delta")
		return
	}
	if err != nil {
		slog.Error("delta apply: base lookup failed", "path", cleanPath, "error", err)
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	// Size the result before any byte is rebuilt: it must fit the upload
	// maximum and, net of the version it replaces, the user's quota headroom.
	target, ok := plannedSize(ops, h.maxBytes)
	if !ok {
		writeError(w, http.StatusUnprocessableEntity, ErrDeltaFailed, "reconstruction failed")
		return
	}
	if h.quota != nil {
		add := target - base.Size
		if add < 0 {
			add = 0
		}
		if err := h.quota.CheckHeadroom(r.Context(), claims.UserID, add); err != nil {
			if errors.Is(err, quota.ErrExceeded) {
				writeError(w, http.StatusInsufficientStorage, ErrQuotaExceeded, "storage quota exceeded")
				return
			}
			slog.Error("delta apply: quota check failed", "path", cleanPath, "error", err)
			writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
			return
		}
	}

	oldFile, err := h.storage.Open(claims.UserID, root.ID.String(), cleanPath)
	if err != nil {
		writeError(w, http.StatusUnprocessableEntity, ErrDeltaNoBase, "no server base for delta")
		return
	}
	defer oldFile.Close()

	stagingPath, staging, err := h.storage.CreateStaging(claims.UserID, root.ID.String(), cleanPath)
	if err != nil {
		slog.Error("delta apply: creating staging failed", "path", cleanPath, "error", err)
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}
	written, actualHash, err := delta.Reconstruct(oldFile, ops, staging, h.maxBytes)
	staging.Close()
	if err != nil {
		_ = h.storage.DeleteFile(claims.UserID, root.ID.String(), stagingPath)
		writeError(w, http.StatusUnprocessableEntity, ErrDeltaFailed, "reconstruction failed")
		return
	}

	// Verify the rebuilt file hashes to what the client promised before we let
	// the coordinator commit it — a bad plan never replaces the server file.
	if hex.EncodeToString(actualHash) != hex.EncodeToString(expectedHash) {
		_ = h.storage.DeleteFile(claims.UserID, root.ID.String(), stagingPath)
		writeError(w, http.StatusUnprocessableEntity, ErrContentHashMismatch, "content hash mismatch")
		return
	}

	mtime := time.Now()
	if req.MTime != "" {
		if t, perr := time.Parse(time.RFC3339, req.MTime); perr == nil {
			mtime = t
		}
	}

	var ifMatch *int64
	if hdr := r.Header.Get("If-Match"); hdr != "" && hdr != "*" {
		v, perr := strconv.ParseInt(hdr, 10, 64)
		if perr != nil {
			_ = h.storage.DeleteFile(claims.UserID, root.ID.String(), stagingPath)
			writeError(w, http.StatusBadRequest, ErrUploadFields, "invalid If-Match header")
			return
		}
		ifMatch = &v
	}

	result, err := h.coordinator.UploadFile(r.Context(), syncpkg.UploadCmd{
		UserID:      claims.UserID,
		ActorUserID: claims.UserID,
		SyncRootID:  rootID,
		Path:        cleanPath,
		StagingPath: stagingPath,
		Size:        written,
		ContentHash: actualHash,
		MTime:       mtime,
		IfMatch:     ifMatch,
	})
	if err != nil {
		_ = h.storage.DeleteFile(claims.UserID, root.ID.String(), stagingPath)
		if errors.Is(err, quota.ErrExceeded) {
			writeError(w, http.StatusInsufficientStorage, ErrQuotaExceeded, "storage quota exceeded")
			return
		}
		slog.Error("delta apply: coordinator failed", "path", cleanPath, "error", err)
		writeError(w, http.StatusInternalServerError, ErrInternal, "internal error")
		return
	}

	writeUploadResult(w, h.storage, claims.UserID, root.ID.String(), stagingPath, result)
}
