package sync_test

import (
	"context"
	"errors"
	"testing"

	"privasync/server/internal/repository"
)

func TestRestoreBooksOnlyOnce(t *testing.T) {
	f := newFixture(t)
	file := f.upload(t, "/x", "live")
	trash := repository.NewTrashRepository(f.pool)
	if _, err := trash.RestoreFromTrash(context.Background(), file.ID, f.u.ID); !errors.Is(err, repository.ErrNotFound) {
		t.Fatalf("restoring a live row: %v, want ErrNotFound", err)
	}
}
