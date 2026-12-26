package sync_test

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/repository"
	syncpkg "privasync/server/internal/sync"
)

func (f fixture) exec(t *testing.T, query string, args ...any) {
	t.Helper()
	if _, err := f.pool.Exec(context.Background(), query, args...); err != nil {
		t.Fatal(err)
	}
}

func TestRestoreOntoAFolderIsRefused(t *testing.T) {
	f := newFixture(t)
	file := f.upload(t, "/x", "old")
	ctx := context.Background()
	if _, err := f.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/x"}); err != nil {
		t.Fatal(err)
	}
	f.drainOutbox(t)
	if _, err := f.files.CreateDirectory(ctx, f.u.ID, f.root.ID, "/x", time.Now()); err != nil {
		t.Fatal(err)
	}
	_, err := f.coord.RestoreFromTrash(ctx, syncpkg.RestoreCmd{UserID: f.u.ID, SyncRootID: f.root.ID, FileID: file.ID})
	if !errors.Is(err, repository.ErrConflict) {
		t.Fatalf("err = %v, want ErrConflict", err)
	}
}

func TestResolveKeepConflictOntoAFolderIsRefused(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	f.upload(t, "/x", "current")
	res, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/x", "loser", nil))
	if err != nil || res.Conflict != syncpkg.ConflictReal {
		t.Fatalf("conflict = %v, %v", res.Conflict, err)
	}
	f.drainOutbox(t)
	// The file of the conflict is a folder by now.
	f.exec(t, `UPDATE files SET is_dir = TRUE, content_hash = NULL, size = 0 WHERE sync_root_id = $1 AND path = '/x'`, f.root.ID)
	var id uuid.UUID
	if err := f.pool.QueryRow(ctx, `SELECT id FROM conflicts WHERE conflict_path = $1`, res.ConflictPath).Scan(&id); err != nil {
		t.Fatal(err)
	}
	_, err = f.coord.ResolveConflict(ctx, syncpkg.ResolveConflictCmd{
		UserID: f.u.ID, ConflictID: id, Strategy: syncpkg.StrategyKeepConflict,
	})
	if !errors.Is(err, repository.ErrPathIsDirectory) {
		t.Fatalf("err = %v, want ErrPathIsDirectory", err)
	}
}
