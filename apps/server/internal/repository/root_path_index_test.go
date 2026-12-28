package repository_test

import (
	"context"
	"strings"
	"testing"
)

// The two path lookups that include tombstones must reach the row through the
// path, not by reading the whole root (migration 049).
func TestPathLookupsIncludingTombstonesUseThePathIndex(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()

	for name, stmt := range map[string]string{
		"stat": `SELECT DISTINCT ON (path) id FROM files WHERE sync_root_id = $1 AND path = ANY($2)
		         ORDER BY path, is_deleted, seq DESC`,
		"mark deleted": `UPDATE files SET is_deleted = TRUE, updated_at = NOW() WHERE sync_root_id = $1 AND path = $2`,
	} {
		t.Run(name, func(t *testing.T) {
			tx, err := pool.Begin(ctx)
			if err != nil {
				t.Fatal(err)
			}
			defer tx.Rollback(ctx)
			// A small test table would be scanned whatever the indexes are.
			if _, err := tx.Exec(ctx, `SET LOCAL enable_seqscan = off`); err != nil {
				t.Fatal(err)
			}
			// Nor does it tell the path index from the other one on the root.
			if _, err := tx.Exec(ctx, `DROP INDEX idx_files_sync_root_seq`); err != nil {
				t.Fatal(err)
			}
			// The simple protocol: GENERIC_PLAN takes the placeholders unbound.
			res, err := tx.Conn().PgConn().Exec(ctx, `EXPLAIN (GENERIC_PLAN) `+stmt).ReadAll()
			if err != nil {
				t.Fatal(err)
			}
			var plan strings.Builder
			for _, row := range res[0].Rows {
				plan.WriteString(string(row[0]) + "\n")
			}
			got := plan.String()
			if !strings.Contains(got, "idx_files_sync_root_path") || !strings.Contains(got, "path = ") {
				t.Fatalf("path is not an index condition:\n%s", got)
			}
		})
	}
}
