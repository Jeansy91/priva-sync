package sync_test

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/storage"
	syncpkg "privasync/server/internal/sync"
)

// Reserved storage names are refused by the coordinator itself, so every
// adapter (REST, WebDAV, assembler) is covered without its own check.
func TestCoordinator_RejectsReservedPaths(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	root := r.makeRoot(t, u.ID)
	seedFile(t, r, u.ID, root.ID, "/a.txt", []byte("aaa"))

	for _, p := range []string{"/.trash/x.txt", "/.TRASH", "/d/x.txt.staging-" + uuid.NewString(), "/d/.tmp-1"} {
		staging := "/up.bin.staging-" + uuid.NewString()
		writeStaging(t, r, u.ID, root.ID, staging, []byte("x"))
		_, err := r.coord.UploadFile(context.Background(), syncpkg.UploadCmd{
			UserID: u.ID, SyncRootID: root.ID, Path: p,
			StagingPath: staging, Size: 1, MTime: time.Now(),
		})
		if !errors.Is(err, storage.ErrReservedPath) {
			t.Errorf("upload to %q: err = %v, want ErrReservedPath", p, err)
		}
		if _, err := r.coord.MoveFile(context.Background(), syncpkg.MoveCmd{
			UserID: u.ID, SyncRootID: root.ID, From: "/a.txt", To: p,
		}); !errors.Is(err, storage.ErrReservedPath) {
			t.Errorf("move to %q: err = %v, want ErrReservedPath", p, err)
		}
		if _, err := r.coord.CopyFile(context.Background(), syncpkg.CopyCmd{
			UserID: u.ID, SyncRootID: root.ID, From: "/a.txt", To: p,
		}); !errors.Is(err, storage.ErrReservedPath) {
			t.Errorf("copy to %q: err = %v, want ErrReservedPath", p, err)
		}
	}
}

// A folder copy follows the booked rows: a file that merely lies on disk
// (not in the database) must not be duplicated.
func TestCoordinator_CopyDirectory_OnlyCopiesBookedFiles(t *testing.T) {
	r := newRig(t)
	u := r.makeUser(t)
	root := r.makeRoot(t, u.ID)
	seedFile(t, r, u.ID, root.ID, "/dir/a.txt", []byte("aaa"))

	rootDir := filepath.Join(r.dir, u.ID.String(), root.ID.String())
	if err := os.WriteFile(filepath.Join(rootDir, "dir", "stray.bin"), []byte("stray"), 0o644); err != nil {
		t.Fatalf("write stray: %v", err)
	}

	if _, err := r.coord.CopyFile(context.Background(), syncpkg.CopyCmd{
		UserID: u.ID, SyncRootID: root.ID, From: "/dir", To: "/dir2",
	}); err != nil {
		t.Fatalf("CopyFile (dir): %v", err)
	}
	r.drainOutbox(t)

	if _, err := os.Stat(filepath.Join(rootDir, "dir2", "a.txt")); err != nil {
		t.Errorf("booked file must be copied: %v", err)
	}
	if _, err := os.Stat(filepath.Join(rootDir, "dir2", "stray.bin")); !errors.Is(err, os.ErrNotExist) {
		t.Errorf("unbooked file must not be copied, stat err = %v", err)
	}
}
