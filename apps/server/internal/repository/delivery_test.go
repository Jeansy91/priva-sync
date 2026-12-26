package repository_test

import (
	"context"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/repository"
)

func TestDeliverable_PendingStorageRows(t *testing.T) {
	ctx := context.Background()
	pool := getPool(t)
	files := repository.NewFileRepository(pool)
	root := uuid.New()
	t.Cleanup(func() {
		_, _ = pool.Exec(context.Background(), `DELETE FROM outbox WHERE payload->>'root_id' = $1`, root.String())
	})

	cases := []struct {
		kind, from, to, path string
		want                 bool
	}{
		{"storage_rename", "/x", "/d/f", "/d/f", false},
		{"storage_rename", "/d/f", "/x", "/d/f", false},
		{"storage_rename", "/x", "/d", "/d/f", false}, // ancestor
		{"storage_rename", "/x", "/d/f/g", "/d", false},
		{"storage_rename", "/x", "/D/F", "/d/f", false},
		{"storage_rename", "/x", "/d", "/d2/f", true}, // a name prefix is no ancestor
		{"storage_rename", "/x", "/d/f2", "/d/f", true},
		{"storage_rename", "/x", "/y", "/", false}, // the root holds everything
		{"storage_trash", "/d", ".trash/d/t/d", "/d/f", false},
		{"storage_untrash", ".trash/d/t/d", "/d", "/d/f", false},
		{"storage_copy", "/x", "/d/f", "/d/f", false},
		{"storage_copy", "/d/f", "/x", "/d/f", true}, // a copy only reads its source
		{"storage_prune", "/d", "", "/d/f", true},
		{"sse_typed_publish", "/d/f", "/d/f", "/d/f", true},
	}
	for _, c := range cases {
		var id uuid.UUID
		if err := pool.QueryRow(ctx, `
			INSERT INTO outbox (group_id, seq, kind, payload, next_attempt_at)
			VALUES (gen_random_uuid(), 1, $1, jsonb_build_object('root_id', $2::text, 'from', $3::text, 'to', $4::text), $5)
			RETURNING id`, c.kind, root.String(), c.from, c.to, time.Now().Add(time.Hour),
		).Scan(&id); err != nil {
			t.Fatal(err)
		}
		check := func(state string, want bool) {
			got, err := files.Deliverable(ctx, root, c.path, nil)
			if err != nil || got != want {
				t.Errorf("%s %s %q -> %q, %q: got %v %v, want %v", state, c.kind, c.from, c.to, c.path, got, err, want)
			}
		}
		check("pending", c.want)
		if _, err := pool.Exec(ctx, `UPDATE outbox SET done_at = NOW() WHERE id = $1`, id); err != nil {
			t.Fatal(err)
		}
		check("done", true)
	}
}
