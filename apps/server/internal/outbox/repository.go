package outbox

import (
	"context"
	"encoding/json"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"
)

// Repository persists Entry rows. Insert takes a pgx.Tx so a SyncCoordinator
// can enqueue inside its domain TX — guaranteeing the side-effect is recorded
// iff the domain row commits. Worker methods use the pool.
type Repository struct {
	pool *pgxpool.Pool
}

func NewRepository(pool *pgxpool.Pool) *Repository {
	return &Repository{pool: pool}
}

// Insert writes one entry inside the caller's transaction. The kind is taken
// from the payload itself (p.Kind()) so a producer can never file a row under a
// kind that disagrees with the payload it carries — the binding is single-
// sourced on both the producing and the consuming side.
func (r *Repository) Insert(ctx context.Context, tx pgx.Tx, groupID uuid.UUID, seq int, p Payload) error {
	return r.InsertAt(ctx, tx, groupID, seq, p, time.Now())
}

// InsertAt is Insert with an explicit earliest run time: ClaimNext skips the
// row until runAt has passed. Used for entries that are deliberately held back,
// such as the daily conflict digest.
func (r *Repository) InsertAt(ctx context.Context, tx pgx.Tx, groupID uuid.UUID, seq int, p Payload, runAt time.Time) error {
	raw, err := json.Marshal(p)
	if err != nil {
		return err
	}
	_, err = tx.Exec(ctx,
		`INSERT INTO outbox (group_id, seq, kind, payload, next_attempt_at)
		 VALUES ($1, $2, $3, $4, $5)`,
		groupID, seq, p.Kind(), raw, runAt,
	)
	return err
}

// InsertGroups inserts many groups at once, each numbered from 1, in one COPY.
// The rows are enqueued in the order given.
func (r *Repository) InsertGroups(ctx context.Context, tx pgx.Tx, groups [][]Payload) error {
	now := time.Now()
	var rows [][]any
	for _, g := range groups {
		groupID := uuid.New()
		for i, p := range g {
			raw, err := json.Marshal(p)
			if err != nil {
				return err
			}
			rows = append(rows, []any{groupID, i + 1, string(p.Kind()), raw, now})
		}
	}
	_, err := tx.CopyFrom(ctx, pgx.Identifier{"outbox"},
		[]string{"group_id", "seq", "kind", "payload", "next_attempt_at"}, pgx.CopyFromRows(rows))
	return err
}

// ClaimBatch returns up to limit due rows in execution order: the order in
// which they were enqueued (ord). The rows named in held are left out, together
// with the rest of their groups.
//
// A row is left out while the head of its group (the lowest pending seq) has
// failed before or is scheduled later than the row itself, so a blocked group
// never fills the batch. Each returned row also names its nearest pending
// predecessor; the caller must run it only after that one succeeded, which is
// what keeps the order within a group strict.
//
// The read takes no row lock and writes nothing (a lock would cost one commit
// per claim). What keeps an entry from running twice is that exactly one Worker
// goroutine drains sequentially, in exactly one server process (ADR-0039).
func (r *Repository) ClaimBatch(ctx context.Context, limit int, held ...uuid.UUID) ([]Entry, error) {
	if held == nil {
		held = []uuid.UUID{}
	}
	// No condition here is "done_at IS NULL": the planner could serve it with
	// any partial index, and picks a wrong one when the statistics say nothing
	// is pending. The CASE expressions match only the indexes made for them
	// (ADR-0108). The held rows are reduced once to the first seq per group.
	rows, err := r.pool.Query(ctx, `
		SELECT o.id, o.group_id, o.seq, o.kind, o.payload, o.attempts,
		       o.next_attempt_at, o.last_error, o.done_at, o.created_at, prev.seq
		FROM outbox o
		LEFT JOIN LATERAL (
		    SELECT p.attempts, p.next_attempt_at FROM outbox p
		    WHERE (CASE WHEN p.done_at IS NULL THEN p.group_id END) = o.group_id AND p.seq < o.seq
		    ORDER BY p.seq ASC LIMIT 1
		) head ON TRUE
		LEFT JOIN LATERAL (
		    SELECT p.seq FROM outbox p
		    WHERE (CASE WHEN p.done_at IS NULL THEN p.group_id END) = o.group_id AND p.seq < o.seq
		    ORDER BY p.seq DESC LIMIT 1
		) prev ON TRUE
		WHERE (CASE WHEN o.done_at IS NULL THEN o.ord END) IS NOT NULL
		  AND o.next_attempt_at <= NOW()
		  AND (head.attempts IS NULL
		       OR (head.attempts = 0 AND head.next_attempt_at <= o.next_attempt_at))
		  AND COALESCE(o.seq < ((
		      SELECT jsonb_object_agg(h.group_id, h.seq) FROM (
		          SELECT group_id, MIN(seq) AS seq FROM outbox WHERE id = ANY($2) GROUP BY group_id
		      ) h) ->> o.group_id::text)::int, TRUE)
		ORDER BY (CASE WHEN o.done_at IS NULL THEN o.ord END) ASC, o.seq ASC
		LIMIT $1
	`, limit, held)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var out []Entry
	for rows.Next() {
		var e Entry
		if err := rows.Scan(&e.ID, &e.GroupID, &e.Seq, &e.Kind, &e.Payload,
			&e.Attempts, &e.NextAttemptAt, &e.LastError, &e.DoneAt, &e.CreatedAt, &e.prevPending); err != nil {
			return nil, err
		}
		out = append(out, e)
	}
	return out, rows.Err()
}

// PendingStorage lists the pending storage rows in enqueue order, with only ID,
// Kind, Payload, Attempts and LastError set. With onlyAffected the list is
// limited to the sync roots that have a failed row: only there a row can have
// to wait, as paths never overlap across roots.
func (r *Repository) PendingStorage(ctx context.Context, onlyAffected bool) ([]Entry, error) {
	query := `
		SELECT id, kind, payload, attempts, last_error FROM outbox
		WHERE done_at IS NULL AND starts_with(kind, 'storage_')`
	if onlyAffected {
		query += `
		  AND COALESCE(payload->>'root_id', '') = ANY(ARRAY(
		      SELECT DISTINCT COALESCE(payload->>'root_id', '') FROM outbox
		      WHERE done_at IS NULL AND attempts > 0 AND starts_with(kind, 'storage_')))`
	}
	rows, err := r.pool.Query(ctx, query+`
		ORDER BY ord ASC`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var out []Entry
	for rows.Next() {
		var e Entry
		if err := rows.Scan(&e.ID, &e.Kind, &e.Payload, &e.Attempts, &e.LastError); err != nil {
			return nil, err
		}
		out = append(out, e)
	}
	return out, rows.Err()
}

// ClaimNext returns the next runnable entry, or ErrNotFound.
func (r *Repository) ClaimNext(ctx context.Context) (*Entry, error) {
	batch, err := r.ClaimBatch(ctx, 1)
	if err != nil {
		return nil, err
	}
	if len(batch) == 0 {
		return nil, ErrNotFound
	}
	return &batch[0], nil
}

// ConflictMail is one not-yet-delivered sync_conflict mail row, reduced to the
// fields the digest needs.
type ConflictMail struct {
	ID       uuid.UUID
	FilePath string
}

// PendingConflictMails returns every not-yet-done mail_sync_conflict row for
// the given user, oldest first. The mail handler folds them into one digest so
// a burst of conflicts (e.g. a multi-file sync) yields a single mail instead of
// one per file. Matches on the row kind + payload `user_id` so it never touches
// another user's or another kind's rows.
func (r *Repository) PendingConflictMails(ctx context.Context, userID uuid.UUID) ([]ConflictMail, error) {
	rows, err := r.pool.Query(ctx, `
		SELECT id, COALESCE(payload->>'file_path', '')
		FROM outbox
		WHERE kind = 'mail_sync_conflict'
		  AND done_at IS NULL
		  AND payload->>'user_id' = $1
		ORDER BY created_at ASC, id ASC
	`, userID.String())
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	var out []ConflictMail
	for rows.Next() {
		var m ConflictMail
		if err := rows.Scan(&m.ID, &m.FilePath); err != nil {
			return nil, err
		}
		out = append(out, m)
	}
	return out, rows.Err()
}

// MarkManyDone marks a set of outbox rows done in one statement and thus one
// commit. Used by the worker for the rows of a batch, and by the conflict-mail
// handler to retire the whole folded burst once the single digest mail has been
// sent.
func (r *Repository) MarkManyDone(ctx context.Context, ids []uuid.UUID) error {
	if len(ids) == 0 {
		return nil
	}
	_, err := r.pool.Exec(ctx, `UPDATE outbox SET done_at = NOW() WHERE id = ANY($1)`, ids)
	return err
}

// MarkDone sets done_at = NOW().
func (r *Repository) MarkDone(ctx context.Context, id uuid.UUID) error {
	_, err := r.pool.Exec(ctx, `UPDATE outbox SET done_at = NOW() WHERE id = $1`, id)
	return err
}

// MarkRetry records the failure, bumps attempts, and pushes the next attempt
// out by backoff.
func (r *Repository) MarkRetry(ctx context.Context, id uuid.UUID, errMsg string, backoff time.Duration) error {
	_, err := r.pool.Exec(ctx, `
		UPDATE outbox SET
			attempts        = attempts + 1,
			last_error      = $2,
			next_attempt_at = NOW() + $3::interval
		WHERE id = $1
	`, id, errMsg, backoff.String())
	return err
}
