package repository

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"privasync/server/internal/model"
)

// Deliverable reports whether the bytes at path are the ones the database
// describes (ADR-0104): no pending storage row of the root changes the path, an
// ancestor or anything below it, and row, when given, is still the live file at
// path. Both are read in one statement and thus from one snapshot.
//
// A copy only writes its destination, so its source stays deliverable. Deletes
// and prunes never change the bytes of a live path. Case is folded to cover
// case-insensitive data volumes.
func (r *FileRepository) Deliverable(ctx context.Context, syncRootID uuid.UUID, path string, row *model.File) (bool, error) {
	// path and every directory above it, the root included.
	chain := []string{path, "/"}
	chain = append(chain, dirAncestors(path)...)

	var rowID *uuid.UUID
	var version, seq int64
	if row != nil {
		rowID, version, seq = &row.ID, row.ServerVersion, row.Seq
	}
	// '0' is the byte after '/', which bounds everything below path.
	below := strings.TrimSuffix(path, "/")

	// Equality and range are separate subqueries so that each is an index
	// condition (idx_outbox_open_delivery_*): an OR would scan every open row of
	// the root, and so can "= ANY" on the second index column. The CASE
	// expression keeps every other index out (ADR-0108).
	var ok bool
	err := r.db.QueryRow(ctx, `
		SELECT
		  NOT EXISTS (
		    SELECT 1 FROM unnest($2::text[]) AS c(p) CROSS JOIN LATERAL (
		      SELECT 1 FROM outbox
		      WHERE kind IN ('storage_rename', 'storage_copy', 'storage_trash', 'storage_untrash')
		        AND (CASE WHEN done_at IS NULL THEN payload->>'root_id' END) = $1::uuid::text
		        AND lower(payload->>'to') COLLATE "C" = lower(c.p)
		      LIMIT 1) hit)
		  AND NOT EXISTS (
		    SELECT 1 FROM outbox
		    WHERE kind IN ('storage_rename', 'storage_copy', 'storage_trash', 'storage_untrash')
		      AND (CASE WHEN done_at IS NULL THEN payload->>'root_id' END) = $1::uuid::text
		      AND lower(payload->>'to') COLLATE "C" >= lower($3) || '/'
		      AND lower(payload->>'to') COLLATE "C" < lower($3) || '0')
		  AND NOT EXISTS (
		    SELECT 1 FROM unnest($2::text[]) AS c(p) CROSS JOIN LATERAL (
		      SELECT 1 FROM outbox
		      WHERE kind IN ('storage_rename', 'storage_trash', 'storage_untrash')
		        AND (CASE WHEN done_at IS NULL THEN payload->>'root_id' END) = $1::uuid::text
		        AND lower(payload->>'from') COLLATE "C" = lower(c.p)
		      LIMIT 1) hit)
		  AND NOT EXISTS (
		    SELECT 1 FROM outbox
		    WHERE kind IN ('storage_rename', 'storage_trash', 'storage_untrash')
		      AND (CASE WHEN done_at IS NULL THEN payload->>'root_id' END) = $1::uuid::text
		      AND lower(payload->>'from') COLLATE "C" >= lower($3) || '/'
		      AND lower(payload->>'from') COLLATE "C" < lower($3) || '0')
		  AND ($4::uuid IS NULL OR EXISTS (
		    SELECT 1 FROM files
		    WHERE id = $4 AND sync_root_id = $1::uuid AND path = $5
		      AND server_version = $6 AND seq = $7 AND NOT is_deleted AND NOT is_dir))
	`, syncRootID, chain, below, rowID, path, version, seq).Scan(&ok)
	return ok, err
}
