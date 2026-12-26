package outbox

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"path"
	"slices"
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
	// stuckBackoffFactor stretches the backoff of an ErrDeterministic row: with
	// the default backoff from 12 seconds up to one hour.
	stuckBackoffFactor = 12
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
	// Holds names the paths a failed row still needs, which later rows must not
	// touch, or reports that nothing is left for it to do. When nil, a failed
	// row holds all of its Effect.Paths.
	Holds func(kind Kind, payload json.RawMessage, lastError string) (paths []string, gone bool)

	// Blocker names a file that stands where a failed row needs a directory, or
	// "". Rows on exactly that file may pass the failed row: nothing else can
	// free its way. Optional.
	Blocker func(kind Kind, payload json.RawMessage, lastError string) string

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
		w.Drain(ctx)
		select {
		case <-ctx.Done():
			return
		case <-w.wake:
		case <-tick.C:
		}
	}
}

// Drain runs batches until ClaimBatch reports nothing runnable. It must not be
// called while Run is active: entries are executed by one goroutine only.
func (w *Worker) Drain(ctx context.Context) {
	for ctx.Err() == nil {
		if !w.flush(ctx) {
			return
		}
		batch, err := w.claim(ctx)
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

// claim returns the next batch without the rows that have to wait.
func (w *Worker) claim(ctx context.Context) ([]Entry, error) {
	held, _, err := w.held(ctx)
	if err != nil {
		return nil, err
	}
	batch, err := w.repo.ClaimBatch(ctx, batchSize, held...)
	if err != nil || len(batch) == 0 {
		return nil, err
	}
	// Asked again: a row committed just before the claim may have to wait too.
	held, retired, err := w.held(ctx)
	if err != nil || len(held)+len(retired) == 0 {
		return batch, err
	}
	wait := make(map[uuid.UUID]bool, len(held)+len(retired))
	for _, id := range append(held, retired...) {
		wait[id] = true
	}
	return slices.DeleteFunc(batch, func(e Entry) bool { return wait[e.ID] }), nil
}

// held returns the rows that have to wait for an earlier one (ADR-0102): rows
// with paths keep their enqueue order wherever those overlap, across groups. A
// failed row holds what Holds reports for it. One with nothing left to do and
// nothing before it that could still bring its source is retired: retried
// later, it would take away whatever has appeared there since.
func (w *Worker) held(ctx context.Context) (held, retired []uuid.UUID, err error) {
	if w.Effect == nil {
		return nil, nil, nil
	}
	rows, err := w.repo.PendingStorage(ctx, true)
	if err != nil {
		return nil, nil, err
	}
	var taken holds
	var seen unmarkedRows // only its path sets are used
	for _, r := range rows {
		eff := w.Effect(r.Kind, r.Payload)
		switch {
		case taken.overlaps(eff.Paths):
			held = append(held, r.ID)
			taken.add(eff.Paths)
		case r.Attempts > 0:
			paths, gone := eff.Paths, false
			var lastError, blocker string
			if r.LastError != nil {
				lastError = *r.LastError
			}
			if w.Holds != nil {
				paths, gone = w.Holds(r.Kind, r.Payload, lastError)
			}
			if w.Blocker != nil {
				blocker = w.Blocker(r.Kind, r.Payload, lastError)
			}
			if gone && !seen.overlaps(eff.Paths) {
				slog.Warn("outbox: retired, its source is gone", "kind", r.Kind, "id", r.ID, "error", r.LastError)
				retired = append(retired, r.ID)
				continue
			}
			if blocker != "" {
				taken.addPassable(paths, blocker)
			} else {
				taken.add(paths)
			}
		}
		seen.add(r.ID, eff.Paths)
	}
	if len(retired) > 0 {
		if err := w.repo.MarkManyDone(ctx, retired); err != nil {
			return nil, nil, err
		}
	}
	return held, retired, nil
}

// runBatch executes the rows of one claim in order. It reports how many rows it
// attempted, and false when the database could not record an outcome, in which
// case nothing further may run.
//
// A failed row does not end the batch: only later rows of the batch that
// overlap it, or a row skipped because of it, are skipped as well.
//
// Rows that need a fresh claim afterwards end the batch early: a successful
// retry (its group was held back and is older than the rest of the batch) and
// a conflict mail (its handler marks sibling rows done, which may be in here).
func (w *Worker) runBatch(ctx context.Context, batch []Entry) (ran int, ok bool) {
	succeeded := make(map[uuid.UUID]int) // group -> last seq that ran
	once := make(map[string]bool)
	var blocked holds // paths of rows that failed or were skipped
	for i := range batch {
		if ctx.Err() != nil {
			break
		}
		e := &batch[i]
		var eff Effect
		if w.Effect != nil {
			eff = w.Effect(e.Kind, e.Payload)
		}
		if e.prevPending != nil {
			if last, hit := succeeded[e.GroupID]; !hit || last != *e.prevPending {
				blocked.add(eff.Paths)
				continue
			}
		}
		if blocked.overlaps(eff.Paths) {
			blocked.add(eff.Paths)
			continue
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
				backoff := w.Backoff(e.Attempts)
				if errors.Is(err, ErrDeterministic) {
					backoff = min(stuckBackoffFactor*backoff, time.Hour)
				}
				if err := w.repo.MarkRetry(ctx, e.ID, err.Error(), backoff); err != nil {
					slog.Warn("outbox: mark retry failed", "id", e.ID, "error", err)
					return ran, false
				}
				w.block(&blocked, e, eff.Paths, err.Error())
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

// block holds the paths of a row that has just failed.
func (w *Worker) block(h *holds, e *Entry, paths []string, lastError string) {
	if w.Blocker != nil {
		if blocker := w.Blocker(e.Kind, e.Payload, lastError); blocker != "" {
			h.addPassable(paths, blocker)
			return
		}
	}
	h.add(paths)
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

// holds collects the paths later rows have to stay away from.
type holds struct {
	all      unmarkedRows // only its path sets are used
	passable []passableHold
}

// passableHold is a hold that rows on the file except do not have to respect.
type passableHold struct {
	except string
	paths  unmarkedRows
}

func (h *holds) add(paths []string) { h.all.add(uuid.Nil, paths) }

func (h *holds) addPassable(paths []string, except string) {
	p := passableHold{except: pathKey(except)}
	p.paths.add(uuid.Nil, paths)
	h.passable = append(h.passable, p)
}

func (h *holds) overlaps(paths []string) bool {
	if h.all.overlaps(paths) {
		return true
	}
	for _, p := range h.passable {
		rest := slices.DeleteFunc(slices.Clone(paths), func(s string) bool { return pathKey(s) == p.except })
		if p.paths.overlaps(rest) {
			return true
		}
	}
	return false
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
