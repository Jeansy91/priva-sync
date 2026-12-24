package sync_test

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"
	"lukechampine.com/blake3"

	"privasync/server/internal/mail"
	"privasync/server/internal/model"
	"privasync/server/internal/storage"
	syncpkg "privasync/server/internal/sync"
)

// Row changes and their outbox entries commit together (ADR-0097).

type fixture struct {
	*rig
	u    *model.User
	root *model.SyncRoot
}

func newFixture(t *testing.T) fixture {
	t.Helper()
	r := newRig(t)
	u := r.makeUser(t)
	return fixture{rig: r, u: u, root: r.makeRoot(t, u.ID)}
}

// uploadCmd stages body next to path and returns the command an adapter would
// build for it.
func (f fixture) uploadCmd(t *testing.T, path, body string, ifMatch *int64) syncpkg.UploadCmd {
	t.Helper()
	staging := storage.StagingPath(path)
	writeStaging(t, f.rig, f.u.ID, f.root.ID, staging, []byte(body))
	sum := blake3.Sum256([]byte(body))
	return syncpkg.UploadCmd{
		UserID: f.u.ID, SyncRootID: f.root.ID, Path: path, StagingPath: staging,
		Size: int64(len(body)), ContentHash: sum[:], MTime: time.Now(), IfMatch: ifMatch,
	}
}

func (f fixture) upload(t *testing.T, path, body string) *model.File {
	t.Helper()
	res, err := f.coord.UploadFile(context.Background(), f.uploadCmd(t, path, body, nil))
	if err != nil {
		t.Fatalf("upload %s: %v", path, err)
	}
	f.drainOutbox(t)
	return res.File
}

func (f fixture) disk(path string) string {
	return filepath.Join(f.dir, f.u.ID.String(), f.root.ID.String(), path)
}

func (f fixture) wantBytes(t *testing.T, path, body string) {
	t.Helper()
	got, err := os.ReadFile(f.disk(path))
	if err != nil || string(got) != body {
		t.Fatalf("bytes at %.40s = %q, %v; want %q", path, got, err, body)
	}
}

func (f fixture) count(t *testing.T, query string, args ...any) int {
	t.Helper()
	var n int
	if err := f.pool.QueryRow(context.Background(), query, args...).Scan(&n); err != nil {
		t.Fatalf("count: %v", err)
	}
	return n
}

func (f fixture) pendingOutbox(t *testing.T) int {
	t.Helper()
	return f.count(t, `SELECT COUNT(*) FROM outbox WHERE done_at IS NULL`)
}

// state renders everything a mutation may change in the database.
func (f fixture) state(t *testing.T) string {
	t.Helper()
	var s string
	err := f.pool.QueryRow(context.Background(), `
		SELECT concat_ws(E'\n',
		  (SELECT string_agg(concat_ws('|', id, path, size, server_version, seq, is_deleted, trash_path), E'\n' ORDER BY path, id)
		     FROM files WHERE user_id = $1),
		  (SELECT concat_ws('|', used_bytes, trash_bytes) FROM users WHERE id = $1),
		  (SELECT string_agg(concat_ws('|', c.id, c.resolved), ',' ORDER BY c.id)
		     FROM conflicts c JOIN files f ON f.id = c.file_id WHERE f.user_id = $1),
		  (SELECT COUNT(*)::text FROM move_events WHERE sync_root_id = $2),
		  (SELECT COUNT(*)::text FROM outbox WHERE done_at IS NULL))
	`, f.u.ID, f.root.ID).Scan(&s)
	if err != nil {
		t.Fatalf("state: %v", err)
	}
	return s
}

// failOutbox makes every outbox insert for this user fail until the returned
// function is called -- the second half of a mutation breaking down.
func (f fixture) failOutbox(t *testing.T) func() {
	t.Helper()
	ctx := context.Background()
	drop := func() {
		if _, err := f.pool.Exec(ctx, `DROP TRIGGER IF EXISTS test_fail_outbox ON outbox`); err != nil {
			t.Fatalf("drop trigger: %v", err)
		}
	}
	for _, q := range []string{
		`CREATE OR REPLACE FUNCTION test_fail_outbox() RETURNS trigger LANGUAGE plpgsql AS $$
		 BEGIN
		   IF NEW.payload->>'user_id' = TG_ARGV[0] THEN RAISE EXCEPTION 'injected outbox failure'; END IF;
		   RETURN NEW;
		 END $$`,
		`DROP TRIGGER IF EXISTS test_fail_outbox ON outbox`,
		fmt.Sprintf(`CREATE TRIGGER test_fail_outbox BEFORE INSERT ON outbox
		 FOR EACH ROW EXECUTE FUNCTION test_fail_outbox('%s')`, f.u.ID),
	} {
		if _, err := f.pool.Exec(ctx, q); err != nil {
			t.Fatalf("install trigger: %v", err)
		}
	}
	t.Cleanup(drop)
	return drop
}

func TestCoordinator_Mutations_AreAtomicWithTheirOutboxEntries(t *testing.T) {
	ctx := context.Background()

	// realConflictOn leaves an open conflict on /a.txt behind.
	realConflictOn := func(t *testing.T, f fixture) uuid.UUID {
		f.upload(t, "/a.txt", "winner")
		f.upload(t, "/a.txt", "loser!!")
		var id uuid.UUID
		if err := f.pool.QueryRow(ctx,
			`SELECT c.id FROM conflicts c JOIN files f ON f.id = c.file_id WHERE f.user_id = $1`, f.u.ID,
		).Scan(&id); err != nil {
			t.Fatalf("conflict id: %v", err)
		}
		return id
	}
	trashFile := func(t *testing.T, f fixture) *model.File {
		f.upload(t, "/d/a.txt", "trash me")
		res, err := f.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/d/a.txt"})
		if err != nil {
			t.Fatalf("delete: %v", err)
		}
		f.drainOutbox(t)
		return res.File
	}
	mkdir := func(t *testing.T, f fixture, path string) {
		if _, err := f.files.CreateDirectory(ctx, f.u.ID, f.root.ID, path, time.Now()); err != nil {
			t.Fatalf("mkdir: %v", err)
		}
	}
	resolve := func(s syncpkg.ResolveStrategy) func(*testing.T, fixture) func() error {
		return func(t *testing.T, f fixture) func() error {
			id := realConflictOn(t, f)
			return func() error {
				_, err := f.coord.ResolveConflict(ctx, syncpkg.ResolveConflictCmd{UserID: f.u.ID, ConflictID: id, Strategy: s})
				return err
			}
		}
	}
	move := func(from, to string, setup func(*testing.T, fixture)) func(*testing.T, fixture) func() error {
		return func(t *testing.T, f fixture) func() error {
			setup(t, f)
			return func() error {
				_, err := f.coord.MoveFile(ctx, syncpkg.MoveCmd{UserID: f.u.ID, SyncRootID: f.root.ID, From: from, To: to})
				return err
			}
		}
	}
	cp := func(from, to string, setup func(*testing.T, fixture)) func(*testing.T, fixture) func() error {
		return func(t *testing.T, f fixture) func() error {
			setup(t, f)
			return func() error {
				_, err := f.coord.CopyFile(ctx, syncpkg.CopyCmd{UserID: f.u.ID, SyncRootID: f.root.ID, From: from, To: to})
				return err
			}
		}
	}
	oneFile := func(t *testing.T, f fixture) { f.upload(t, "/d/a.txt", "content") }

	cases := map[string]func(*testing.T, fixture) func() error{
		"upload new": func(t *testing.T, f fixture) func() error {
			return func() error {
				_, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/new/a.txt", "bytes", nil))
				return err
			}
		},
		"upload overwrite": func(t *testing.T, f fixture) func() error {
			v := f.upload(t, "/a.txt", "one").ServerVersion
			return func() error {
				_, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/a.txt", "second", &v))
				return err
			}
		},
		"upload real conflict": func(t *testing.T, f fixture) func() error {
			f.upload(t, "/a.txt", "one")
			return func() error {
				_, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/a.txt", "other", nil))
				return err
			}
		},
		"delete file": func(t *testing.T, f fixture) func() error {
			oneFile(t, f)
			return func() error {
				_, err := f.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/d/a.txt"})
				return err
			}
		},
		"delete subtree, file row": func(t *testing.T, f fixture) func() error {
			oneFile(t, f)
			return func() error {
				_, err := f.coord.DeleteSubtree(ctx, syncpkg.DeleteSubtreeCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/d/a.txt"})
				return err
			}
		},
		"delete subtree, directory row": func(t *testing.T, f fixture) func() error {
			mkdir(t, f, "/empty")
			return func() error {
				_, err := f.coord.DeleteSubtree(ctx, syncpkg.DeleteSubtreeCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/empty"})
				return err
			}
		},
		"move file":      move("/d/a.txt", "/e/b.txt", oneFile),
		"move directory": move("/d", "/e", oneFile),
		"move conflict": move("/d/a.txt", "/b.txt", func(t *testing.T, f fixture) {
			oneFile(t, f)
			f.upload(t, "/b.txt", "occupant")
		}),
		"copy file":      cp("/d/a.txt", "/e/b.txt", oneFile),
		"copy directory": cp("/d", "/e", oneFile),
		"restore": func(t *testing.T, f fixture) func() error {
			id := trashFile(t, f).ID
			return func() error {
				_, err := f.coord.RestoreFromTrash(ctx, syncpkg.RestoreCmd{UserID: f.u.ID, SyncRootID: f.root.ID, FileID: id})
				return err
			}
		},
		"restore conflict": func(t *testing.T, f fixture) func() error {
			id := trashFile(t, f).ID
			f.upload(t, "/d/a.txt", "occupant")
			return func() error {
				_, err := f.coord.RestoreFromTrash(ctx, syncpkg.RestoreCmd{UserID: f.u.ID, SyncRootID: f.root.ID, FileID: id})
				return err
			}
		},
		"resolve keep_conflict": resolve(syncpkg.StrategyKeepConflict),
		"resolve keep_both":     resolve(syncpkg.StrategyKeepBoth),
	}

	for name, setup := range cases {
		t.Run(name, func(t *testing.T) {
			f := newFixture(t)
			op := setup(t, f)
			before := f.state(t)

			restore := f.failOutbox(t)
			if err := op(); err == nil {
				t.Fatal("expected the injected outbox failure")
			}
			if after := f.state(t); after != before {
				t.Fatalf("a failed mutation left traces\nbefore:\n%s\nafter:\n%s", before, after)
			}

			restore()
			// The upload cases stage anew on each call; all others repeat as-is.
			if err := op(); err != nil {
				t.Fatalf("retry: %v", err)
			}
			if f.state(t) == before {
				t.Fatal("retry changed nothing")
			}
			f.drainOutbox(t)
		})
	}
}

func TestCoordinator_UploadFile_RetryAfterFailureStoresBytes(t *testing.T) {
	f := newFixture(t)
	restore := f.failOutbox(t)
	if _, err := f.coord.UploadFile(context.Background(), f.uploadCmd(t, "/a.txt", "precious", nil)); err == nil {
		t.Fatal("expected failure")
	}
	restore()
	f.upload(t, "/a.txt", "precious")
	f.wantBytes(t, "/a.txt", "precious")
}

func TestCoordinator_UploadFile_IdenticalUpload_RestoresMissingBytes(t *testing.T) {
	for name, damage := range map[string]func(string) error{
		"missing":   os.Remove,
		"truncated": func(p string) error { return os.Truncate(p, 2) },
	} {
		t.Run(name, func(t *testing.T) {
			f := newFixture(t)
			first := f.upload(t, "/a.txt", "precious")
			if err := damage(f.disk("/a.txt")); err != nil {
				t.Fatal(err)
			}
			before := f.state(t)

			cmd := f.uploadCmd(t, "/a.txt", "precious", nil)
			res, err := f.coord.UploadFile(context.Background(), cmd)
			if err != nil {
				t.Fatalf("re-upload: %v", err)
			}
			if res.Conflict != syncpkg.ConflictNone || res.File.ServerVersion != first.ServerVersion {
				t.Fatalf("got conflict=%v version=%d, want the unchanged row", res.Conflict, res.File.ServerVersion)
			}
			if n := f.pendingOutbox(t); n != 1 {
				t.Fatalf("pending outbox entries = %d, want the one rename", n)
			}
			f.drainOutbox(t)
			f.wantBytes(t, "/a.txt", "precious")
			if after := f.state(t); after != before {
				t.Fatalf("row or quota changed\nbefore:\n%s\nafter:\n%s", before, after)
			}
		})
	}
}

func TestCoordinator_UploadFile_IdenticalUpload_BytesPresentDropsStaging(t *testing.T) {
	f := newFixture(t)
	f.upload(t, "/a.txt", "precious")
	cmd := f.uploadCmd(t, "/a.txt", "precious", nil)
	if _, err := f.coord.UploadFile(context.Background(), cmd); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(f.disk(cmd.StagingPath)); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("staging should be gone: %v", err)
	}
	if n := f.pendingOutbox(t); n != 0 {
		t.Fatalf("pending outbox entries = %d, want 0", n)
	}
}

func TestCoordinator_UploadFile_IdenticalUpload_WhileRenameStillQueued(t *testing.T) {
	f := newFixture(t)
	ctx := context.Background()
	first, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/a.txt", "precious", nil))
	if err != nil {
		t.Fatal(err)
	}
	second, err := f.coord.UploadFile(ctx, f.uploadCmd(t, "/a.txt", "precious", nil))
	if err != nil {
		t.Fatal(err)
	}
	if second.File.ServerVersion != first.File.ServerVersion || second.Conflict != syncpkg.ConflictNone {
		t.Fatalf("second upload changed the row: %+v", second)
	}
	f.drainOutbox(t)
	f.wantBytes(t, "/a.txt", "precious")
	if n := f.pendingOutbox(t); n != 0 {
		t.Fatalf("pending outbox entries = %d, want 0", n)
	}
}

func TestOutbox_ReplayedStagingAndTrashMovesAreDone(t *testing.T) {
	f := newFixture(t)
	rootID := f.root.ID.String()
	staging := storage.StagingPath("/a.txt")
	trash := storage.BuildTrashPath("/a.txt", time.Now())
	writeStaging(t, f.rig, f.u.ID, f.root.ID, staging, []byte("x"))

	for _, m := range [][2]string{{staging, "/a.txt"}, {"/a.txt", trash}} {
		for range 2 {
			if err := f.stor.MoveFile(f.u.ID, rootID, m[0], m[1]); err != nil {
				t.Fatalf("move %s -> %s: %v", m[0], m[1], err)
			}
		}
	}
	// Source and target both gone: the bytes are lost, which must stay visible.
	if err := f.stor.MoveFile(f.u.ID, rootID, staging, "/b.txt"); err == nil {
		t.Fatal("expected an error for a move with neither side present")
	}
	// An ordinary pair is ambiguous and keeps retrying.
	writeStaging(t, f.rig, f.u.ID, f.root.ID, "/c.txt", []byte("x"))
	if err := f.stor.MoveFile(f.u.ID, rootID, "/gone.txt", "/c.txt"); err == nil {
		t.Fatal("expected an error for a missing ordinary source")
	}
}

func TestCoordinator_LongNames(t *testing.T) {
	ctx := context.Background()
	for name, seg := range map[string]string{
		"245":       strings.Repeat("a", 241) + ".txt",
		"255":       strings.Repeat("a", 251) + ".txt",
		"255 runes": strings.Repeat("é", 125) + "a.txt",
		"255 ext":   "a." + strings.Repeat("e", 253),
	} {
		t.Run(name, func(t *testing.T) {
			f := newFixture(t)
			path := "/d/" + seg
			f.upload(t, path, "one")
			f.wantBytes(t, path, "one")

			// Real conflict: the loser copy needs a name that fits.
			res, err := f.coord.UploadFile(ctx, f.uploadCmd(t, path, "other", nil))
			if err != nil || res.Conflict != syncpkg.ConflictReal {
				t.Fatalf("conflict upload: %v %+v", err, res)
			}
			loser := filepath.Base(res.ConflictPath)
			if len(loser) > storage.MaxSegmentBytes || !utf8.ValidString(loser) || !strings.Contains(loser, ".conflict-") {
				t.Fatalf("conflict name (%d bytes): %s", len(loser), loser)
			}
			f.drainOutbox(t)
			f.wantBytes(t, res.ConflictPath, "other")

			var id uuid.UUID
			if err := f.pool.QueryRow(ctx,
				`SELECT c.id FROM conflicts c JOIN files f ON f.id = c.file_id WHERE f.user_id = $1`, f.u.ID,
			).Scan(&id); err != nil {
				t.Fatal(err)
			}
			if _, err := f.coord.ResolveConflict(ctx, syncpkg.ResolveConflictCmd{
				UserID: f.u.ID, ConflictID: id, Strategy: syncpkg.StrategyKeepBoth,
			}); err != nil {
				t.Fatalf("keep both: %v", err)
			}
			f.drainOutbox(t)

			del, err := f.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: f.u.ID, SyncRootID: f.root.ID, Path: path})
			if err != nil {
				t.Fatalf("delete: %v", err)
			}
			f.drainOutbox(t)
			f.wantBytes(t, *del.File.TrashPath, "one")
		})
	}

	t.Run("256 is refused", func(t *testing.T) {
		f := newFixture(t)
		_, err := f.coord.UploadFile(ctx, syncpkg.UploadCmd{
			UserID: f.u.ID, SyncRootID: f.root.ID, Path: "/" + strings.Repeat("a", 256),
		})
		if !errors.Is(err, storage.ErrInvalidUserPath) {
			t.Fatalf("got %v, want ErrInvalidUserPath", err)
		}
	})
}

// Every transaction must get by on the one connection it holds: with a pool
// this small a second acquire inside one would hang. The warning-band mail and
// SSE subscribers are wired in because they run inside the upload's TX.
func TestCoordinator_UploadFile_ParallelOnSmallPool(t *testing.T) {
	cfg := getPool(t).Config()
	cfg.MaxConns = 2
	small, err := pgxpool.NewWithConfig(context.Background(), cfg)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(small.Close)

	r := newRigOn(t, small)
	u := r.makeUser(t)
	f := fixture{rig: r, u: u, root: r.makeRoot(t, u.ID)}
	mail.NewSubscriber(r.outRep, r.users).Register(r.bus)
	syncpkg.NewQuotaSSESubscriber(r.outRep).Register(r.bus)
	const n, size = 40, 10
	if _, err := small.Exec(context.Background(),
		`UPDATE users SET quota_bytes = $2, email_notify = TRUE WHERE id = $1`, u.ID, n*size+20); err != nil {
		t.Fatal(err)
	}

	cmds := make([]syncpkg.UploadCmd, n)
	for i := range cmds {
		cmds[i] = f.uploadCmd(t, fmt.Sprintf("/new/%d/f%02d.bin", i%3, i), strings.Repeat("x", size), nil)
	}
	// Two writers of one new path: one wins, the other learns it is identical.
	cmds = append(cmds, f.uploadCmd(t, "/new/0/f00.bin", strings.Repeat("x", size), nil))

	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	var wg sync.WaitGroup
	errs := make(chan error, len(cmds))
	for _, cmd := range cmds {
		wg.Go(func() {
			res, err := r.coord.UploadFile(ctx, cmd)
			if err == nil && res.Conflict != syncpkg.ConflictNone {
				err = fmt.Errorf("%s: unexpected conflict %v", cmd.Path, res.Conflict)
			}
			errs <- err
		})
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		if err != nil {
			t.Fatal(err)
		}
	}
	if got := f.count(t, `SELECT COUNT(*) FROM files WHERE user_id = $1 AND NOT is_dir AND NOT is_deleted`, u.ID); got != n {
		t.Fatalf("files = %d, want %d", got, n)
	}
	if got := f.count(t, `SELECT used_bytes FROM users WHERE id = $1`, u.ID); got != n*size {
		t.Fatalf("used_bytes = %d, want %d", got, n*size)
	}
}
