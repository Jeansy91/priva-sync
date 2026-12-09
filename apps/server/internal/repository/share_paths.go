package repository

import (
	"context"
	"fmt"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"privasync/server/internal/model"
)

// A share is anchored to a path string inside a sync root. These helpers keep
// that anchor honest when the tree under it changes: a move carries the share
// along, a delete ends it. They run inside the transaction of the mutation
// itself, so the files and the shares never disagree about where a shared
// folder is -- and a new folder reusing the old name never inherits access.

// atOrBelowSQL matches shares anchored at $2 or anywhere below it. A share on
// "/a" is hit by "/a" and "/a/b", never by "/ab".
const atOrBelowSQL = `s.sync_root_id = $1 AND (s.path = $2 OR starts_with(s.path, rtrim($2, '/') || '/'))`

// RevokedShare describes a share torn down because its path went away: the
// owner and each recipient grant need a ShareRevoked event.
type RevokedShare struct {
	ShareID   uuid.UUID
	OwnerID   uuid.UUID
	ShareType model.ShareType
	// Grants are the recipient grants the share had (user shares only); the
	// grant id is the recipient's mount anchor.
	Grants []DeletedShare
}

// RevokeSharesAtOrBelowTx deletes every share anchored at path or below it
// (grants cascade) and reports what was removed. Used when the shared path, or
// one of its ancestors, is deleted.
func RevokeSharesAtOrBelowTx(ctx context.Context, tx pgx.Tx, syncRootID uuid.UUID, path string) ([]RevokedShare, error) {
	rows, err := tx.Query(ctx, `
		SELECT s.id, s.user_id, s.share_type
		FROM shares s
		WHERE `+atOrBelowSQL+`
		FOR UPDATE`, syncRootID, path)
	if err != nil {
		return nil, fmt.Errorf("finding shares under %s: %w", path, err)
	}
	var out []RevokedShare
	for rows.Next() {
		var rs RevokedShare
		if err := rows.Scan(&rs.ShareID, &rs.OwnerID, &rs.ShareType); err != nil {
			rows.Close()
			return nil, err
		}
		out = append(out, rs)
	}
	rows.Close()
	if err := rows.Err(); err != nil {
		return nil, err
	}
	if len(out) == 0 {
		return nil, nil
	}

	for i := range out {
		grows, err := tx.Query(ctx,
			`SELECT id, target_user_id FROM share_grants WHERE share_id = $1`, out[i].ShareID)
		if err != nil {
			return nil, err
		}
		for grows.Next() {
			var g DeletedShare
			if err := grows.Scan(&g.ID, &g.TargetUserID); err != nil {
				grows.Close()
				return nil, err
			}
			out[i].Grants = append(out[i].Grants, g)
		}
		grows.Close()
		if err := grows.Err(); err != nil {
			return nil, err
		}
		if _, err := tx.Exec(ctx, `DELETE FROM shares WHERE id = $1`, out[i].ShareID); err != nil {
			return nil, fmt.Errorf("revoking share %s: %w", out[i].ShareID, err)
		}
	}
	return out, nil
}

// RewriteSharePathsTx re-anchors every share at or below from onto to,
// keeping each share's suffix: moving "/a" to "/b" turns a share on "/a/x"
// into one on "/b/x".
func RewriteSharePathsTx(ctx context.Context, tx pgx.Tx, syncRootID uuid.UUID, from, to string) error {
	_, err := tx.Exec(ctx, `
		UPDATE shares s
		SET path = $3 || substring(s.path FROM length($2) + 1)
		WHERE `+atOrBelowSQL, syncRootID, from, to)
	if err != nil {
		return fmt.Errorf("moving shares from %s to %s: %w", from, to, err)
	}
	return nil
}

// ListSharesAtOrBelow returns the shares anchored at path or below it, for
// callers that mirror share rows into their sidecar snapshots.
func (r *ShareRepository) ListSharesAtOrBelow(ctx context.Context, syncRootID uuid.UUID, path string) ([]model.Share, error) {
	rows, err := r.db.Query(ctx,
		`SELECT `+prefixedShareColumns("s")+` FROM shares s WHERE `+atOrBelowSQL, syncRootID, path)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	var out []model.Share
	for rows.Next() {
		var s model.Share
		if err := scanShare(rows, &s); err != nil {
			return nil, err
		}
		out = append(out, s)
	}
	return out, rows.Err()
}

// WriteShareSidecars refreshes the on-disk snapshots of the given shares.
func (r *ShareRepository) WriteShareSidecars(shares []model.Share) {
	for i := range shares {
		r.writeMeta(&shares[i])
	}
}
