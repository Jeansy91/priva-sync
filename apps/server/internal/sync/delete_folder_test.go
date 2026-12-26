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
