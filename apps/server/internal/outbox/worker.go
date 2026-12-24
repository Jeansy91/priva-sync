package outbox

import (
	"context"
	"encoding/json"
	"fmt"
	"log/slog"
	"path"
	"strings"
	"time"

	"github.com/google/uuid"
)

const (
	// batchSize is how many rows one claim returns, and so the most a crash can
	// make the worker run again.
	batchSize = 500
	// markTimeout bounds the marking of executed rows, which also happens while
	// the worker is shutting down.
	markTimeout = 10 * time.Second
)

// Handler executes one Kind of side-effect. Returning nil marks the entry
// done; returning an error schedules a retry with backoff. Handlers must be
// idempotent — the worker may re-run an entry after crash recovery.
type Handler func(ctx context.Context, payload json.RawMessage) error

// Worker drains the outbox: a fallback poll runs every PollInterval and the
// Same-TX-Hook (call Wake from inside a coordinator commit) bumps it
// immediately so happy-path latency is bounded by Run, not by Poll.
type Worker struct {
	repo         *Repository
	handlers     map[Kind]Handler
	PollInterval time.Duration
	Backoff      func(attempts int) time.Duration
	// Effect classifies a row for batching. When nil, every row is marked done
	// on its own right after its handler.
	Effect func(kind Kind, payload json.RawMessage) Effect

	wake chan struct{}
	// unmarked holds the rows that ran but are not marked done yet. It survives
	// a failed mark, so the next drain marks them instead of running them again.
	unmarked unmarkedRows
}

// NewWorker builds a worker. handlers maps every Kind that may appear in the
// outbox to its executor; missing kinds are logged and back off forever.
func NewWorker(repo *Repository, handlers map[Kind]Handler) *Worker {
	return &Worker{
		repo:         repo,
		handlers:     handlers,
		PollInterval: 5 * time.Second,
		Backoff:      defaultBackoff,
		wake:         make(chan struct{}, 1),
	}
}

// Wake nudges the worker to drain immediately (Same-TX-Hook). Non-blocking:
// if a wake is already queued, the new signal is dropped. The pending wake
// will pick up everything that has accumulated.
func (w *Worker) Wake() {
	select {
	case w.wake <- struct{}{}:
	default:
	}
}

// Run blocks until ctx is cancelled, draining the outbox on every wake or
// poll tick.
func (w *Worker) Run(ctx context.Context) {
	tick := time.NewTicker(w.PollInterval)
	defer tick.Stop()
	for {
		w.drain(ctx)
		select {
		case <-ctx.Done():
			return
		case <-w.wake:
		case <-tick.C:
		}
	}
}

// drain runs batches until ClaimBatch reports nothing runnable.
func (w *Worker) drain(ctx context.Context) {
	for ctx.Err() == nil {
		if !w.flush(ctx) {
			return
		}
		batch, err := w.repo.ClaimBatch(ctx, batchSize)
		if err != nil {
			slog.Warn("outbox: claim failed", "error", err)
			return
		}
		ran, ok := w.runBatch(ctx, batch)
		if !w.flush(ctx) || !ok || ran == 0 {
			return
		}
	}
}

// runBatch executes the rows of one claim in order. It reports how many rows it
// attempted, and false when the database could not record an outcome, in which
// case nothing further may run.
//
// Rows that need a fresh claim afterwards end the batch early: a successful
// retry (its group was held back and is older than the rest of the batch) and a
// conflict mail (its handler marks sibling rows done, which may be in here).
func (w *Worker) runBatch(ctx context.Context, batch []Entry) (ran int, ok bool) {
	succeeded := make(map[uuid.UUID]int) // group -> last seq that ran
	once := make(map[string]bool)
	for i := range batch {
		if ctx.Err() != nil {
			break
		}
		e := &batch[i]
		if e.prevPending != nil {
			if last, hit := succeeded[e.GroupID]; !hit || last != *e.prevPending {
				continue
			}
		}
		var eff Effect
		if w.Effect != nil {
			eff = w.Effect(e.Kind, e.Payload)
		}
		if w.unmarked.overlaps(eff.Paths) && !w.flush(ctx) {
			return ran, false
		}
		ran++
		if eff.Once == "" || !once[eff.Once] {
			if err := w.execute(ctx, e); err != nil {
				// A shutdown is not the row's fault: leave it as it was.
				if ctx.Err() != nil {
					break
				}
				slog.Warn("outbox: handler failed", "kind", e.Kind, "id", e.ID, "attempts", e.Attempts+1, "error", err)
				if err := w.repo.MarkRetry(ctx, e.ID, err.Error(), w.Backoff(e.Attempts)); err != nil {
					slog.Warn("outbox: mark retry failed", "id", e.ID, "error", err)
					return ran, false
				}
				continue
			}
			once[eff.Once] = true
		}
		succeeded[e.GroupID] = e.Seq
		w.unmarked.add(e.ID, eff.Paths)
		if !eff.Deferrable && !w.flush(ctx) {
			return ran, false
		}
		if e.Attempts > 0 || e.Kind == KindMailSyncConflict {
			break
		}
	}
	return ran, true
}

func (w *Worker) execute(ctx context.Context, e *Entry) error {
	h, ok := w.handlers[e.Kind]
	if !ok {
		return fmt.Errorf("no handler for kind %q", e.Kind)
	}
	return h(ctx, e.Payload)
}

// flush marks the executed rows done in one commit.
func (w *Worker) flush(ctx context.Context) bool {
	if len(w.unmarked.ids) == 0 {
		return true
	}
	markCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), markTimeout)
	defer cancel()
	if err := w.repo.MarkManyDone(markCtx, w.unmarked.ids); err != nil {
		slog.Warn("outbox: mark done failed", "rows", len(w.unmarked.ids), "error", err)
		return false
	}
	w.unmarked = unmarkedRows{}
	return true
}

// unmarkedRows collects executed rows and the paths they touched.
type unmarkedRows struct {
	ids     []uuid.UUID
	paths   map[string]bool // touched paths
	parents map[string]bool // every directory above a touched path
}

func (u *unmarkedRows) add(id uuid.UUID, paths []string) {
	u.ids = append(u.ids, id)
	for _, p := range paths {
		if u.paths == nil {
			u.paths, u.parents = map[string]bool{}, map[string]bool{}
		}
		p = pathKey(p)
		u.paths[p] = true
		for d := path.Dir(p); d != "/" && d != "."; d = path.Dir(d) {
			u.parents[d] = true
		}
	}
}

// overlaps reports whether any of paths equals, contains or lies below a path
// an unmarked row touched.
func (u *unmarkedRows) overlaps(paths []string) bool {
	for _, p := range paths {
		p = pathKey(p)
		if u.parents[p] {
			return true
		}
		for d := p; d != "/" && d != "."; d = path.Dir(d) {
			if u.paths[d] {
				return true
			}
		}
	}
	return false
}

// pathKey folds case so that a case-insensitive data volume is covered; a false
// overlap only costs one commit.
func pathKey(p string) string {
	return strings.ToLower(path.Clean("/" + p))
}

// defaultBackoff: exponential with cap, jitter-free for predictability in
// tests. 1s, 2s, 4s, 8s, ... up to 5min.
func defaultBackoff(attempts int) time.Duration {
	d := time.Second << attempts
	if d > 5*time.Minute || d <= 0 {
		return 5 * time.Minute
	}
	return d
}
