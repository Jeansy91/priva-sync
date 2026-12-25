package sync_test

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"privasync/server/internal/outbox"
	sseevents "privasync/server/internal/sse/events"
	syncpkg "privasync/server/internal/sync"
)

// outboxRig is a rig whose own worker batches the way the server's does, with
// SSE publishes captured.
type outboxRig struct {
	*rig
	user, root uuid.UUID
	sse        *capturingPublisher
	handlers   outbox.Registry
}

func newOutboxRig(t *testing.T) outboxRig {
	t.Helper()
	r := newRig(t)
	o := outboxRig{rig: r, user: uuid.New(), root: uuid.New(), sse: &capturingPublisher{}}
	o.handlers = syncpkg.BuildHandlers(r.stor, nil, nil, r.users, r.files, r.outRep, "")
	o.handlers[outbox.KindSSETyped] = syncpkg.TypedSSEHandler(o.sse)
	return o
}

// run drains the outbox with a fresh worker, as after a restart.
func (o outboxRig) run(t *testing.T, repo *outbox.Repository) {
	t.Helper()
	w := outbox.NewWorker(repo, o.handlers)
	w.Effect = syncpkg.OutboxEffect
	w.Holds = syncpkg.OutboxHolds(o.stor)
	ctx, cancel := context.WithCancel(context.Background())
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		w.Run(ctx)
	}()
	defer func() {
		cancel()
		<-stopped
	}()
	for deadline := time.Now().Add(30 * time.Second); o.pending(t) > 0; time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("outbox did not drain, %d rows left", o.pending(t))
		}
	}
}

func (o outboxRig) pending(t *testing.T) int {
	t.Helper()
	var n int
	if err := o.pool.QueryRow(context.Background(), `SELECT count(*) FROM outbox WHERE done_at IS NULL`).Scan(&n); err != nil {
		t.Fatal(err)
	}
	return n
}

// enqueue writes one group in one transaction.
func (o outboxRig) enqueue(t *testing.T, payloads ...outbox.Payload) {
	t.Helper()
	ctx := context.Background()
	err := pgx.BeginFunc(ctx, o.pool, func(tx pgx.Tx) error {
		batch := outbox.NewBatch(ctx, tx, o.outRep, uuid.New())
		for _, p := range payloads {
			if err := batch.Add(p); err != nil {
				return err
			}
		}
		return nil
	})
	if err != nil {
		t.Fatalf("enqueue: %v", err)
	}
}

func (o outboxRig) rename(from, to string) syncpkg.RenamePayload {
	return syncpkg.RenamePayload{UserID: o.user, RootID: o.root, From: from, To: to}
}

func (o outboxRig) quotaPing() syncpkg.TypedSSEPayload {
	return syncpkg.NewTypedSSEPayload(o.user, sseevents.QuotaUpdated{})
}

func (o outboxRig) staging(t *testing.T, target, body string) string {
	t.Helper()
	p := target + ".staging-" + uuid.NewString()
	writeStaging(t, o.rig, o.user, o.root, p, []byte(body))
	return p
}

func (o outboxRig) wantFile(t *testing.T, path, body string) {
	t.Helper()
	got, err := os.ReadFile(filepath.Join(o.dir, o.user.String(), o.root.String(), path))
	if err != nil || string(got) != body {
		t.Fatalf("%s: got %q (%v), want %q", path, got, err, body)
	}
}

// A crash between the handlers and the mark replays the whole batch. Staging
// renames, trash moves and SSE publishes must end in the same state.
func TestOutbox_ReplayOfAnUnmarkedBatch(t *testing.T) {
	o := newOutboxRig(t)
	writeStaging(t, o.rig, o.user, o.root, "/old.txt", []byte("old"))
	trash := ".trash/old.txt/2026-01-01T00-00-00Z/old.txt"
	o.enqueue(t, o.rename(o.staging(t, "/a.txt", "a"), "/a.txt"), o.quotaPing())
	o.enqueue(t, syncpkg.TrashPayload{UserID: o.user, RootID: o.root, From: "/old.txt", To: trash}, o.quotaPing())
	o.enqueue(t, o.rename(o.staging(t, "/b.txt", "b"), "/b.txt"), o.quotaPing())

	// The crashed run: every handler succeeds, nothing gets marked.
	ctx := context.Background()
	batch, err := o.outRep.ClaimBatch(ctx, 100)
	if err != nil || len(batch) != 6 {
		t.Fatalf("claim: %d rows, %v", len(batch), err)
	}
	for _, e := range batch {
		if !syncpkg.OutboxEffect(e.Kind, e.Payload).Deferrable {
			t.Fatalf("%s: expected a deferrable row", e.Kind)
		}
		if err := o.handlers[e.Kind](ctx, e.Payload); err != nil {
			t.Fatalf("%s: %v", e.Kind, err)
		}
	}
	o.sse.calls = nil

	o.run(t, o.outRep)

	o.wantFile(t, "/a.txt", "a")
	o.wantFile(t, "/b.txt", "b")
	o.wantFile(t, trash, "old")
	// Three identical quota pings of one user collapse into one publish.
	if n := len(o.sse.calls); n != 1 {
		t.Fatalf("published %d events, want 1", n)
	}
}

// Deleting a file and uploading it again must not leave the delete unmarked
// while the upload's rename runs: replayed, it would trash the new bytes.
func TestOutbox_OverlappingPathsAreMarkedBeforeTheNextRow(t *testing.T) {
	o := newOutboxRig(t)
	writeStaging(t, o.rig, o.user, o.root, "/d/a.txt", []byte("old"))
	o.enqueue(t, syncpkg.TrashPayload{UserID: o.user, RootID: o.root, From: "/d/a.txt", To: ".trash/d/a.txt/x/a.txt"})
	o.enqueue(t, o.rename(o.staging(t, "/d/other.txt", "other"), "/d/other.txt"))
	o.enqueue(t, o.rename(o.staging(t, "/d/a.txt", "new"), "/d/a.txt"))

	var marked []int
	rename := o.handlers[outbox.KindStorageRename]
	o.handlers[outbox.KindStorageRename] = func(ctx context.Context, raw json.RawMessage) error {
		var n int
		if err := o.pool.QueryRow(ctx, `SELECT count(*) FROM outbox WHERE done_at IS NOT NULL`).Scan(&n); err != nil {
			return err
		}
		marked = append(marked, n)
		return rename(ctx, raw)
	}
	o.run(t, o.outRep)

	// The unrelated upload shares the delete's batch; the re-upload does not.
	if fmt.Sprint(marked) != "[0 2]" {
		t.Fatalf("rows marked before each rename: %v, want [0 2]", marked)
	}
	o.wantFile(t, "/d/a.txt", "new")
}

func TestOutboxEffect_UnsafeKinds(t *testing.T) {
	id := uuid.New()
	for _, p := range []outbox.Payload{
		syncpkg.RenamePayload{UserID: id, RootID: id, From: "/a", To: "/b"},
		syncpkg.UntrashPayload{UserID: id, RootID: id, From: ".trash/a", To: "/a"},
		syncpkg.CopyPayload{UserID: id, RootID: id, From: "/a", To: "/b"},
	} {
		o := newEffect(t, p)
		if o.Deferrable || len(o.Paths) != 2 {
			t.Errorf("%s: %+v", p.Kind(), o)
		}
	}
	for _, kind := range []outbox.Kind{outbox.KindMailSyncConflict, outbox.KindMailQuotaWarning} {
		if syncpkg.OutboxEffect(kind, []byte(`{}`)).Deferrable {
			t.Errorf("%s must be marked on its own", kind)
		}
	}
}

// statementCounter counts the statements sent over a pool.
type statementCounter struct{ all, writes atomic.Int64 }

func (c *statementCounter) TraceQueryStart(ctx context.Context, _ *pgx.Conn, d pgx.TraceQueryStartData) context.Context {
	c.all.Add(1)
	if strings.HasPrefix(strings.TrimSpace(d.SQL), "UPDATE") {
		c.writes.Add(1)
	}
	return ctx
}

func (*statementCounter) TraceQueryEnd(context.Context, *pgx.Conn, pgx.TraceQueryEndData) {}

// Each write outside a transaction is one commit, so bulk uploads must cost a
// handful of them, not one per row.
func TestOutbox_BulkUploadsCommitPerBatch(t *testing.T) {
	o := newOutboxRig(t)
	ctx := context.Background()
	const uploads = 1000

	err := pgx.BeginFunc(ctx, o.pool, func(tx pgx.Tx) error {
		for i := range uploads {
			to := fmt.Sprintf("/f%d.txt", i)
			batch := outbox.NewBatch(ctx, tx, o.outRep, uuid.New())
			for _, p := range []outbox.Payload{o.rename(o.staging(t, to, "x"), to), o.quotaPing(), o.quotaPing()} {
				if err := batch.Add(p); err != nil {
					return err
				}
			}
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}

	cfg := o.pool.Config()
	counter := &statementCounter{}
	cfg.ConnConfig.Tracer = counter
	traced, err := pgxpool.NewWithConfig(ctx, cfg)
	if err != nil {
		t.Fatal(err)
	}
	defer traced.Close()

	o.run(t, outbox.NewRepository(traced))

	// 3000 rows in batches of 500: six marks, one claim each and a last empty one.
	if w, all := counter.writes.Load(), counter.all.Load(); w > 10 || all > 30 {
		t.Fatalf("%d writes, %d statements for %d rows", w, all, 3*uploads)
	}
}

func newEffect(t *testing.T, p outbox.Payload) outbox.Effect {
	t.Helper()
	raw, err := json.Marshal(p)
	if err != nil {
		t.Fatal(err)
	}
	return syncpkg.OutboxEffect(p.Kind(), raw)
}
