package outbox

import (
	"context"
	"time"

	"github.com/jackc/pgx/v5/pgtype"
)

// PurgePace sets how gently PurgeDone walks the table.
type PurgePace struct {
	Pages   int           // table pages per statement
	Pause   time.Duration // after a statement that deleted rows
	MaxRows int           // rows one run deletes at most; 0 for no limit
}

// DefaultPurgePace deletes at most a few hundred kilobytes of rows a second and
// spreads a backlog of millions over several days: it must not flood the
// write-ahead log.
var DefaultPurgePace = PurgePace{Pages: 64, Pause: 500 * time.Millisecond, MaxRows: 200_000}

// PurgeDone deletes the rows that were marked done more than retention ago and
// returns how many. Nothing reads them any more.
//
// It walks the table by page ranges (ADR-0108), which needs no index on done_at.
// Every step commits on its own. A run that reached pace.MaxRows, was cancelled
// or failed leaves the rest to the next one, which starts over and passes the
// emptied pages quickly.
func (r *Repository) PurgeDone(ctx context.Context, retention time.Duration, pace PurgePace) (int, error) {
	var pages int64
	if err := r.pool.QueryRow(ctx,
		`SELECT pg_relation_size('outbox') / current_setting('block_size')::int`).Scan(&pages); err != nil {
		return 0, err
	}
	cutoff := time.Now().Add(-retention)
	deleted := 0
	for from := int64(0); from < pages; from += int64(pace.Pages) {
		var limit *int // NULL: no limit
		if pace.MaxRows > 0 {
			left := pace.MaxRows - deleted
			if left <= 0 {
				break
			}
			limit = &left
		}
		tag, err := r.pool.Exec(ctx, `
			DELETE FROM outbox WHERE ctid = ANY(ARRAY(
			    SELECT ctid FROM outbox
			    WHERE ctid >= $1 AND ctid < $2 AND done_at < $3
			    LIMIT $4))`,
			pageStart(from), pageStart(from+int64(pace.Pages)), cutoff, limit)
		if err != nil {
			return deleted, err
		}
		if tag.RowsAffected() == 0 {
			continue
		}
		deleted += int(tag.RowsAffected())
		select {
		case <-ctx.Done():
			return deleted, ctx.Err()
		case <-time.After(pace.Pause):
		}
	}
	return deleted, nil
}

func pageStart(page int64) pgtype.TID {
	return pgtype.TID{BlockNumber: uint32(page), Valid: true}
}
