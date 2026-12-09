package main

import (
	"context"
	"os"
	"strings"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"

	"privasync/server/internal/config"
	"privasync/server/internal/db"
)

func noEnv(string) string { return "" }

// Fix #43: the password never comes from a command-line argument.
func TestRun_PasswordFlagIsRefused(t *testing.T) {
	err := run([]string{"-username", "admin", "-password", "hunter2hunter2"}, strings.NewReader(""), noEnv)
	if err == nil || !strings.Contains(err.Error(), "-password flag was removed") {
		t.Fatalf("err = %v, want the flag refused with an explanation", err)
	}
}

func TestReadPassword_EnvironmentThenStdin(t *testing.T) {
	env := func(k string) string {
		if k == passwordEnv {
			return "from-the-environment-1"
		}
		return ""
	}
	if got, err := readPassword(strings.NewReader("ignored-password-xyz\n"), env); err != nil || got != "from-the-environment-1" {
		t.Fatalf("env: got %q, %v", got, err)
	}
	if got, err := readPassword(strings.NewReader("from-stdin-password-1\r\nsecond line\n"), noEnv); err != nil || got != "from-stdin-password-1" {
		t.Fatalf("stdin: got %q, %v", got, err)
	}
	if got, err := readPassword(strings.NewReader("no-trailing-newline-1"), noEnv); err != nil || got != "no-trailing-newline-1" {
		t.Fatalf("stdin without newline: got %q, %v", got, err)
	}
}

func TestReadPassword_EnforcesPolicy(t *testing.T) {
	for name, in := range map[string]string{
		"empty":    "",
		"short":    "tooshort\n",
		"too long": strings.Repeat("x", maxPasswordLen+1) + "\n",
	} {
		if _, err := readPassword(strings.NewReader(in), noEnv); err == nil {
			t.Errorf("%s: password accepted", name)
		}
	}
}

func testPool(t *testing.T) *pgxpool.Pool {
	t.Helper()
	url := os.Getenv("TEST_DATABASE_URL")
	if url == "" {
		t.Skip("TEST_DATABASE_URL not set")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Second)
	defer cancel()
	pool, err := db.NewPool(ctx, config.DatabaseConfig{URL: url, MaxConns: 2, MinConns: 1})
	if err != nil {
		t.Skipf("test DB unavailable: %v", err)
	}
	if err := db.Migrate(pool); err != nil {
		t.Fatalf("migrate: %v", err)
	}
	t.Cleanup(pool.Close)
	return pool
}

// Overwriting an existing account ends every session it had: refresh tokens
// and app passwords are gone and the token generation moved on, so access
// tokens issued before the overwrite are rejected.
func TestUpsertAdmin_OverwriteRevokesSessions(t *testing.T) {
	pool := testPool(t)
	ctx := context.Background()
	name := "mk_" + strings.ReplaceAll(time.Now().Format("150405.000000"), ".", "")

	id, replaced, err := upsertAdmin(ctx, pool, name, name+"@t.local", "hash-1")
	if err != nil || replaced {
		t.Fatalf("create: id=%v replaced=%v err=%v", id, replaced, err)
	}
	t.Cleanup(func() { _, _ = pool.Exec(context.Background(), `DELETE FROM users WHERE id = $1`, id) })

	if _, err := pool.Exec(ctx,
		`INSERT INTO refresh_tokens (user_id, token_hash, expires_at) VALUES ($1, 'h', NOW() + interval '1 day')`, id); err != nil {
		t.Fatalf("seed refresh token: %v", err)
	}
	if _, err := pool.Exec(ctx,
		`INSERT INTO app_passwords (user_id, name, secret_hash) VALUES ($1, 'dav', 'x')`, id); err != nil {
		t.Fatalf("seed app password: %v", err)
	}
	var before int64
	if err := pool.QueryRow(ctx, `SELECT token_version FROM users WHERE id = $1`, id).Scan(&before); err != nil {
		t.Fatalf("read token_version: %v", err)
	}

	// Same name in another spelling: still the same account.
	id2, replaced, err := upsertAdmin(ctx, pool, strings.ToUpper(name), name+"@t.local", "hash-2")
	if err != nil || !replaced || id2 != id {
		t.Fatalf("overwrite: id=%v (want %v) replaced=%v err=%v", id2, id, replaced, err)
	}

	var tokens, apps int
	var after int64
	var hash string
	if err := pool.QueryRow(ctx, `SELECT count(*) FROM refresh_tokens WHERE user_id = $1`, id).Scan(&tokens); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `SELECT count(*) FROM app_passwords WHERE user_id = $1`, id).Scan(&apps); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `SELECT token_version, password_hash FROM users WHERE id = $1`, id).Scan(&after, &hash); err != nil {
		t.Fatal(err)
	}
	if tokens != 0 || apps != 0 {
		t.Errorf("sessions left after overwrite: refresh tokens=%d app passwords=%d, want 0/0", tokens, apps)
	}
	if after != before+1 {
		t.Errorf("token_version = %d, want %d", after, before+1)
	}
	if hash != "hash-2" {
		t.Errorf("password hash not replaced: %q", hash)
	}
}
