package repository

import (
	"context"
	"errors"
	"fmt"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"privasync/server/internal/model"
)

// onLivePath runs fn in a transaction that holds the root's write lock, after
// checking that path is the root or a live row. Move and delete take the same
// lock, so a share can never be anchored to a path that is just leaving; one on
// a free path would expose whatever appears there later. A missing path is
// ErrNotFound.
func (r *ShareRepository) onLivePath(ctx context.Context, syncRootID uuid.UUID, path string, fn func(tx pgx.Tx) error) error {
	return inTx(ctx, r.db, func(tx pgx.Tx) error {
		if err := LockSyncRootTx(ctx, tx, syncRootID); err != nil {
			return err
		}
		if path != "/" {
			var live bool
			if err := tx.QueryRow(ctx,
				`SELECT EXISTS (SELECT 1 FROM files WHERE sync_root_id = $1 AND path = $2 AND NOT is_deleted)`,
				syncRootID, path,
			).Scan(&live); err != nil {
				return fmt.Errorf("checking share path: %w", err)
			}
			if !live {
				return ErrNotFound
			}
		}
		return fn(tx)
	})
}

// ensureShare returns the one share aggregate of shareType on a live path,
// creating it when there is none.
func (r *ShareRepository) ensureShare(ctx context.Context, ownerID, syncRootID uuid.UUID, path, shareType string) (*model.Share, error) {
	var s model.Share
	created := false
	err := r.onLivePath(ctx, syncRootID, path, func(tx pgx.Tx) error {
		err := scanShare(tx.QueryRow(ctx,
			`SELECT `+shareColumns+` FROM shares
			 WHERE user_id = $1 AND sync_root_id = $2 AND path = $3 AND share_type = $4
			 ORDER BY created_at LIMIT 1`,
			ownerID, syncRootID, path, shareType,
		), &s)
		if err == nil {
			return nil
		}
		if !errors.Is(err, pgx.ErrNoRows) {
			return fmt.Errorf("finding share: %w", err)
		}
		if err := scanShare(tx.QueryRow(ctx,
			`INSERT INTO shares (user_id, sync_root_id, path, share_type)
			 VALUES ($1, $2, $3, $4)
			 RETURNING `+shareColumns,
			ownerID, syncRootID, path, shareType,
		), &s); err != nil {
			return fmt.Errorf("creating share: %w", err)
		}
		created = true
		return nil
	})
	if err != nil {
		return nil, err
	}
	if created {
		r.writeMeta(&s)
	}
	return &s, nil
}
