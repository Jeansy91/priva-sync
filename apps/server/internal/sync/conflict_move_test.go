package sync_test

import (
	"context"
	"testing"

	syncpkg "privasync/server/internal/sync"
)

func TestMoveTakesConflictPathsAlong(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	f.upload(t, "/d/x", "current")
	res, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/d/x", "loser", nil))
	if err != nil || res.Conflict != syncpkg.ConflictReal {
		t.Fatalf("conflict = %v, %v", res.Conflict, err)
	}
	f.drainOutbox(t)
	path := func() (p string) {
		if err := f.pool.QueryRow(ctx, `SELECT c.conflict_path FROM conflicts c JOIN files x ON x.id = c.file_id
		                               WHERE x.sync_root_id = $1`, f.root.ID).Scan(&p); err != nil {
			t.Fatal(err)
		}
		return p
	}

	// The file alone leaves its conflict copy where it is.
	f.move(t, "/d/x", "/d/y")
	f.settle(t)
	if path() != res.ConflictPath {
		t.Fatalf("conflict path = %s, want %s", path(), res.ConflictPath)
	}
	// The folder takes it along.
	f.move(t, "/d", "/e")
	f.settle(t)
	want := "/e" + res.ConflictPath[len("/d"):]
	if path() != want {
		t.Fatalf("conflict path = %s, want %s", path(), want)
	}
	f.wantBytes(t, want, "loser")
}
