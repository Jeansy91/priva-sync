package sync_test

import (
	"context"
	"encoding/json"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/jackc/pgx/v5/stdlib"
	"github.com/pressly/goose/v3"

	"privasync/server/internal/db"
	"privasync/server/internal/outbox"
	syncpkg "privasync/server/internal/sync"
)

// poolBeforeOutboxOrder creates a database of its own at the schema version
// before migration 046 and drops it afterwards.
func poolBeforeOutboxOrder(t *testing.T) *pgxpool.Pool {
	t.Helper()
	admin := getPool(t)
	ctx := context.Background()
	name := "privasync_upgrade_" + strings.ReplaceAll(uuid.NewString(), "-", "")[:12]
	if _, err := admin.Exec(ctx, `CREATE DATABASE `+name); err != nil {
		t.Skipf("cannot create a database: %v", err)
	}
	t.Cleanup(func() {
		if _, err := admin.Exec(ctx, `DROP DATABASE `+name+` WITH (FORCE)`); err != nil {
			t.Errorf("drop database: %v", err)
		}
	})
	cfg, err := pgxpool.ParseConfig(os.Getenv("TEST_DATABASE_URL"))
	if err != nil {
		t.Fatal(err)
	}
	cfg.ConnConfig.Database = name
	cfg.MaxConns = 4
	p, err := pgxpool.NewWithConfig(ctx, cfg)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(p.Close)

	sqlDB := stdlib.OpenDBFromPool(p)
	defer sqlDB.Close()
	// db.Migrate sets its embedded files again on every call.
	goose.SetBaseFS(nil)
	if err := goose.SetDialect("postgres"); err != nil {
		t.Fatal(err)
	}
	if err := goose.UpTo(sqlDB, "../db/migrations", 45); err != nil {
		t.Fatalf("migrate to 45: %v", err)
	}
	// The repositories that set up the test data read sync_roots.kind. It is
	// dropped again before the upgrade, which adds it for real.
	if _, err := p.Exec(ctx, `ALTER TABLE sync_roots ADD COLUMN kind TEXT NOT NULL DEFAULT 'folder'`); err != nil {
		t.Fatalf("add kind: %v", err)
	}
	return p
}

// The entries an installation has left stuck get their enqueue order from
// migration 046, and the worker then resolves them.
func TestOutboxOrderMigration_ResolvesStuckEntries(t *testing.T) {
	p := poolBeforeOutboxOrder(t)
	r := newRigOn(t, p)
	u := r.makeUser(t)
	f := fixture{rig: r, u: u, root: r.makeRoot(t, u.ID)}
	ctx := context.Background()

	// The worker of this version needs the new column, so the setup runs the
	// handlers by hand.
	handlers := syncpkg.BuildHandlers(f.stor, f.hub, nil, f.users, f.files, f.outRep, "http://test")
	drainOld := func(t *testing.T) {
		t.Helper()
		for {
			var id uuid.UUID
			var kind outbox.Kind
			var raw json.RawMessage
			err := p.QueryRow(ctx, `SELECT id, kind, payload FROM outbox WHERE done_at IS NULL
				ORDER BY created_at, seq LIMIT 1`).Scan(&id, &kind, &raw)
			if err != nil {
				break
			}
			if err := handlers[kind](ctx, raw); err != nil {
				t.Fatalf("%s: %v", kind, err)
			}
			if err := f.outRep.MarkDone(ctx, id); err != nil {
				t.Fatal(err)
			}
		}
	}
	everydayOps(t, f, drainOld, func() {})
	leaveStuck(t, f, "created_at, seq")

	if _, err := p.Exec(ctx, `ALTER TABLE sync_roots DROP COLUMN kind`); err != nil {
		t.Fatalf("drop kind: %v", err)
	}
	if err := db.Migrate(p); err != nil {
		t.Fatalf("migrate: %v", err)
	}

	rows, err := p.Query(ctx, `SELECT payload->>'from' FROM outbox
		WHERE done_at IS NULL AND kind = 'storage_rename' ORDER BY ord`)
	if err != nil {
		t.Fatal(err)
	}
	var order []string
	for rows.Next() {
		var from string
		if err := rows.Scan(&from); err != nil {
			t.Fatal(err)
		}
		order = append(order, from)
	}
	rows.Close()
	if want := []string{"/um", "/um-neu/d0.txt", "/um-neu/d3.txt"}; !slices.Equal(order, want) {
		t.Fatalf("order after the migration = %v, want %v", order, want)
	}

	// What is enqueued from now on comes after the backlog.
	f.put(t, "/later.txt", "later")
	if n := f.count(t, `SELECT count(*) FROM outbox WHERE done_at IS NULL AND (ord IS NULL OR ord <= (
		SELECT max(ord) FROM outbox WHERE done_at IS NULL AND attempts > 0))
		AND payload->>'to' = '/later.txt'`); n != 0 {
		t.Fatal("a new entry sorts before the backlog")
	}
	wantHealed(t, f)
}
