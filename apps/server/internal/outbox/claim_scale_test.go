package outbox_test

import (
	"context"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"privasync/server/internal/db"
	"privasync/server/internal/outbox"
)

// isolatedOutbox returns a pool whose outbox is a private copy of the migrated
// table (columns, defaults and indexes) with autovacuum off, so the statistics
// are exactly what the test makes them.
func isolatedOutbox(t *testing.T) *pgxpool.Pool {
	t.Helper()
	url := os.Getenv("TEST_DATABASE_URL")
	if url == "" {
		t.Skip("TEST_DATABASE_URL not set")
	}
	ctx := context.Background()
	admin, err := pgxpool.New(ctx, url)
	if err != nil {
		t.Skipf("test DB unavailable: %v", err)
	}
	t.Cleanup(admin.Close)
	if err := db.Migrate(admin); err != nil {
		t.Fatalf("migrate: %v", err)
	}
	schema := "outbox_test_" + strings.ReplaceAll(uuid.NewString(), "-", "")
	for _, q := range []string{
		`CREATE SCHEMA ` + schema,
		`CREATE TABLE ` + schema + `.outbox (LIKE public.outbox INCLUDING ALL)`,
		`ALTER TABLE ` + schema + `.outbox SET (autovacuum_enabled = false)`,
	} {
		if _, err := admin.Exec(ctx, q); err != nil {
			t.Fatalf("%s: %v", q, err)
		}
	}
	t.Cleanup(func() { _, _ = admin.Exec(context.Background(), `DROP SCHEMA `+schema+` CASCADE`) })
	cfg, err := pgxpool.ParseConfig(url)
	if err != nil {
		t.Fatalf("config: %v", err)
	}
	cfg.ConnConfig.RuntimeParams["search_path"] = schema + ",public"
	pool, err := pgxpool.NewWithConfig(ctx, cfg)
	if err != nil {
		t.Fatalf("pool: %v", err)
	}
	t.Cleanup(pool.Close)
	return pool
}

// The statistics can say that no row is pending while many are: ANALYZE ran on
// an empty queue. A claim must not get slower than linear then.
func TestClaimBatch_FastWithStaleStatistics(t *testing.T) {
	pool := isolatedOutbox(t)
	ctx := context.Background()
	exec := func(q string) {
		t.Helper()
		if _, err := pool.Exec(ctx, q); err != nil {
			t.Fatalf("%s: %v", q, err)
		}
	}
	exec(`INSERT INTO outbox (group_id, seq, kind, payload, done_at)
	      SELECT gen_random_uuid(), 1, 'sse_typed_publish', '{}', NOW()
	      FROM generate_series(1, 200000)`)
	exec(`ANALYZE outbox`)
	// 60,000 pending rows in groups of four, as a folder delete queues them.
	exec(`INSERT INTO outbox (group_id, seq, kind, payload)
	      SELECT md5((i / 4)::text)::uuid, i % 4 + 1, 'sse_typed_publish', '{}'
	      FROM generate_series(0, 59999) i ORDER BY i`)

	repo := outbox.NewRepository(pool)
	// A held row in the first group keeps that group out.
	var held uuid.UUID
	if err := pool.QueryRow(ctx, `SELECT id FROM outbox WHERE group_id = md5('0')::uuid AND seq = 1`).Scan(&held); err != nil {
		t.Fatalf("held: %v", err)
	}
	claimCtx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	// Repeated, so that the cached statement plan is used as well.
	for i := range 8 {
		start := time.Now()
		batch, err := repo.ClaimBatch(claimCtx, 500, held)
		if err != nil {
			t.Fatalf("claim %d: %v after %s", i, err, time.Since(start))
		}
		t.Logf("claim %d: %s", i, time.Since(start))
		if len(batch) != 500 || batch[0].Seq != 1 || batch[3].Seq != 4 || batch[0].GroupID == batch[4].GroupID {
			t.Fatalf("claim %d: unexpected batch of %d", i, len(batch))
		}
	}
}
