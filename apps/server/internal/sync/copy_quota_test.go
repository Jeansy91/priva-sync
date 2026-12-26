package sync_test

import (
	"context"
	"testing"
	"time"

	"privasync/server/internal/repository"
	syncpkg "privasync/server/internal/sync"
)

func TestCopyFolderBooksWhatItCopies(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	f.upload(t, "/d/a", "12345")

	// A writer holds the root while the copy starts, then adds a file.
	tx, err := f.pool.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = tx.Rollback(ctx) }()
	if err := repository.LockSyncRootTx(ctx, tx, f.root.ID); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() {
		_, err := f.coord.CopyFile(ctx, syncpkg.CopyCmd{UserID: f.u.ID, SyncRootID: f.root.ID, From: "/d", To: "/e"})
		done <- err
	}()
	for start := time.Now(); f.count(t, `SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted`) == 0; {
		if time.Since(start) > 10*time.Second {
			t.Fatal("copy never waited for the root")
		}
		time.Sleep(5 * time.Millisecond)
	}
	if _, err := tx.Exec(ctx, `INSERT INTO files (user_id, sync_root_id, path, size, mtime, is_dir, is_deleted)
	                          VALUES ($1, $2, '/d/b', 100, NOW(), FALSE, FALSE)`, f.u.ID, f.root.ID); err != nil {
		t.Fatal(err)
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatalf("copy: %v", err)
	}
	// 5 uploaded, 105 copied; the inserted row was never booked by anyone.
	if got := f.count(t, `SELECT used_bytes FROM users WHERE id = $1`, f.u.ID); got != 110 {
		t.Fatalf("used_bytes = %d, want 110", got)
	}
}
