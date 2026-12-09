package sync

import (
	"context"
	"log/slog"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"privasync/server/internal/model"
	"privasync/server/internal/outbox"
	"privasync/server/internal/repository"
	sseevents "privasync/server/internal/sse/events"
)

// Shares are anchored to a path inside a sync root, so the coordinator keeps
// them in step with the tree: a move re-anchors them (inside the repository's
// move transaction), a delete revokes them in the delete's own transaction.
// Without this a share kept pointing at a path that a different, unrelated
// folder could later occupy.

// revokeSharesTx ends every share at or below path and queues a durable
// ShareRevoked to the owner and to each recipient. It returns the aggregate ids
// so the caller can drop their sidecar snapshots after the commit.
func (c *Impl) revokeSharesTx(ctx context.Context, tx pgx.Tx, batch *outbox.Batch, rootID uuid.UUID, path string) ([]uuid.UUID, error) {
	revoked, err := repository.RevokeSharesAtOrBelowTx(ctx, tx, rootID, path)
	if err != nil {
		return nil, err
	}
	ids := make([]uuid.UUID, 0, len(revoked))
	for _, rs := range revoked {
		ids = append(ids, rs.ShareID)
		// Public links are addressed by the aggregate id; user shares by the
		// per-recipient grant id, which is the recipient's mount anchor.
		if rs.ShareType != model.ShareTypeUser {
			if err := PublishDurable(batch, rs.OwnerID, sseevents.ShareRevoked{ShareID: rs.ShareID}); err != nil {
				return nil, err
			}
			continue
		}
		if len(rs.Grants) == 0 {
			if err := PublishDurable(batch, rs.OwnerID, sseevents.ShareRevoked{ShareID: rs.ShareID}); err != nil {
				return nil, err
			}
		}
		for _, g := range rs.Grants {
			if err := PublishDurable(batch, rs.OwnerID, sseevents.ShareRevoked{ShareID: g.ID}); err != nil {
				return nil, err
			}
			if g.TargetUserID != nil {
				if err := PublishDurable(batch, *g.TargetUserID, sseevents.ShareRevoked{ShareID: g.ID}); err != nil {
					return nil, err
				}
			}
		}
	}
	return ids, nil
}

// revokeSharesUnder revokes the shares at or below path in a transaction of its
// own. DeleteSubtree uses it up front: its cascade trashes row by row, and the
// shares must not outlive the first of them.
func (c *Impl) revokeSharesUnder(ctx context.Context, rootID uuid.UUID, path string) error {
	var ids []uuid.UUID
	err := c.withMutationTx(ctx, func(tx pgx.Tx, batch *outbox.Batch) error {
		var err error
		ids, err = c.revokeSharesTx(ctx, tx, batch, rootID, path)
		return err
	})
	if err != nil {
		return err
	}
	c.dropShareSidecars(ids)
	return nil
}

// dropShareSidecars removes the on-disk snapshots of revoked shares.
func (c *Impl) dropShareSidecars(ids []uuid.UUID) {
	if len(ids) == 0 || c.storage == nil {
		return
	}
	if err := c.storage.DeleteShareMetas(ids); err != nil {
		slog.Warn("share sidecar cleanup failed", "error", err)
	}
}

// refreshShareSidecars rewrites the snapshots of the shares now anchored at or
// below path, after a move changed their path. Best effort: the database is the
// authority, the snapshot only feeds disaster recovery.
func (c *Impl) refreshShareSidecars(ctx context.Context, rootID uuid.UUID, path string) {
	if c.storage == nil {
		return
	}
	repo := repository.NewShareRepository(c.pool, c.storage)
	shares, err := repo.ListSharesAtOrBelow(ctx, rootID, path)
	if err != nil {
		slog.Warn("share sidecar refresh after move failed", "root_id", rootID, "path", path, "error", err)
		return
	}
	repo.WriteShareSidecars(shares)
}
