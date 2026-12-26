package sync_test

import (
	"context"
	"errors"
	"path/filepath"
	"testing"
	"time"

	"privasync/server/internal/storage"
	syncpkg "privasync/server/internal/sync"
)

func TestSupersededNameIsReserved(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	_, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/.superseded/a", "x", nil))
	if !errors.Is(err, storage.ErrReservedPath) {
		t.Fatalf("new folder: err = %v, want ErrReservedPath", err)
	}
	if _, err := f.files.CreateDirectory(ctx, f.u.ID, f.root.ID, "/.Superseded", time.Now()); !errors.Is(err, storage.ErrReservedPath) {
		t.Fatalf("mkdir: err = %v", err)
	}
	// Deeper down the name is nobody's business.
	f.upload(t, "/d/.superseded/a", "fine")

	// A folder from before the reservation keeps working, delete and restore too.
	f.exec(t, `INSERT INTO files (user_id, sync_root_id, path, size, mtime, is_dir, is_deleted)
	           VALUES ($1, $2, '/.superseded', 0, NOW(), TRUE, FALSE)`, f.u.ID, f.root.ID)
	file := f.upload(t, "/.superseded/old", "mine")
	del, err := f.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/.superseded/old"})
	if err != nil {
		t.Fatal(err)
	}
	f.drainOutbox(t)
	if got := *del.File.TrashPath; filepath.ToSlash(got)[:len(".trash/_.superseded/")] != ".trash/_.superseded/" {
		t.Fatalf("trash path = %s", got)
	}
	if _, err := f.coord.RestoreFromTrash(ctx, syncpkg.RestoreCmd{UserID: f.u.ID, SyncRootID: f.root.ID, FileID: file.ID}); err != nil {
		t.Fatalf("restore: %v", err)
	}
	f.drainOutbox(t)
	f.wantBytes(t, "/.superseded/old", "mine")
}
