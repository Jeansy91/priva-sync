package db_test

import (
	"bufio"
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"privasync/server/internal/config"
	"privasync/server/internal/db"
)

func loadDotenv() {
	dir, _ := os.Getwd()
	for i := 0; i < 6; i++ {
		path := filepath.Join(dir, ".env")
		if f, err := os.Open(path); err == nil {
			scanner := bufio.NewScanner(f)
			for scanner.Scan() {
				line := strings.TrimSpace(scanner.Text())
				if line == "" || strings.HasPrefix(line, "#") {
					continue
				}
				eq := strings.IndexByte(line, '=')
				if eq < 1 {
					continue
				}
				k := strings.TrimSpace(line[:eq])
				v := strings.Trim(strings.TrimSpace(line[eq+1:]), `"'`)
				if os.Getenv(k) == "" {
					os.Setenv(k, os.ExpandEnv(v))
				}
			}
			f.Close()
			return
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return
		}
		dir = parent
	}
}

func testDatabaseURL(t *testing.T) string {
	t.Helper()
	loadDotenv()
	url := os.Getenv("TEST_DATABASE_URL")
	if url == "" {
		t.Skip("TEST_DATABASE_URL not set")
	}
	return url
}

func TestNewPool_ConnectsAndPings(t *testing.T) {
	url := testDatabaseURL(t)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()

	pool, err := db.NewPool(ctx, config.DatabaseConfig{URL: url, MaxConns: 4, MinConns: 1})
	if err != nil {
		t.Fatalf("NewPool: %v", err)
	}
	defer pool.Close()

	if err := pool.Ping(ctx); err != nil {
		t.Fatalf("Ping: %v", err)
	}
}

func TestNewPool_InvalidURLRejected(t *testing.T) {
	ctx := context.Background()
	if _, err := db.NewPool(ctx, config.DatabaseConfig{URL: "not-a-valid-url"}); err == nil {
		t.Fatal("NewPool: want error for invalid URL")
	}
}

func TestNewPool_UnreachableHostFailsOnPing(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	_, err := db.NewPool(ctx, config.DatabaseConfig{
		URL:      "postgres://user:pass@127.0.0.1:1/nonexistent",
		MaxConns: 1,
		MinConns: 1,
	})
	if err == nil {
		t.Fatal("NewPool: want error for unreachable host")
	}
}

func TestMigrate_IsIdempotent(t *testing.T) {
	url := testDatabaseURL(t)
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()

	pool, err := db.NewPool(ctx, config.DatabaseConfig{URL: url, MaxConns: 4, MinConns: 1})
	if err != nil {
		t.Fatalf("NewPool: %v", err)
	}
	defer pool.Close()

	if err := db.Migrate(pool); err != nil {
		t.Fatalf("Migrate (first run): %v", err)
	}
	// Running again against an already-migrated DB must be a no-op, not an error.
	if err := db.Migrate(pool); err != nil {
		t.Fatalf("Migrate (second run): %v", err)
	}
}

// Fix #34: the case-insensitive username index must refuse to be built over
// data that already has case-only duplicates, and say which names clash. The
// whole check runs inside one transaction that is rolled back.
func TestMigration044_ExplainsCaseInsensitiveUsernameClashes(t *testing.T) {
	url := testDatabaseURL(t)
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	pool, err := db.NewPool(ctx, config.DatabaseConfig{URL: url, MaxConns: 2, MinConns: 1})
	if err != nil {
		t.Fatalf("NewPool: %v", err)
	}
	defer pool.Close()
	if err := db.Migrate(pool); err != nil {
		t.Fatalf("Migrate: %v", err)
	}

	raw, err := os.ReadFile("migrations/044_users_username_lower_unique.sql")
	if err != nil {
		t.Fatalf("read migration: %v", err)
	}
	src := string(raw)
	begin := strings.Index(src, "-- +goose StatementBegin")
	end := strings.Index(src, "-- +goose StatementEnd")
	if begin < 0 || end < begin {
		t.Fatal("migration 044 lost its pre-check block")
	}
	check := src[begin+len("-- +goose StatementBegin") : end]

	tx, err := pool.Begin(ctx)
	if err != nil {
		t.Fatalf("begin: %v", err)
	}
	defer func() { _ = tx.Rollback(ctx) }()

	// Let the two spellings coexist, as they could before the index existed.
	if _, err := tx.Exec(ctx, `DROP INDEX idx_users_username_lower`); err != nil {
		t.Fatalf("drop index: %v", err)
	}
	for _, name := range []string{"ClashCase", "clashcase"} {
		if _, err := tx.Exec(ctx,
			`INSERT INTO users (username, email, password_hash) VALUES ($1, $1 || '@t.local', 'x')`, name); err != nil {
			t.Fatalf("insert %s: %v", name, err)
		}
	}

	_, err = tx.Exec(ctx, check)
	if err == nil {
		t.Fatal("pre-check passed over case-only duplicate usernames")
	}
	for _, want := range []string{"migration 044", "ClashCase", "clashcase"} {
		if !strings.Contains(err.Error(), want) {
			t.Errorf("error %q does not mention %q", err.Error(), want)
		}
	}
}
