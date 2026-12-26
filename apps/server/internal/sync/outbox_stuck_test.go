package sync_test

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/outbox"
	syncpkg "privasync/server/internal/sync"
)

// enqueue writes a storage entry past the checks, as an older version did.
func (f fixture) enqueue(t *testing.T, root uuid.UUID, p outbox.Payload) {
	t.Helper()
	ctx := context.Background()
	tx, err := f.pool.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = tx.Rollback(ctx) }()
	if err := f.outRep.Insert(ctx, tx, uuid.New(), 1, p); err != nil {
		t.Fatal(err)
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}
}

// Entries that fail for good in one root must neither cost the others a claim
// each nor come back soon.
func TestOutbox_StuckRootDoesNotSlowOthers(t *testing.T) {
	a := newFixture(t)
	b := fixture{rig: a.rig, u: a.u, root: nil}
	other, err := a.syncRoots.CreateSyncRoot(context.Background(), a.u.ID, "other", "/other")
	if err != nil {
		t.Fatal(err)
	}
	b.root = other
	a.upload(t, "/P", "a file")

	const n = 40
	for i := range n {
		a.enqueue(t, a.root.ID, syncpkg.RenamePayload{
			UserID: a.u.ID, RootID: a.root.ID, From: "/P", To: fmt.Sprintf("/P/%d", i),
		})
	}
	for i := range n {
		b.put(t, fmt.Sprintf("/f%d", i), "body")
	}
	// Distinct sources, or the failing entries would simply wait for each other.
	a.exec(t, `UPDATE outbox SET payload = jsonb_set(payload, '{from}', to_jsonb('/missing' || ord::text))
	           WHERE payload->>'from' = '/P'`)
	for i := range n {
		var ord int
		if err := a.pool.QueryRow(context.Background(),
			`SELECT ord FROM outbox WHERE payload->>'to' = $1`, fmt.Sprintf("/P/%d", i)).Scan(&ord); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(a.disk(fmt.Sprintf("/missing%d", ord)), []byte("x"), 0o644); err != nil {
			t.Fatal(err)
		}
	}

	w := a.batching(nil)
	w.Blocker = syncpkg.OutboxBlocker(a.stor)
	holds := w.Holds
	calls := 0
	w.Holds = func(k outbox.Kind, p json.RawMessage, e string) ([]string, bool) {
		calls++
		return holds(k, p, e)
	}
	// Past the first retries the backoff of a lost cause is far from the usual.
	a.exec(t, `UPDATE outbox SET attempts = 9, next_attempt_at = NOW() WHERE payload->>'root_id' = $1 AND kind = 'storage_rename' AND payload->>'to' LIKE '/P/%'`, a.root.ID.String())
	a.work(t, w)

	for i := range n {
		b.wantBytes(t, fmt.Sprintf("/f%d", i), "body")
	}
	if got := a.count(t, `SELECT count(*) FROM outbox WHERE done_at IS NULL AND next_attempt_at > NOW() + interval '30 minutes'`); got != n {
		t.Errorf("%d entries backed off for long, want %d", got, n)
	}
	// One claim per failure would ask for every earlier failure each time.
	if calls > 10*n {
		t.Errorf("Holds asked %d times for %d failed entries", calls, n)
	}
}

func TestOutbox_AffectedRootsOnly(t *testing.T) {
	f := newFixture(t)
	bad, good := uuid.New(), uuid.New()
	f.enqueue(t, bad, syncpkg.RenamePayload{UserID: f.u.ID, RootID: bad, From: "/a", To: "/b"})
	f.enqueue(t, good, syncpkg.RenamePayload{UserID: f.u.ID, RootID: good, From: "/a", To: "/b"})
	rows, err := f.outRep.PendingStorage(context.Background(), true)
	if err != nil || len(rows) != 0 {
		t.Fatalf("without a failure: %d rows, %v", len(rows), err)
	}
	f.exec(t, `UPDATE outbox SET attempts = 1 WHERE payload->>'root_id' = $1`, bad.String())
	rows, err = f.outRep.PendingStorage(context.Background(), true)
	if err != nil || len(rows) != 1 {
		t.Fatalf("with a failure: %d rows, %v; want that root's only", len(rows), err)
	}
}

// A move below a file, queued by an older version, runs once the file is out of
// the way -- which the order per path must not prevent.
func TestOutbox_MoveBelowAFileHealsWhenTheFileGoes(t *testing.T) {
	f := newFixture(t)
	f.upload(t, "/P", "in the way")
	f.upload(t, "/a", "wants below P")
	f.exec(t, `UPDATE files SET path = '/P/c' WHERE sync_root_id = $1 AND path = '/a'`, f.root.ID)
	f.enqueue(t, f.root.ID, syncpkg.RenamePayload{UserID: f.u.ID, RootID: f.root.ID, From: "/a", To: "/P/c"})

	w := f.batching(nil)
	w.Blocker = syncpkg.OutboxBlocker(f.stor)
	w.Backoff = func(int) time.Duration { return 0 }
	// One pass that fails it, with a way to stop: a zero backoff is due at once.
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	w.Drain(ctx)
	cancel()

	if _, err := f.coord.DeleteFile(context.Background(), syncpkg.DeleteCmd{
		UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/P",
	}); err != nil {
		t.Fatalf("delete the blocking file: %v", err)
	}
	f.work(t, w)
	if n := f.pendingStorage(t); n != 0 {
		t.Fatalf("%d storage entries left", n)
	}
	f.wantBytes(t, "/P/c", "wants below P")
	if dir, err := f.files.FindByPath(context.Background(), f.root.ID, "/P"); err != nil || !dir.IsDir {
		t.Errorf("/P = %+v, %v; want a folder row above the file", dir, err)
	}
}

// Older versions queued a mount folder delete as one move into the trash, which
// cannot run while the files in it are live.
func TestOutbox_StuckFolderTrashHeals(t *testing.T) {
	for name, emptied := range map[string]bool{"record kept": false, "record purged": true} {
		t.Run(name, func(t *testing.T) {
			f := newFixture(t)
			f.upload(t, "/d/a.txt", "still here")
			trash := ".trash/d/2026-01-01T00-00-00Z/d"
			f.exec(t, `UPDATE files SET is_deleted = TRUE, deleted_at = NOW(), trash_path = $2
			           WHERE sync_root_id = $1 AND path = '/d'`, f.root.ID, trash)
			if emptied {
				f.exec(t, `DELETE FROM files WHERE sync_root_id = $1 AND trash_path = $2`, f.root.ID, trash)
			}
			f.enqueue(t, f.root.ID, syncpkg.TrashPayload{UserID: f.u.ID, RootID: f.root.ID, From: "/d", To: trash})
			f.exec(t, `UPDATE outbox SET attempts = 9, last_error = 'invalid directory move path ".trash/d"'
			           WHERE done_at IS NULL`)

			f.settle(t)
			f.wantBytes(t, "/d/a.txt", "still here")
			if dir, err := f.files.FindByPath(context.Background(), f.root.ID, "/d"); err != nil || !dir.IsDir {
				t.Errorf("/d = %+v, %v; want a live folder", dir, err)
			}
			if n := f.count(t, `SELECT count(*) FROM files WHERE sync_root_id = $1 AND trash_path IS NOT NULL`, f.root.ID); n != 0 {
				t.Errorf("%d folder records left in the trash", n)
			}
		})
	}
}
