package sync_test

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"math/rand/v2"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"lukechampine.com/blake3"

	"privasync/server/internal/model"
	"privasync/server/internal/outbox"
	"privasync/server/internal/repository"
	syncpkg "privasync/server/internal/sync"
)

// Folder renames and the order of storage entries (ADR-0102).

// batching wires a worker the way main.go does.
func (f fixture) batching(handlers outbox.Registry) *outbox.Worker {
	if handlers == nil {
		handlers = syncpkg.BuildHandlers(f.stor, f.hub, nil, f.users, f.files, f.outRep, "http://test")
	}
	w := outbox.NewWorker(f.outRep, handlers)
	w.Effect = syncpkg.OutboxEffect
	w.Holds = syncpkg.OutboxHolds(f.stor)
	return w
}

func (f fixture) work(t *testing.T, w *outbox.Worker) {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	w.Drain(ctx)
	if ctx.Err() != nil {
		t.Fatal("outbox did not come to rest")
	}
}

func (f fixture) pendingStorage(t *testing.T) int {
	t.Helper()
	return f.count(t, `SELECT count(*) FROM outbox WHERE done_at IS NULL AND starts_with(kind, 'storage_')`)
}

// liveRows lists path, version and content hash of the live files or folders.
func (f fixture) liveRows(t *testing.T, dirs bool) []model.File {
	t.Helper()
	rows, err := f.pool.Query(context.Background(),
		`SELECT path, server_version, content_hash FROM files
		 WHERE sync_root_id = $1 AND is_deleted = FALSE AND is_dir = $2 ORDER BY path`, f.root.ID, dirs)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	var out []model.File
	for rows.Next() {
		var m model.File
		if err := rows.Scan(&m.Path, &m.ServerVersion, &m.ContentHash); err != nil {
			t.Fatal(err)
		}
		out = append(out, m)
	}
	return out
}

// wantAllReadable checks that every live file row has its own bytes on disk.
func (f fixture) wantAllReadable(t *testing.T) {
	t.Helper()
	for _, row := range f.liveRows(t, false) {
		body, err := os.ReadFile(f.disk(row.Path))
		if err != nil {
			t.Errorf("%s: %v", row.Path, err)
			continue
		}
		if sum := blake3.Sum256(body); string(sum[:]) != string(row.ContentHash) {
			t.Errorf("%s holds the wrong bytes: %q", row.Path, body)
		}
	}
}

func (f fixture) move(t *testing.T, from, to string) {
	t.Helper()
	res, err := f.coord.MoveFile(context.Background(), syncpkg.MoveCmd{
		UserID: f.u.ID, SyncRootID: f.root.ID, From: from, To: to,
	})
	if err != nil || res.Conflict != syncpkg.ConflictNone {
		t.Fatalf("move %s -> %s: conflict %v, err %v", from, to, res.Conflict, err)
	}
}

// put uploads without draining the outbox; overwrite states the current version.
func (f fixture) put(t *testing.T, p, body string) {
	t.Helper()
	cmd := f.uploadCmd(t, p, body, nil)
	if cur, err := f.files.FindByPath(context.Background(), f.root.ID, p); err == nil {
		cmd.IfMatch = &cur.ServerVersion
	}
	res, err := f.coord.UploadFile(context.Background(), cmd)
	if err != nil || res.Conflict != syncpkg.ConflictNone {
		t.Fatalf("upload %s: conflict %v, err %v", p, res.Conflict, err)
	}
}

func (f fixture) deleteTree(t *testing.T, p string) {
	t.Helper()
	if _, err := f.coord.DeleteSubtree(context.Background(), syncpkg.DeleteSubtreeCmd{
		UserID: f.u.ID, SyncRootID: f.root.ID, Path: p,
	}); err != nil {
		t.Fatalf("delete %s: %v", p, err)
	}
}

func (f fixture) settle(t *testing.T) {
	t.Helper()
	f.work(t, f.batching(nil))
	if n := f.pendingStorage(t); n != 0 {
		var last string
		_ = f.pool.QueryRow(context.Background(),
			`SELECT coalesce(last_error, '') FROM outbox WHERE done_at IS NULL ORDER BY attempts DESC LIMIT 1`).Scan(&last)
		t.Fatalf("%d storage entries left: %s", n, last)
	}
	f.wantAllReadable(t)
}

// Renaming a folder to the name of a deleted one must work, with the leftover
// directory tree of an older server too.
func TestFolderRename_OntoDeletedFolder(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/a/sub/x.txt", "old x")
	f.put(t, "/b/y.txt", "y")
	f.put(t, "/b/sub/z.txt", "z")
	f.settle(t)
	f.deleteTree(t, "/a")
	f.settle(t)
	if _, err := os.Stat(f.disk("/a")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("deleted folder still on disk: %v", err)
	}
	if err := os.MkdirAll(f.disk("/a/sub"), 0o755); err != nil {
		t.Fatal(err)
	}

	f.move(t, "/b", "/a")
	f.settle(t)
	if _, err := os.Stat(f.disk("/b")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("source folder still there: %v", err)
	}
}

func TestFolderRename_OntoFolderEmptiedFileByFile(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/a/x.txt", "x")
	f.put(t, "/b/y.txt", "y")
	f.settle(t)
	f.move(t, "/a/x.txt", "/x.txt")
	f.deleteTree(t, "/a")
	f.settle(t)
	f.move(t, "/b", "/a")
	f.settle(t)
}

// The sequence seen in production: the folder rename is queued, and before it
// runs something creates the destination directory.
func everydayOps(t *testing.T, f fixture, settle func(*testing.T), between func()) {
	t.Helper()
	for _, n := range []string{"d0", "d1", "d2", "d3"} {
		f.put(t, "/um/"+n+".txt", n+" v1")
	}
	f.put(t, "/lose.txt", "lose")
	settle(t)

	f.move(t, "/um", "/um-neu")
	between()
	f.move(t, "/um-neu/d0.txt", "/um-neu/e0.txt")
	between()
	f.move(t, "/um-neu/d3.txt", "/raus.txt")
	between()
	f.move(t, "/lose.txt", "/um-neu/lose.txt")
	between()
	f.put(t, "/um-neu/d1.txt", "d1 v2")
}

func TestFolderRename_EverydaySequence_Fresh(t *testing.T) {
	t.Run("queued", func(t *testing.T) {
		f := newFixture(t)
		everydayOps(t, f, f.settle, func() {})
		f.settle(t)
	})
	t.Run("destination already created", func(t *testing.T) {
		f := newFixture(t)
		first := true
		everydayOps(t, f, f.settle, func() {
			if first {
				first = false
				if err := os.MkdirAll(f.disk("/um-neu"), 0o755); err != nil {
					t.Fatal(err)
				}
			}
		})
		f.settle(t)
		f.wantBytes(t, "um-neu/d1.txt", "d1 v2")
	})
}

// The same sequence as an installation is left with it: rename and follow-ups
// wait for a retry, the later entries have run.
func TestFolderRename_EverydaySequence_AlreadyStuck(t *testing.T) {
	f := newFixture(t)
	everydayOps(t, f, f.settle, func() {})
	leaveStuck(t, f, "ord")
	wantHealed(t, f)
}

// leaveStuck brings the queued everyday sequence into the state the old server
// ends up in. order is the column that holds the enqueue order.
func leaveStuck(t *testing.T, f fixture, order string) {
	t.Helper()
	ctx := context.Background()
	stuck := map[string]int{"/um": 3, "/um-neu/d0.txt": 2, "/um-neu/d3.txt": 1} // from -> retry order, last first
	handlers := syncpkg.BuildHandlers(f.stor, f.hub, nil, f.users, f.files, f.outRep, "http://test")
	type row struct {
		id      string
		kind    outbox.Kind
		payload json.RawMessage
	}
	rows, err := f.pool.Query(ctx, `SELECT id::text, kind, payload FROM outbox WHERE done_at IS NULL ORDER BY `+order)
	if err != nil {
		t.Fatal(err)
	}
	var all []row
	for rows.Next() {
		var r row
		if err := rows.Scan(&r.id, &r.kind, &r.payload); err != nil {
			t.Fatal(err)
		}
		all = append(all, r)
	}
	rows.Close()
	// The old server's end state: staging of d1 created um-neu/, the rename of
	// um failed, lose.txt and d1.txt arrived.
	if err := os.MkdirAll(f.disk("/um-neu"), 0o755); err != nil {
		t.Fatal(err)
	}
	for _, r := range all {
		var p syncpkg.RenamePayload
		_ = json.Unmarshal(r.payload, &p)
		if order, ok := stuck[p.From]; ok && r.kind == outbox.KindStorageRename {
			if _, err := f.pool.Exec(ctx, `UPDATE outbox SET attempts = 40, last_error = 'file exists',
				next_attempt_at = now() - make_interval(secs => $2) WHERE id = $1`, r.id, 10-order); err != nil {
				t.Fatal(err)
			}
			continue
		}
		if err := handlers[r.kind](ctx, r.payload); err != nil {
			t.Fatalf("%s %s: %v", r.kind, p.From, err)
		}
		if _, err := f.pool.Exec(ctx, `UPDATE outbox SET done_at = now() WHERE id = $1`, r.id); err != nil {
			t.Fatal(err)
		}
	}
	f.wantBytes(t, "um/d1.txt", "d1 v1")
	f.wantBytes(t, "um-neu/d1.txt", "d1 v2")
}

// wantHealed lets the worker run over the stuck state and checks the outcome.
func wantHealed(t *testing.T, f fixture) {
	t.Helper()
	f.settle(t)
	f.wantBytes(t, "um-neu/d1.txt", "d1 v2")
	// The superseded bytes are set aside, not destroyed.
	var aside []string
	_ = filepath.WalkDir(f.disk(".trash/.superseded"), func(p string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() {
			b, _ := os.ReadFile(p)
			aside = append(aside, d.Name()+"="+string(b))
		}
		return nil
	})
	if len(aside) != 1 || aside[0] != "d1.txt=d1 v1" {
		t.Fatalf("set aside: %v", aside)
	}
}

// A new folder under the old name must not be carried off by a rename that was
// stuck.
func TestFolderRename_StuckLeavesNewFolderOfOldName(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/um/old.txt", "old")
	f.settle(t)
	f.move(t, "/um", "/um-neu")
	if _, err := f.pool.Exec(context.Background(), `UPDATE outbox SET attempts = 40 WHERE done_at IS NULL
		AND kind = 'storage_rename'`); err != nil {
		t.Fatal(err)
	}
	// As the old server did: the upload ran past the stuck rename.
	for p, body := range map[string]string{"/um-neu/n.txt": "n", "/um/new.txt": "new"} {
		if err := os.MkdirAll(filepath.Dir(f.disk(p)), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(f.disk(p), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
		sum := blake3.Sum256([]byte(body))
		if _, err := f.files.Upsert(context.Background(), &model.File{
			UserID: f.u.ID, SyncRootID: f.root.ID, Path: p, Size: int64(len(body)), MTime: time.Now(), ContentHash: sum[:],
		}); err != nil {
			t.Fatal(err)
		}
	}
	f.settle(t)
}

// failing wraps the storage rename so that entries moving from one of the named
// paths fail.
func (f fixture) failing(fail func(from string) bool) *outbox.Worker {
	handlers := syncpkg.BuildHandlers(f.stor, f.hub, nil, f.users, f.files, f.outRep, "http://test")
	for _, kind := range []outbox.Kind{outbox.KindStorageRename, outbox.KindStorageTrash} {
		real := handlers[kind]
		handlers[kind] = func(ctx context.Context, raw json.RawMessage) error {
			var p syncpkg.RenamePayload
			if err := json.Unmarshal(raw, &p); err != nil {
				return err
			}
			if fail(p.From) {
				return errors.New("injected")
			}
			return real(ctx, raw)
		}
	}
	return f.batching(handlers)
}

// A later entry must not overtake a failed one on the same path: the upload
// would overwrite the bytes the move still has to take away.
func TestOutbox_LaterEntryWaitsForFailedOverlappingOne(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/x.txt", "first")
	f.settle(t)
	f.move(t, "/x.txt", "/y.txt")
	broken := true
	w := f.failing(func(from string) bool { return broken && from == "/x.txt" })
	w.Backoff = func(int) time.Duration { return time.Hour }
	f.work(t, w)
	f.put(t, "/x.txt", "second")
	f.put(t, "/other.txt", "unrelated")
	f.work(t, w)

	f.wantBytes(t, "x.txt", "first")
	f.wantBytes(t, "other.txt", "unrelated")
	if n := f.pendingStorage(t); n != 2 {
		t.Fatalf("pending storage entries = %d, want the move and the upload behind it", n)
	}

	broken = false
	if _, err := f.pool.Exec(context.Background(), `UPDATE outbox SET next_attempt_at = now() WHERE done_at IS NULL`); err != nil {
		t.Fatal(err)
	}
	f.settle(t)
}

// An entry whose source is gone can never succeed and must not hold anything up.
func TestOutbox_EntryWithoutSourceDoesNotBlock(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/x.txt", "x")
	f.settle(t)
	f.move(t, "/x.txt", "/y.txt")
	if err := os.Remove(f.disk("x.txt")); err != nil {
		t.Fatal(err)
	}
	w := f.batching(nil)
	w.Backoff = func(int) time.Duration { return time.Hour }
	f.work(t, w)
	f.put(t, "/x.txt", "new x")
	f.put(t, "/y.txt", "new y")
	f.work(t, w)
	f.wantBytes(t, "x.txt", "new x")
	f.wantBytes(t, "y.txt", "new y")
}

// A file at the destination is never overwritten; the rest of the folder moves,
// and only what is left holds later entries up.
func TestFolderRename_OccupiedDestinationFileIsKept(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/a/one.txt", "one")
	f.put(t, "/a/two.txt", "two")
	f.settle(t)
	if err := os.MkdirAll(f.disk("b"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(f.disk("b/one.txt"), []byte("stray"), 0o644); err != nil {
		t.Fatal(err)
	}
	f.move(t, "/a", "/b")
	w := f.batching(nil)
	w.Backoff = func(int) time.Duration { return time.Hour }
	f.work(t, w)
	f.wantBytes(t, "b/one.txt", "stray")
	f.wantBytes(t, "a/one.txt", "one")
	f.wantBytes(t, "b/two.txt", "two")

	f.put(t, "/b/three.txt", "three")
	f.work(t, w)
	f.wantBytes(t, "b/three.txt", "three")

	if err := os.Remove(f.disk("b/one.txt")); err != nil {
		t.Fatal(err)
	}
	if _, err := f.pool.Exec(context.Background(), `UPDATE outbox SET next_attempt_at = now() WHERE done_at IS NULL`); err != nil {
		t.Fatal(err)
	}
	f.settle(t)
}

// Random moves, deletes and uploads against a delayed and failing outbox. A
// failure prints its seed; OUTBOX_SEED replays one.
func TestOutbox_RandomSequences(t *testing.T) {
	seeds := []uint64{1, 2, 3, 4, 5, 6, 7, 8}
	if s := os.Getenv("OUTBOX_SEED"); s != "" {
		n, err := strconv.ParseUint(s, 10, 64)
		if err != nil {
			t.Fatal(err)
		}
		seeds = []uint64{n}
	}
	for _, seed := range seeds {
		t.Run(strconv.FormatUint(seed, 10), func(t *testing.T) { randomRun(t, seed) })
	}
}

func randomRun(t *testing.T, seed uint64) {
	f := newFixture(t)
	rng := rand.New(rand.NewPCG(seed, seed))
	pick := func(rows []model.File) string { return rows[rng.IntN(len(rows))].Path }
	// Folder and file names never coincide.
	dir := func() string {
		p := ""
		for range rng.IntN(3) {
			p += "/" + []string{"a", "b", "c"}[rng.IntN(3)]
		}
		return p
	}
	file := func() string { return "/f" + strconv.Itoa(rng.IntN(3)) }
	taken := func(p string) bool {
		return f.count(t, `SELECT count(*) FROM files WHERE sync_root_id = $1 AND is_deleted = FALSE
			AND (path = $2 OR starts_with(path, $2 || '/'))`, f.root.ID, p) > 0
	}
	w := f.failing(func(string) bool { return rng.IntN(10) == 0 })
	// A failed entry waits, so that later ones get the chance to overtake it,
	// and becomes due again at a random later drain.
	w.Backoff = func(int) time.Duration { return time.Hour }
	due := func() {
		if _, err := f.pool.Exec(context.Background(),
			`UPDATE outbox SET next_attempt_at = now() WHERE done_at IS NULL AND attempts > 0`); err != nil {
			t.Fatal(err)
		}
	}

	var log []string
	note := func(s ...string) { log = append(log, strings.Join(s, " ")) }
	defer func() {
		if t.Failed() {
			t.Logf("seed %d:\n%s", seed, strings.Join(log, "\n"))
		}
	}()

	for i := range 70 {
		files, dirs := f.liveRows(t, false), f.liveRows(t, true)
		switch op := rng.IntN(12); {
		case op < 3:
			p := dir() + file()
			note("upload", p)
			f.put(t, p, "body "+strconv.Itoa(i))
		case op < 5 && len(files) > 0:
			from, to := pick(files), dir()+file()
			if !taken(to) {
				note("move", from, to)
				f.move(t, from, to)
			}
		case op < 8 && len(dirs) > 0:
			from, to := pick(dirs), path.Join(dir(), "/"+[]string{"a", "b", "c"}[rng.IntN(3)])
			to = "/" + strings.TrimPrefix(to, "/")
			if !taken(to) && !strings.HasPrefix(to+"/", from+"/") {
				note("movedir", from, to)
				f.move(t, from, to)
			}
		case op < 9 && len(files) > 0:
			p := pick(files)
			note("delete", p)
			if _, err := f.coord.DeleteFile(context.Background(), syncpkg.DeleteCmd{
				UserID: f.u.ID, SyncRootID: f.root.ID, Path: p,
			}); err != nil {
				t.Fatalf("delete %s: %v", p, err)
			}
		case op < 10 && len(dirs) > 0:
			p := pick(dirs)
			note("deletedir", p)
			f.deleteTree(t, p)
		default:
			if rng.IntN(2) == 0 {
				note("retry")
				due()
			}
			note("drain")
			f.work(t, w)
		}
	}
	note("settle")
	// What is still waiting comes due; the injected failures end here.
	due()
	f.settle(t)
}

// A folder delete removes its directories, but never a file and never a
// directory that has a live row again.
func TestDeleteSubtree_PrunesOnlyEmptyDirectoriesWithoutRow(t *testing.T) {
	f := newFixture(t)
	f.put(t, "/a/sub/x.txt", "x")
	f.put(t, "/a/again/y.txt", "y")
	f.put(t, "/a/stray/z.txt", "z")
	f.settle(t)
	if err := os.WriteFile(f.disk("a/stray/unknown"), []byte("keep"), 0o644); err != nil {
		t.Fatal(err)
	}
	f.deleteTree(t, "/a")
	// Recreated before the outbox runs.
	if _, err := f.files.CreateDirectory(context.Background(), f.u.ID, f.root.ID, "/a/again", time.Now()); err != nil {
		t.Fatal(err)
	}
	f.settle(t)
	f.wantBytes(t, "a/stray/unknown", "keep")
	if _, err := os.Stat(f.disk("a/again")); err != nil {
		t.Fatalf("live directory removed: %v", err)
	}
	if _, err := os.Stat(f.disk("a/sub")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("empty directory left: %v", err)
	}
}

// Clients delete files, subfolders and the folder itself at the same time; no
// request may fail because another one was faster.
func TestDelete_ParallelWithinOneSubtree(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	for round := range 5 {
		var files []string
		for i := range 24 {
			p := fmt.Sprintf("/top%d/s%d/f%d.txt", round, i%3, i)
			f.put(t, p, p)
			files = append(files, p)
		}
		f.work(t, f.batching(nil))

		var wg sync.WaitGroup
		// allowed is what the request may report: a single delete answers 404,
		// a folder delete must not fail at all.
		run := func(what string, allowed error, fn func() error) {
			wg.Add(1)
			go func() {
				defer wg.Done()
				if err := fn(); err != nil && !errors.Is(err, allowed) {
					t.Errorf("%s: %v", what, err)
				}
			}()
		}
		top := fmt.Sprintf("/top%d", round)
		for _, p := range []string{top, top + "/s0", top + "/s1", top} {
			run("delete "+p, nil, func() error {
				_, err := f.coord.DeleteSubtree(ctx, syncpkg.DeleteSubtreeCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: p})
				return err
			})
		}
		for _, p := range files {
			run("delete "+p, repository.ErrNotFound, func() error {
				_, err := f.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: p})
				return err
			})
		}
		wg.Wait()
		f.settle(t)
		if _, err := os.Stat(f.disk(top)); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("round %d: %s left on disk: %v", round, top, err)
		}
	}
}
