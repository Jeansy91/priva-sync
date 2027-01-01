package sync

import (
	"context"
	"fmt"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"privasync/server/internal/bus"
	"privasync/server/internal/model"
	"privasync/server/internal/outbox"
	"privasync/server/internal/repository"
	sseevents "privasync/server/internal/sse/events"
	"privasync/server/internal/storage"
)

// DeleteCmd describes a soft-delete of a single file. Quota-neutral on the
// "headroom" axis: bytes move from Used into Trash, total stays.
type DeleteCmd struct {
	UserID      uuid.UUID
	ActorUserID uuid.UUID // ADR-0013, same semantics as on UploadCmd
	SyncRootID  uuid.UUID
	Path        string
	// IfMatch mirrors UploadCmd/MoveCmd semantics (RFC 7232): when set, the
	// delete only goes through if the row is still at that version. Without
	// it a delete is a blind write — a client that went offline, deleted
	// locally and came back would remove someone else's newer edit with no
	// conflict surfacing anywhere. nil keeps the unconditional behaviour, so
	// older clients are unaffected.
	IfMatch *int64
}

// DeleteResult tells the adapter what happened. File is the post-delete row
// (IsDeleted=true, TrashPath set) on the happy path, or the current
// server-side row when Conflict says the version moved on.
type DeleteResult struct {
	File     *model.File
	Conflict ConflictKind
}

// DeleteSubtreeCmd describes a recursive soft-delete of every descendant at
// or below Path. The coordinator publishes one FileTrashed with the sum of
// their bytes.
type DeleteSubtreeCmd struct {
	UserID      uuid.UUID
	ActorUserID uuid.UUID // ADR-0013, same semantics as on UploadCmd
	SyncRootID  uuid.UUID
	Path        string
}

// DeleteSubtreeResult counts what was soft-deleted (files only, no dirs).
//
// It used to carry every trashed row, which made a cascade over a large
// subtree hold the whole subtree in memory a second time. The only
// caller sums the sizes and takes the length for an audit entry, so that is
// what it returns.
type DeleteSubtreeResult struct {
	Count int
	Bytes int64
}

// DeleteSyncRootCmd describes the destructive removal of an entire sync root.
// The coordinator owns the TX so the cascade-delete and the quota release
// commit together via the SyncRootDeleted bus event.
type DeleteSyncRootCmd struct {
	UserID     uuid.UUID
	SyncRootID uuid.UUID
}

// DeleteSyncRootResult carries the byte sizes released so callers (handlers,
// SSE) can echo the same numbers without re-querying. RevokedShares lists
// every user-share that was cascaded so the handler can publish
// ShareRevoked SSE events to the recipients. See ADR-0010.
type DeleteSyncRootResult struct {
	UsedBytes     int64
	TrashBytes    int64
	RevokedShares []repository.DeletedShare
}

// DeleteFile soft-deletes a single file through the outbox pipeline.
// Directory cascade is the adapter's job — this method handles one file row and
// refuses a folder with repository.ErrPathIsDirectory.
func (c *Impl) DeleteFile(ctx context.Context, cmd DeleteCmd) (DeleteResult, error) {
	root, err := c.syncRoots.GetSyncRoot(ctx, cmd.SyncRootID, cmd.UserID)
	if err != nil {
		return DeleteResult{}, fmt.Errorf("authorize: %w", err)
	}

	existing, err := c.files.FindByPath(ctx, cmd.SyncRootID, cmd.Path)
	if err != nil {
		return DeleteResult{}, err
	}
	if existing.IsDeleted {
		return DeleteResult{}, repository.ErrNotFound
	}
	if existing.IsDir {
		return DeleteResult{}, repository.ErrPathIsDirectory
	}
	// Only a client that stated which version it means gets the guarantee;
	// one that sends no If-Match keeps the historical unconditional delete.
	if cmd.IfMatch != nil && existing.ServerVersion != *cmd.IfMatch {
		return DeleteResult{File: existing, Conflict: ConflictVersionMismatch}, nil
	}

	trashPath := storage.BuildTrashPath(cmd.Path, time.Now())
	actor := resolveActor(cmd.ActorUserID, cmd.UserID)

	var deleted *model.File
	var revoked []uuid.UUID
	err = c.withRootTx(ctx, cmd.SyncRootID, func(tx pgx.Tx, batch *outbox.Batch) error {
		var err error
		// The files row before the shares: a move locks them in this order.
		deleted, err = c.trash.SoftDeleteTx(ctx, tx, cmd.SyncRootID, cmd.Path, trashPath, actor)
		if err != nil {
			return err
		}
		if deleted.IsDir {
			return repository.ErrPathIsDirectory
		}
		if err := c.files.KeepDirectoryTx(ctx, tx, cmd.SyncRootID, cmd.Path); err != nil {
			return err
		}
		// Shares anchored at the path die with it (no stale access for a
		// later folder of the same name).
		revoked, err = c.revokeSharesTx(ctx, tx, batch, cmd.SyncRootID, cmd.Path)
		if err != nil {
			return err
		}
		if err := batch.Add(TrashPayload{
			UserID: cmd.UserID, RootID: root.ID, From: cmd.Path, To: trashPath,
		}); err != nil {
			return err
		}
		if err := PublishDurable(batch, cmd.UserID, sseevents.FileDeleted{
			RootID: root.ID, FileID: deleted.ID, Path: deleted.Path,
		}); err != nil {
			return err
		}
		if err := PublishDurable(batch, cmd.UserID, sseevents.TrashAdded{
			RootID: root.ID, FileID: deleted.ID, Path: deleted.Path,
			Size: deleted.Size, TrashPath: trashPath,
		}); err != nil {
			return err
		}
		if err := PublishDurable(batch, cmd.UserID, sseevents.QuotaUpdated{}); err != nil {
			return err
		}
		return c.bus.PublishCritical(ctx, tx, bus.FileTrashed{
			UserID: cmd.UserID, RootID: root.ID, FileID: deleted.ID, Bytes: deleted.Size,
		})
	})
	if err != nil {
		return DeleteResult{}, err
	}
	c.dropShareSidecars(revoked)
	return DeleteResult{File: deleted}, nil
}

// DeleteSubtree cascade-trashes every descendant at or below cmd.Path. Each
// file row gets what DeleteFile does to one (soft delete + outbox trash + SSE),
// directory rows are marked deleted with an SSE notification. All of it is one
// transaction, written a page of rows at a time: an abort leaves the folder as
// it was (ADR-0108).
func (c *Impl) DeleteSubtree(ctx context.Context, cmd DeleteSubtreeCmd) (DeleteSubtreeResult, error) {
	root, err := c.syncRoots.GetSyncRoot(ctx, cmd.SyncRootID, cmd.UserID)
	if err != nil {
		return DeleteSubtreeResult{}, fmt.Errorf("authorize: %w", err)
	}
	actor := resolveActor(cmd.ActorUserID, cmd.UserID)
	var res DeleteSubtreeResult
	var revoked []uuid.UUID
	err = c.withRootTx(ctx, root.ID, func(tx pgx.Tx, batch *outbox.Batch) error {
		hasDirs := false
		err := c.files.EachSubtreePageTx(ctx, tx, root.ID, cmd.Path, func(page []model.File) error {
			var fileIDs, dirIDs []uuid.UUID
			var trashPaths []string
			trashPathOf := make(map[uuid.UUID]string, len(page))
			now := time.Now()
			for _, row := range page {
				hasDirs = hasDirs || row.IsDir || row.Path != cmd.Path
				if row.IsDir {
					dirIDs = append(dirIDs, row.ID)
					continue
				}
				trashPath := storage.BuildTrashPath(row.Path, now)
				fileIDs = append(fileIDs, row.ID)
				trashPaths = append(trashPaths, trashPath)
				trashPathOf[row.ID] = trashPath
			}
			sizes, err := c.trash.SoftDeleteManyTx(ctx, tx, root.ID, fileIDs, trashPaths, actor)
			if err != nil {
				return err
			}
			if err := c.trash.MarkDeletedManyTx(ctx, tx, dirIDs); err != nil {
				return err
			}
			// One group per row, in path order.
			groups := make([][]outbox.Payload, 0, len(page))
			for _, row := range page {
				deleted := NewTypedSSEPayload(cmd.UserID, sseevents.FileDeleted{
					RootID: root.ID, FileID: row.ID, Path: row.Path,
				})
				if row.IsDir {
					groups = append(groups, []outbox.Payload{deleted})
					continue
				}
				size, ok := sizes[row.ID]
				if !ok {
					continue
				}
				res.Count++
				res.Bytes += size
				groups = append(groups, []outbox.Payload{
					TrashPayload{UserID: cmd.UserID, RootID: root.ID, From: row.Path, To: trashPathOf[row.ID]},
					deleted,
					NewTypedSSEPayload(cmd.UserID, sseevents.TrashAdded{
						RootID: root.ID, FileID: row.ID, Path: row.Path,
						Size: size, TrashPath: trashPathOf[row.ID],
					}),
					NewTypedSSEPayload(cmd.UserID, sseevents.QuotaUpdated{}),
				})
			}
			return c.outbox.InsertGroups(ctx, tx, groups)
		})
		if err != nil {
			return err
		}
		// The files rows before the shares, the users row last (ADR-0097).
		revoked, err = c.revokeSharesTx(ctx, tx, batch, root.ID, cmd.Path)
		if err != nil {
			return err
		}
		// Enqueued last, so it runs after the files have gone to the trash.
		if hasDirs {
			if err := batch.Add(PrunePayload{UserID: cmd.UserID, RootID: root.ID, From: cmd.Path}); err != nil {
				return err
			}
		}
		if res.Count == 0 {
			return nil
		}
		return c.bus.PublishCritical(ctx, tx, bus.FileTrashed{
			UserID: cmd.UserID, RootID: root.ID, Bytes: res.Bytes,
		})
	})
	if err != nil {
		return DeleteSubtreeResult{}, err
	}
	c.dropShareSidecars(revoked)
	return res, nil
}

// DeleteSyncRoot drops the whole sync root in one TX and releases its
// used/trash bytes via the SyncRootDeleted bus event. Storage cleanup is the
// caller's responsibility (the coordinator has no storage handle).
func (c *Impl) DeleteSyncRoot(ctx context.Context, cmd DeleteSyncRootCmd) (DeleteSyncRootResult, error) {
	if _, err := c.syncRoots.GetSyncRoot(ctx, cmd.SyncRootID, cmd.UserID); err != nil {
		return DeleteSyncRootResult{}, err
	}

	var sizes *repository.SyncRootSizes
	var grants []repository.DeletedShare
	var shareIDs []uuid.UUID
	err := c.withRootTx(ctx, cmd.SyncRootID, func(tx pgx.Tx, _ *outbox.Batch) error {
		var err error
		sizes, err = c.syncRoots.SumSyncRootSizesTx(ctx, tx, cmd.SyncRootID)
		if err != nil {
			return err
		}
		grants, shareIDs, err = c.syncRoots.DeleteSyncRootTx(ctx, tx, cmd.SyncRootID, cmd.UserID)
		if err != nil {
			return err
		}
		return c.bus.PublishCritical(ctx, tx, bus.SyncRootDeleted{
			UserID: cmd.UserID, RootID: cmd.SyncRootID,
			UsedBytes: sizes.UsedBytes, TrashBytes: sizes.TrashBytes,
		})
	})
	if err != nil {
		return DeleteSyncRootResult{}, err
	}
	c.syncRoots.DeleteSyncRootMetaCleanup(cmd.SyncRootID, shareIDs)
	return DeleteSyncRootResult{
		UsedBytes:     sizes.UsedBytes,
		TrashBytes:    sizes.TrashBytes,
		RevokedShares: grants,
	}, nil
}
