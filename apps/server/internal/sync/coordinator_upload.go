package sync

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"privasync/server/internal/bus"
	"privasync/server/internal/delta"
	"privasync/server/internal/model"
	"privasync/server/internal/outbox"
	"privasync/server/internal/repository"
	sseevents "privasync/server/internal/sse/events"
	"privasync/server/internal/storage"
)

// UploadCmd describes one file upload after the bytes have been assembled
// and live at StagingPath. The coordinator owns the rest: version check,
// quota, persistence, side-effects.
//
// ActorUserID is the user who actually triggered the write. For own-root
// uploads it equals UserID; for mount uploads it is the recipient, while
// UserID stays the giver (storage owner). The coordinator records it as
// `files.last_modifier_user_id`. See ADR-0013.
type UploadCmd struct {
	UserID      uuid.UUID
	ActorUserID uuid.UUID
	SyncRootID  uuid.UUID
	Path        string    // target path in the sync root
	StagingPath string    // where assembled bytes currently live (inside the same root)
	Size        int64     // written bytes
	ContentHash []byte    // BLAKE3 of the assembled bytes
	MTime       time.Time // client-provided mtime, or NOW if zero

	// BlockSignatures are the delta-sync block signatures of the very bytes
	// the caller just wrote, when it could produce them for free while
	// streaming (the chunked-upload path). Left nil, the coordinator
	// reads the staging file to derive them.
	BlockSignatures []delta.Signature

	// IfMatch is the value of the HTTP If-Match request header parsed as the
	// caller's known server_version. nil means the client sent no header —
	// the coordinator treats that as "no opinion" and routes any version
	// mismatch through the real-Conflict path. With a value, a mismatch
	// becomes a version-Conflict (HTTP 409 + staging cleanup, no
	// Conflict-Row, no Loser-Path).
	IfMatch *int64
}

// ConflictKind discriminates the two failure modes a coordinator can produce.
type ConflictKind int

const (
	ConflictNone            ConflictKind = iota
	ConflictVersionMismatch              // client sent If-Match and lost — HTTP 409
	ConflictReal                         // no If-Match → Loser-Path materialised
)

// UploadResult tells the adapter what happened so it can render the HTTP
// response. File is always populated (latest authoritative row); ConflictPath
// is set only for ConflictReal.
type UploadResult struct {
	File         *model.File
	Conflict     ConflictKind
	ConflictPath string
}

// UploadFile drives the upload pipeline. The bytes already exist at
// cmd.StagingPath inside the user's sync-root directory (the chunk-assembly
// adapter placed them there).
func (c *Impl) UploadFile(ctx context.Context, cmd UploadCmd) (UploadResult, error) {
	// Central path rules (length, depth, reserved storage names) hold for every
	// adapter -- REST, WebDAV and the assembler all arrive here.
	if err := storage.ValidateUserPath(cmd.Path); err != nil {
		return UploadResult{}, err
	}

	if cmd.Path == "/" {
		return UploadResult{}, repository.ErrPathIsDirectory
	}

	// Phase 1 — Authorize.
	root, err := c.syncRoots.GetSyncRoot(ctx, cmd.SyncRootID, cmd.UserID)
	if err != nil {
		return UploadResult{}, fmt.Errorf("authorize: %w", err)
	}

	// Phase 2 — Quota-Gate. We know the actual Size at this point (bytes
	// already assembled). Pre-staging Content-Length gating is the
	// adapter's job and lives one level up.
	var oldSize int64
	if existing, err := c.files.FindByPath(ctx, cmd.SyncRootID, cmd.Path); err == nil {
		oldSize = existing.Size
	}
	if err := c.quota.CheckHeadroom(ctx, cmd.UserID, cmd.Size-oldSize); err != nil {
		return UploadResult{}, err
	}

	// Phase 3 — evaluate against the current row, then commit row and
	// side-effects in one TX (ADR-0097).
	//
	// Conflict-Diskrimination (RFC 7232 semantics):
	//   • If-Match present, value matches existing server_version → upsert
	//   • If-Match present, value mismatches                       → ConflictVersionMismatch (HTTP 409)
	//   • If-Match absent (or `*`), file already exists at path    → ConflictReal (Loser-Path)
	//   • If-Match absent, file does not yet exist                 → upsert
	//
	// The row is read without a lock first; a path that finds it different
	// under the lock reports errRowChanged and the upload is judged anew.
	for range maxUploadEvaluations {
		existing, err := c.files.FindByPath(ctx, cmd.SyncRootID, cmd.Path)
		if errors.Is(err, repository.ErrNotFound) {
			existing = nil
		} else if err != nil {
			return UploadResult{}, err
		}

		// A folder is never overwritten, nor given a conflict copy of its own.
		if existing != nil && existing.IsDir {
			return UploadResult{}, repository.ErrPathIsDirectory
		}

		var res UploadResult
		switch {
		// "Real conflict" is only reachable when the client did not opt into
		// the optimistic check: a live file at the same path means the client
		// wrote blind and must lose.
		case cmd.IfMatch == nil && existing != nil:
			// Identical bytes are not a conflict: there is nothing to lose and
			// nothing to choose between. A client lands here whenever it does
			// not know the file's server_version — a re-added sync root, a lost
			// upload response, a retried request — and must simply learn the
			// current version. The hash is the server's own (computed while the
			// bytes were written), never the client's claim.
			if !sameContent(existing, cmd) {
				return c.realConflict(ctx, cmd, root.ID, existing)
			}
			res, err = c.acceptIdentical(ctx, cmd, root.ID, existing)
		default:
			res, err = c.storeUpload(ctx, cmd, root.ID)
		}
		if !errors.Is(err, errRowChanged) {
			return res, err
		}
	}
	return UploadResult{}, fmt.Errorf("upload %s: %w", cmd.Path, errRowChanged)
}

// maxUploadEvaluations bounds how often one upload is judged again because its
// target row changed between the read and the lock.
const maxUploadEvaluations = 5

var errRowChanged = errors.New("file row changed during upload")

// storeUpload writes the uploaded bytes as the file's new version. The row
// (ancestors and version check included), the rename of the staging file, the
// SSE events and the quota booking commit together or not at all.
func (c *Impl) storeUpload(ctx context.Context, cmd UploadCmd, rootID uuid.UUID) (UploadResult, error) {
	mtime := cmd.MTime
	if mtime.IsZero() {
		mtime = time.Now()
	}
	actor := resolveActor(cmd.ActorUserID, cmd.UserID)
	// Reads the staging file, so it happens before the transaction opens.
	blockHashes := c.computeBlockHashes(cmd, rootID)

	var res UploadResult
	err := c.withRootTx(ctx, cmd.SyncRootID, func(tx pgx.Tx, batch *outbox.Batch) error {
		var prevSize int64
		current, err := c.files.FindByPathForUpdateTx(ctx, tx, cmd.SyncRootID, cmd.Path)
		switch {
		case errors.Is(err, repository.ErrNotFound):
		case err != nil:
			return err
		case cmd.IfMatch == nil:
			// A file appeared since the unlocked read: never overwrite blind.
			return errRowChanged
		case *cmd.IfMatch >= 0 && current.ServerVersion != *cmd.IfMatch:
			// Version-Conflict (RFC 7232): the client explicitly opted into
			// the optimistic check and lost. No Conflict-Row, no Loser-Path;
			// the adapter deletes the staging file and responds 409.
			res = UploadResult{File: current, Conflict: ConflictVersionMismatch}
			return nil
		default:
			prevSize = current.Size
		}

		file, err := c.files.UpsertTx(ctx, tx, &model.File{
			UserID:             cmd.UserID,
			SyncRootID:         cmd.SyncRootID,
			Path:               cmd.Path,
			Size:               cmd.Size,
			MTime:              mtime,
			ContentHash:        cmd.ContentHash,
			IsDeleted:          false,
			LastModifierUserID: &actor,
			BlockHashes:        blockHashes,
		})
		if err != nil {
			return err
		}
		if err := batch.Add(RenamePayload{
			UserID: cmd.UserID, RootID: rootID, From: cmd.StagingPath, To: cmd.Path,
		}); err != nil {
			return err
		}
		if err := PublishDurable(batch, cmd.UserID, sseevents.FileUploaded{
			RootID: rootID, Path: file.Path, File: newSSEFile(file),
		}); err != nil {
			return err
		}
		if err := PublishDurable(batch, cmd.UserID, sseevents.QuotaUpdated{}); err != nil {
			return err
		}
		res = UploadResult{File: file, Conflict: ConflictNone}
		return c.bus.PublishCritical(ctx, tx, bus.FileUploaded{
			UserID: cmd.UserID, RootID: rootID, FileID: file.ID,
			Bytes: cmd.Size, PrevBytes: prevSize,
		})
	})
	if err != nil {
		return UploadResult{}, err
	}
	return res, nil
}

// acceptIdentical answers a blind upload of exactly the bytes the live row
// already describes. The staging file is only discarded when those bytes are
// really on disk. When they are not -- lost, or their rename still waits in the
// outbox -- the staging file is renamed onto the target as well (ADR-0097). The
// row stays as it is: no new version, no conflict, no quota change.
//
// A second rename behind a still-queued first one is harmless: both carry the
// same bytes and each has its own staging file.
func (c *Impl) acceptIdentical(ctx context.Context, cmd UploadCmd, rootID uuid.UUID, existing *model.File) (UploadResult, error) {
	if c.storage.HasFile(cmd.UserID, rootID.String(), cmd.Path, existing.Size) {
		if err := c.storage.DeleteFile(cmd.UserID, rootID.String(), cmd.StagingPath); err != nil {
			slog.Warn("identical upload: staging cleanup failed", "path", cmd.Path, "error", err)
		}
		return UploadResult{File: existing, Conflict: ConflictNone}, nil
	}

	var res UploadResult
	err := c.withRootTx(ctx, cmd.SyncRootID, func(tx pgx.Tx, batch *outbox.Batch) error {
		current, err := c.files.FindByPathForUpdateTx(ctx, tx, cmd.SyncRootID, cmd.Path)
		if errors.Is(err, repository.ErrNotFound) {
			return errRowChanged
		}
		if err != nil {
			return err
		}
		if current.ID != existing.ID || current.ServerVersion != existing.ServerVersion || !sameContent(current, cmd) {
			return errRowChanged
		}
		res = UploadResult{File: current, Conflict: ConflictNone}
		return batch.Add(RenamePayload{
			UserID: cmd.UserID, RootID: rootID, From: cmd.StagingPath, To: cmd.Path,
		})
	})
	if err != nil {
		return UploadResult{}, err
	}
	return res, nil
}

// sameContent reports whether the upload carries exactly the bytes the live
// file already has. A missing hash on either side never counts as equal.
func sameContent(existing *model.File, cmd UploadCmd) bool {
	return len(cmd.ContentHash) > 0 &&
		existing.Size == cmd.Size &&
		bytes.Equal(existing.ContentHash, cmd.ContentHash)
}

// computeBlockHashes fills the delta-sync block-signature cache
// (files.block_hashes, ADR-0002) for the bytes this mutation writes.
// This is the single chokepoint for every byte-changing mutation (full upload
// and delta-apply both land here), so the cache can never drift from the file.
//
// A caller that streamed the bytes itself hands the signatures over ready-made;
// everyone else pays one read of the staging file. Either way it is purely an
// optimisation for the read path: signatures are only worth caching above the
// delta threshold (smaller files never get a delta offer), and any failure
// degrades to NULL so delta-request simply re-hashes on the fly — a cache miss
// must never fail an upload.
func (c *Impl) computeBlockHashes(cmd UploadCmd, rootID uuid.UUID) []byte {
	if cmd.Size <= delta.MinDeltaSize {
		return nil
	}
	sigs := cmd.BlockSignatures
	if sigs == nil {
		var err error
		if sigs, err = c.readBlockSignatures(cmd, rootID); err != nil {
			return nil
		}
	}
	raw, err := json.Marshal(sigs)
	if err != nil {
		slog.Warn("delta cache: marshal failed", "err", err, "path", cmd.Path)
		return nil
	}
	return raw
}

// readBlockSignatures derives the signatures from the staging bytes on disk —
// the fallback for callers that cannot produce them while writing.
func (c *Impl) readBlockSignatures(cmd UploadCmd, rootID uuid.UUID) ([]delta.Signature, error) {
	f, err := c.storage.Open(cmd.UserID, rootID.String(), cmd.StagingPath)
	if err != nil {
		slog.Warn("delta cache: open staging failed", "err", err, "path", cmd.Path)
		return nil, err
	}
	defer f.Close()

	sigs, err := delta.BlockSignatures(f, delta.BlockSize)
	if err != nil {
		slog.Warn("delta cache: block signatures failed", "err", err, "path", cmd.Path)
		return nil, err
	}
	return sigs, nil
}

// realConflict materialises a loser bytes path + Conflict-Row + Outbox
// (rename → sse conflict_added). Conflict mail is published reactively on
// the bus after commit so a rolled-back TX does not trigger SMTP.
func (c *Impl) realConflict(ctx context.Context, cmd UploadCmd, rootID uuid.UUID, existing *model.File) (UploadResult, error) {
	conflictPath := buildConflictPath(cmd.Path)

	file, err := c.materialiseConflictCopy(ctx, conflictMaterialization{
		UserID:       cmd.UserID,
		RootID:       rootID,
		FileID:       existing.ID,
		ConflictPath: conflictPath,
		OriginalPath: cmd.Path,
		LoserMTime:   cmd.MTime,
		StorageMove: RenamePayload{
			UserID: cmd.UserID, RootID: rootID, From: cmd.StagingPath, To: conflictPath,
		},
		KeptEvent: bus.FileConflictKept{
			UserID: cmd.UserID, RootID: rootID, FileID: existing.ID, Bytes: cmd.Size,
		},
		ResolveFile: func(context.Context, pgx.Tx) (*model.File, error) { return existing, nil },
	})
	if err != nil {
		return UploadResult{}, err
	}
	return UploadResult{File: file, Conflict: ConflictReal, ConflictPath: conflictPath}, nil
}
