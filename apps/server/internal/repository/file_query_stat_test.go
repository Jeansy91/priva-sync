package repository_test

import (
	"context"
	"testing"

	"privasync/server/internal/repository"
)

// FindByPaths backs the ADR-0062 stat endpoint: a retry must be able to tell
// "server never had this path" apart from "server had it and deleted it" --
// unlike FindByPath, which folds both cases into ErrNotFound.
func TestFindByPaths_DistinguishesFoundDeletedAndUnknown(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)

	if _, err := files.Upsert(ctx, fileAt(u.ID, root.ID, "/keep.txt")); err != nil {
		t.Fatalf("upsert keep.txt: %v", err)
	}
	if _, err := files.Upsert(ctx, fileAt(u.ID, root.ID, "/gone.txt")); err != nil {
		t.Fatalf("upsert gone.txt: %v", err)
	}
	if _, err := pool.Exec(ctx,
		`UPDATE files SET is_deleted = TRUE WHERE sync_root_id = $1 AND path = '/gone.txt'`,
		root.ID); err != nil {
		t.Fatalf("soft delete gone.txt: %v", err)
	}

	got, err := files.FindByPaths(ctx, root.ID, []string{"/keep.txt", "/gone.txt", "/never.txt"})
	if err != nil {
		t.Fatalf("FindByPaths: %v", err)
	}

	byPath := make(map[string]bool, len(got)) // path -> is_deleted
	for _, f := range got {
		byPath[f.Path] = f.IsDeleted
	}

	if len(got) != 2 {
		t.Fatalf("FindByPaths returned %d row(s) = %+v, want 2 (keep.txt + gone.txt, never.txt absent)", len(got), got)
	}
	if deleted, ok := byPath["/keep.txt"]; !ok || deleted {
		t.Fatalf("keep.txt: present=%v is_deleted=%v, want present=true is_deleted=false", ok, deleted)
	}
	if deleted, ok := byPath["/gone.txt"]; !ok || !deleted {
		t.Fatalf("gone.txt: present=%v is_deleted=%v, want present=true is_deleted=true", ok, deleted)
	}
	if _, ok := byPath["/never.txt"]; ok {
		t.Fatalf("never.txt must be absent from the result, not a row -- the caller distinguishes it by its absence")
	}
}

func TestFindByPaths_EmptyPathListReturnsEmptyResult(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)

	got, err := files.FindByPaths(ctx, root.ID, []string{})
	if err != nil {
		t.Fatalf("FindByPaths with empty list: %v", err)
	}
	if len(got) != 0 {
		t.Fatalf("FindByPaths with empty list = %+v, want empty", got)
	}
}

// A path list must only ever surface rows for the requested sync root, even
// if another root happens to have a file at the same path.
func TestFindByPaths_ScopedToSyncRoot(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	rootA := createTestSyncRoot(t, u.ID)
	rootB := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)

	if _, err := files.Upsert(ctx, fileAt(u.ID, rootA.ID, "/shared-name.txt")); err != nil {
		t.Fatalf("upsert into rootA: %v", err)
	}
	if _, err := files.Upsert(ctx, fileAt(u.ID, rootB.ID, "/shared-name.txt")); err != nil {
		t.Fatalf("upsert into rootB: %v", err)
	}

	got, err := files.FindByPaths(ctx, rootA.ID, []string{"/shared-name.txt"})
	if err != nil {
		t.Fatalf("FindByPaths: %v", err)
	}
	if len(got) != 1 || got[0].SyncRootID != rootA.ID {
		t.Fatalf("FindByPaths(rootA) = %+v, want exactly one row scoped to rootA", got)
	}
}

// A path can hold a live row beside tombstones; the answer must be the live
// one, and without one the newest tombstone, whatever order they were written.
func TestFindByPaths_OneRowPerPath(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)

	// Rows as written in this order; true is a tombstone.
	cases := map[string][]bool{
		"/dead-live":      {true, false},
		"/live-dead":      {false, true},
		"/dead-dead-live": {true, true, false},
		"/live-dead-dead": {false, true, true},
		"/dead-live-dead": {true, false, true},
		"/dead-dead":      {true, true},
	}
	want := map[string]int64{} // path -> size of the row that must win
	paths := make([]string, 0, len(cases))
	for path, rows := range cases {
		paths = append(paths, path)
		live := false
		for i, deleted := range rows {
			if _, err := pool.Exec(ctx,
				`INSERT INTO files (user_id, sync_root_id, path, size, mtime, content_hash, is_deleted)
				 VALUES ($1, $2, $3, $4, NOW(), '\x00', $5)`,
				u.ID, root.ID, path, i+1, deleted); err != nil {
				t.Fatalf("insert %s: %v", path, err)
			}
			if !deleted {
				live = true
				want[path] = int64(i + 1)
			} else if !live {
				want[path] = int64(i + 1)
			}
		}
	}

	got, err := files.FindByPaths(ctx, root.ID, paths)
	if err != nil {
		t.Fatalf("FindByPaths: %v", err)
	}
	if len(got) != len(cases) {
		t.Fatalf("got %d rows, want one per path (%d)", len(got), len(cases))
	}
	for _, f := range got {
		if f.Size != want[f.Path] {
			t.Errorf("%s: got row %d (deleted=%v), want row %d", f.Path, f.Size, f.IsDeleted, want[f.Path])
		}
	}
}
