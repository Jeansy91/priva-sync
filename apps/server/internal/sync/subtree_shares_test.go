package sync_test

import (
	"context"
	"testing"

	"github.com/google/uuid"

	syncpkg "privasync/server/internal/sync"
)

// The shares of a deleted folder end with its first row, not before it.
func TestDeleteSubtreeKeepsSharesWhenNothingIsDeleted(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	f.upload(t, "/d/a", "x")
	f.exec(t, `INSERT INTO shares (user_id, sync_root_id, path, share_type, token, can_write)
	           VALUES ($1, $2, '/d', 'public', $3, FALSE)`, f.u.ID, f.root.ID, uuid.NewString())
	f.exec(t, `CREATE OR REPLACE FUNCTION test_fail_delete() RETURNS trigger LANGUAGE plpgsql AS
	           $$ BEGIN RAISE EXCEPTION 'injected'; END $$`)
	f.exec(t, `CREATE TRIGGER test_fail_delete BEFORE UPDATE ON files FOR EACH ROW
	           WHEN (NEW.is_deleted) EXECUTE FUNCTION test_fail_delete()`)
	defer f.exec(t, `DROP TRIGGER IF EXISTS test_fail_delete ON files`)

	if _, err := f.coord.DeleteSubtree(ctx, syncpkg.DeleteSubtreeCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/d"}); err == nil {
		t.Fatal("delete succeeded")
	}
	if n := f.count(t, `SELECT count(*) FROM shares WHERE sync_root_id = $1`, f.root.ID); n != 1 {
		t.Fatalf("%d shares, want the one still there", n)
	}
}
