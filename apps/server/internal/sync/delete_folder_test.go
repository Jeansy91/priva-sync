package sync_test

import (
	"context"
	"errors"
	"testing"

	"privasync/server/internal/repository"
	syncpkg "privasync/server/internal/sync"
)

func TestDeleteFileRefusesAFolder(t *testing.T) {
	f := newFixture(t)
	f.upload(t, "/d/a.txt", "x")
	_, err := f.coord.DeleteFile(context.Background(), syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/d"})
	if !errors.Is(err, repository.ErrPathIsDirectory) {
		t.Fatalf("err = %v, want ErrPathIsDirectory", err)
	}
	if n := f.pendingOutbox(t); n != 0 {
		t.Errorf("%d entries queued", n)
	}
}

// A folder delete that breaks off late leaves nothing behind, and one that goes
// through queues what the single statements per file did.
func TestDeleteSubtreeIsAtomic(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	const files = 2500 // several pages
	exec := func(q string, args ...any) {
		t.Helper()
		if _, err := f.pool.Exec(ctx, q, args...); err != nil {
			t.Fatalf("%s: %v", q, err)
		}
	}
	exec(`INSERT INTO files (user_id, sync_root_id, path, size, mtime, is_dir)
	      VALUES ($1, $2, '/d', 0, NOW(), TRUE)`, f.u.ID, f.root.ID)
	exec(`INSERT INTO files (user_id, sync_root_id, path, size, mtime, is_dir)
	      SELECT $1, $2, '/d/f' || lpad(i::text, 5, '0'), 10, NOW(), FALSE
	      FROM generate_series(1, $3::int) i`, f.u.ID, f.root.ID, files)
	exec(`UPDATE users SET used_bytes = $2 WHERE id = $1`, f.u.ID, files*10)
	before := f.state(t)

	drop := func() { exec(`DROP TRIGGER IF EXISTS test_fail_last ON outbox`) }
	exec(`CREATE OR REPLACE FUNCTION test_fail_last() RETURNS trigger LANGUAGE plpgsql AS $$
	      BEGIN RAISE EXCEPTION 'boom'; END $$`)
	exec(`CREATE TRIGGER test_fail_last BEFORE INSERT ON outbox FOR EACH ROW
	      WHEN (NEW.payload->>'from' = '/d/f02500') EXECUTE FUNCTION test_fail_last()`)
	t.Cleanup(drop)

	cmd := syncpkg.DeleteSubtreeCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/d"}
	if _, err := f.coord.DeleteSubtree(ctx, cmd); err == nil {
		t.Fatal("delete succeeded despite the failing insert")
	}
	if after := f.state(t); after != before {
		t.Fatalf("state changed by a failed delete")
	}

	drop()
	res, err := f.coord.DeleteSubtree(ctx, cmd)
	if err != nil {
		t.Fatalf("delete: %v", err)
	}
	if res.Count != files || res.Bytes != files*10 {
		t.Errorf("result = %+v", res)
	}
	// Four rows per file, one for the folder, one prune.
	if n := f.pendingOutbox(t); n != 4*files+2 {
		t.Errorf("%d entries queued, want %d", n, 4*files+2)
	}
	if n := f.count(t, `SELECT COUNT(*) FROM files WHERE sync_root_id = $1 AND NOT is_deleted`, f.root.ID); n != 0 {
		t.Errorf("%d rows still live", n)
	}
	if n := f.count(t, `SELECT COUNT(*) FROM users WHERE id = $1 AND used_bytes = 0 AND trash_bytes = $2`, f.u.ID, files*10); n != 1 {
		t.Errorf("quota not moved to trash")
	}
	// Enqueue order: each file's trash before the next one's, the prune last.
	if n := f.count(t, `SELECT COUNT(*) FROM (
		    SELECT payload->>'from' AS p, lag(payload->>'from') OVER (ORDER BY ord) AS prev
		    FROM outbox WHERE kind = 'storage_trash' AND done_at IS NULL) x
		WHERE p <= prev`); n != 0 {
		t.Errorf("%d trash entries out of path order", n)
	}
	if n := f.count(t, `SELECT COUNT(*) FROM outbox WHERE done_at IS NULL
		AND ord = (SELECT MAX(ord) FROM outbox) AND kind = 'storage_prune'`); n != 1 {
		t.Errorf("prune is not the last entry")
	}
}
