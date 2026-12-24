package outbox_test

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"privasync/server/internal/outbox"
)

// rowName is the payload of the batching tests: it names the row in the record
// of what ran.
type rowName struct {
	Name string `json:"name"`
}

// plant inserts one row due `ago` before now.
func plant(t *testing.T, p *pgxpool.Pool, group uuid.UUID, seq int, kind outbox.Kind, name string, ago time.Duration) {
	t.Helper()
	if _, err := p.Exec(context.Background(),
		`INSERT INTO outbox (group_id, seq, kind, payload, next_attempt_at)
		 VALUES ($1, $2, $3, jsonb_build_object('name', $4::text), NOW() - $5::interval)`,
		group, seq, kind, name, ago.String()); err != nil {
		t.Fatalf("insert: %v", err)
	}
}

// recorder runs every row of the given kinds through fn and records its name.
// Only the worker goroutine writes ran; read it after runWorker returned.
type recorder struct {
	ran []string
	fn  func(name string) error
}

func (r *recorder) handlers() map[outbox.Kind]outbox.Handler {
	h := func(_ context.Context, raw json.RawMessage) error {
		var p rowName
		if err := json.Unmarshal(raw, &p); err != nil {
			return err
		}
		r.ran = append(r.ran, p.Name)
		if r.fn != nil {
			return r.fn(p.Name)
		}
		return nil
	}
	out := map[outbox.Kind]outbox.Handler{}
	for _, k := range outbox.AllKinds {
		out[k] = h
	}
	return out
}

// deferSSE lets SSE rows share a mark and marks every other kind on its own.
func deferSSE(kind outbox.Kind, _ json.RawMessage) outbox.Effect {
	return outbox.Effect{Deferrable: kind == outbox.KindSSETyped}
}

// runWorker runs w until until() holds, then stops it and waits for it.
func runWorker(t *testing.T, w *outbox.Worker, until func() bool) {
	t.Helper()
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
	for deadline := time.Now().Add(30 * time.Second); !until(); time.Sleep(10 * time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatalf("worker did not finish\noutbox:\n%s", dumpOutbox(t))
		}
	}
}

func count(t *testing.T, p *pgxpool.Pool, where string) int {
	t.Helper()
	var n int
	if err := p.QueryRow(context.Background(), `SELECT count(*) FROM outbox WHERE `+where).Scan(&n); err != nil {
		t.Fatalf("count: %v", err)
	}
	return n
}

func noneDue(t *testing.T, p *pgxpool.Pool) func() bool {
	return func() bool { return count(t, p, `done_at IS NULL AND next_attempt_at <= NOW()`) == 0 }
}

func TestWorker_Batches_KeepSeqOrderWithinGroups(t *testing.T) {
	p := getPool(t)
	repo := outbox.NewRepository(p)
	ctx := context.Background()

	const groups, perGroup = 300, 4 // more rows than one batch
	ids := make([]uuid.UUID, groups)
	tx, err := p.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer tx.Rollback(ctx)
	for g := range ids {
		ids[g] = uuid.New()
		for seq := 1; seq <= perGroup; seq++ {
			if _, err := tx.Exec(ctx,
				`INSERT INTO outbox (group_id, seq, kind, payload, next_attempt_at)
				 VALUES ($1, $2, $3, jsonb_build_object('name', $4::text), clock_timestamp())`,
				ids[g], seq, outbox.KindSSETyped, fmt.Sprintf("%04d/%d", g, seq)); err != nil {
				t.Fatal(err)
			}
		}
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}

	rec := &recorder{}
	w := outbox.NewWorker(repo, rec.handlers())
	w.Effect = deferSSE
	runWorker(t, w, noneDue(t, p))

	// Enqueue order is also the sorted order of the names.
	if len(rec.ran) != groups*perGroup || !slices.IsSorted(rec.ran) {
		t.Fatalf("want %d rows in enqueue order, got %d (sorted=%v)", groups*perGroup, len(rec.ran), slices.IsSorted(rec.ran))
	}
}

// A successful retry releases its group, whose rows are older than whatever
// else is due: they run next, as they did with one claim per row.
func TestWorker_Batches_RetriedGroupRunsBeforeNewerRows(t *testing.T) {
	p := getPool(t)
	blocked := uuid.New()
	plant(t, p, blocked, 1, outbox.KindStorageRename, "A>B", 2*time.Second)
	plant(t, p, blocked, 2, outbox.KindSSETyped, "announce A>B", 3*time.Second)
	plant(t, p, uuid.New(), 1, outbox.KindStorageRename, "B>C", time.Second)
	if _, err := p.Exec(context.Background(), `UPDATE outbox SET attempts = 1 WHERE group_id = $1 AND seq = 1`, blocked); err != nil {
		t.Fatal(err)
	}

	rec := &recorder{}
	w := outbox.NewWorker(outbox.NewRepository(p), rec.handlers())
	w.Effect = deferSSE
	runWorker(t, w, noneDue(t, p))

	if want := []string{"A>B", "announce A>B", "B>C"}; !slices.Equal(rec.ran, want) {
		t.Fatalf("order: got %q, want %q", rec.ran, want)
	}
}

func TestWorker_Batches_FailureBlocksOnlyItsGroup(t *testing.T) {
	p := getPool(t)
	bad, good := uuid.New(), uuid.New()
	plant(t, p, good, 1, outbox.KindSSETyped, "before", 10*time.Second)
	plant(t, p, bad, 1, outbox.KindSSETyped, "bad1", 9*time.Second)
	plant(t, p, bad, 2, outbox.KindSSETyped, "bad2", 8*time.Second)
	plant(t, p, bad, 3, outbox.KindSSETyped, "bad3", 7*time.Second)
	plant(t, p, good, 2, outbox.KindSSETyped, "after", 6*time.Second)

	rec := &recorder{fn: func(name string) error {
		if name == "bad2" {
			return errors.New("boom")
		}
		return nil
	}}
	w := outbox.NewWorker(outbox.NewRepository(p), rec.handlers())
	w.Effect = deferSSE
	w.Backoff = func(int) time.Duration { return time.Hour }
	runWorker(t, w, func() bool { return count(t, p, `done_at IS NOT NULL`) == 3 && count(t, p, `attempts = 1`) == 1 })

	if want := []string{"before", "bad1", "bad2", "after"}; !slices.Equal(rec.ran, want) {
		t.Fatalf("ran %q, want %q", rec.ran, want)
	}
	if n := count(t, p, `done_at IS NULL AND payload->>'name' IN ('bad2','bad3')`); n != 2 {
		t.Fatalf("want bad2 and bad3 pending, got %d", n)
	}
	if n := count(t, p, `payload->>'name' = 'bad2' AND attempts = 1 AND next_attempt_at > NOW() AND last_error = 'boom'`); n != 1 {
		t.Fatalf("bad2 not scheduled for retry\n%s", dumpOutbox(t))
	}
}

// A row that is not deferrable is marked before anything else runs, and so is
// everything executed before it.
func TestWorker_Batches_UnsafeKindsAreMarkedImmediately(t *testing.T) {
	p := getPool(t)
	for i, kind := range []outbox.Kind{outbox.KindSSETyped, outbox.KindStorageUntrash, outbox.KindSSETyped, outbox.KindSSETyped} {
		plant(t, p, uuid.New(), 1, kind, fmt.Sprint(i), time.Duration(10-i)*time.Second)
	}
	var marked []int
	rec := &recorder{fn: func(string) error {
		marked = append(marked, count(t, p, `done_at IS NOT NULL`))
		return nil
	}}
	w := outbox.NewWorker(outbox.NewRepository(p), rec.handlers())
	w.Effect = deferSSE
	runWorker(t, w, noneDue(t, p))

	if want := []int{0, 0, 2, 2}; !slices.Equal(marked, want) {
		t.Fatalf("rows marked before each handler: got %v, want %v", marked, want)
	}
}

// The mail handler folds sibling rows of the same batch into one digest; they
// must not run again.
func TestWorker_Batches_FoldedMailRowsRunOnce(t *testing.T) {
	p := getPool(t)
	repo := outbox.NewRepository(p)
	user := uuid.New()
	for i := range 3 {
		mustInsert(t, repo, uuid.New(), 1, outbox.KindMailSyncConflict, conflictMail(user, fmt.Sprint(i)))
	}
	digests := 0
	w := outbox.NewWorker(repo, map[outbox.Kind]outbox.Handler{
		outbox.KindMailSyncConflict: func(ctx context.Context, _ json.RawMessage) error {
			digests++
			pending, err := repo.PendingConflictMails(ctx, user)
			if err != nil {
				return err
			}
			ids := make([]uuid.UUID, 0, len(pending))
			for _, m := range pending {
				ids = append(ids, m.ID)
			}
			return repo.MarkManyDone(ctx, ids)
		},
	})
	runWorker(t, w, noneDue(t, p))
	if digests != 1 {
		t.Fatalf("digest sent %d times, want 1", digests)
	}
}

func TestWorker_Batches_LeaveFutureRowsAndTheirGroupAlone(t *testing.T) {
	p := getPool(t)
	held := uuid.New()
	plant(t, p, held, 1, outbox.KindMailSyncConflict, "held", -time.Hour)
	plant(t, p, held, 2, outbox.KindSSETyped, "behind held", time.Second)
	plant(t, p, uuid.New(), 1, outbox.KindSSETyped, "due", time.Second)

	rec := &recorder{}
	w := outbox.NewWorker(outbox.NewRepository(p), rec.handlers())
	runWorker(t, w, func() bool { return count(t, p, `done_at IS NOT NULL`) == 1 })

	if !slices.Equal(rec.ran, []string{"due"}) || count(t, p, `done_at IS NULL AND attempts = 0`) != 2 {
		t.Fatalf("ran %q\n%s", rec.ran, dumpOutbox(t))
	}
}

func TestWorker_Batches_CancelMarksWhatRanAndLeavesTheRest(t *testing.T) {
	p := getPool(t)
	for i := range 5 {
		plant(t, p, uuid.New(), 1, outbox.KindSSETyped, fmt.Sprint(i), time.Duration(10-i)*time.Second)
	}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	rec := &recorder{fn: func(name string) error {
		if name == "2" {
			cancel()
		}
		return nil
	}}
	w := outbox.NewWorker(outbox.NewRepository(p), rec.handlers())
	w.Effect = deferSSE
	w.Run(ctx) // returns once cancelled

	if done := count(t, p, `done_at IS NOT NULL`); done != 3 {
		t.Fatalf("want the 3 executed rows marked, got %d", done)
	}
	if left := count(t, p, `done_at IS NULL AND attempts = 0`); left != 2 {
		t.Fatalf("want 2 rows untouched, got %d", left)
	}
}

// When the mark fails, the executed rows are marked later, not run again.
func TestWorker_Batches_FailedMarkIsRepeatedWithoutRerunning(t *testing.T) {
	p := getPool(t)
	ctx := context.Background()
	exec := func(sql string) {
		t.Helper()
		if _, err := p.Exec(ctx, sql); err != nil {
			t.Fatal(err)
		}
	}
	exec(`CREATE OR REPLACE FUNCTION outbox_refuse() RETURNS trigger LANGUAGE plpgsql
	      AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$`)
	exec(`CREATE TRIGGER outbox_refuse BEFORE UPDATE ON outbox FOR EACH ROW EXECUTE FUNCTION outbox_refuse()`)
	heal := func() {
		exec(`DROP TRIGGER IF EXISTS outbox_refuse ON outbox`)
	}
	t.Cleanup(func() {
		heal()
		exec(`DROP FUNCTION IF EXISTS outbox_refuse()`)
	})
	plant(t, p, uuid.New(), 1, outbox.KindSSETyped, "once", time.Second)

	ran := make(chan struct{}, 10)
	rec := &recorder{fn: func(string) error { ran <- struct{}{}; return nil }}
	w := outbox.NewWorker(outbox.NewRepository(p), rec.handlers())
	w.PollInterval = 20 * time.Millisecond
	healed := false
	runWorker(t, w, func() bool {
		if !healed && len(ran) > 0 {
			time.Sleep(100 * time.Millisecond) // a few polls with marking refused
			heal()
			healed = true
		}
		return healed && count(t, p, `done_at IS NULL`) == 0
	})
	if len(rec.ran) != 1 {
		t.Fatalf("handler ran %d times, want 1", len(rec.ran))
	}
}
