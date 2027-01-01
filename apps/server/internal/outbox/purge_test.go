package outbox_test

import (
	"context"
	"errors"
	"testing"
	"time"

	"privasync/server/internal/outbox"
)

func TestPurgeDone(t *testing.T) {
	pool := isolatedOutbox(t)
	ctx := context.Background()
	seed := func() {
		t.Helper()
		if _, err := pool.Exec(ctx, `
			INSERT INTO outbox (group_id, seq, kind, payload, done_at)
			SELECT gen_random_uuid(), 1, 'sse_typed_publish', '{}',
			       CASE i % 3 WHEN 0 THEN NOW() - INTERVAL '8 days' WHEN 1 THEN NOW() - INTERVAL '6 days' END
			FROM generate_series(0, 2999) i`); err != nil {
			t.Fatalf("seed: %v", err)
		}
	}
	count := func(where string) (n int) {
		t.Helper()
		if err := pool.QueryRow(ctx, `SELECT COUNT(*) FROM outbox WHERE `+where).Scan(&n); err != nil {
			t.Fatalf("count: %v", err)
		}
		return n
	}
	seed()
	repo := outbox.NewRepository(pool)

	// A cancel in the pause keeps what is already deleted and stops.
	cancelled, cancel := context.WithTimeout(ctx, 200*time.Millisecond)
	defer cancel()
	n, err := repo.PurgeDone(cancelled, 7*24*time.Hour, outbox.PurgePace{Pages: 1, Pause: time.Hour})
	if !errors.Is(err, context.DeadlineExceeded) || n == 0 || n >= 1000 {
		t.Fatalf("cancelled run: deleted %d, err %v", n, err)
	}

	// A run stops at its limit, and the next one goes on from there.
	capped, err := repo.PurgeDone(ctx, 7*24*time.Hour, outbox.PurgePace{Pages: 4, MaxRows: 300})
	if err != nil || capped != 300 {
		t.Fatalf("capped run: deleted %d, err %v", capped, err)
	}
	if left := count(`done_at < NOW() - INTERVAL '7 days'`); left != 1000-n-capped {
		t.Errorf("%d old rows left after the capped run, want %d", left, 1000-n-capped)
	}

	rest, err := repo.PurgeDone(ctx, 7*24*time.Hour, outbox.PurgePace{Pages: 4})
	if err != nil {
		t.Fatalf("purge: %v", err)
	}
	if n+capped+rest != 1000 {
		t.Errorf("deleted %d, want 1000", n+capped+rest)
	}
	if old, recent, open := count(`done_at < NOW() - INTERVAL '7 days'`), count(`done_at IS NOT NULL`), count(`done_at IS NULL`); old != 0 || recent != 1000 || open != 1000 {
		t.Errorf("left: old %d, done %d, open %d", old, recent, open)
	}
}
