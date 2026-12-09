// cmd/mkadmin creates (or replaces) an admin user in the database.
//
// Usage:
//
//	DATABASE_URL=postgres://… MKADMIN_PASSWORD='secret' mkadmin -username admin -email admin@example.com
//	DATABASE_URL=postgres://… mkadmin -username admin -email admin@example.com < password-file
//
// The password is read from the MKADMIN_PASSWORD environment variable or, when
// that is unset, from the first line of standard input. It is deliberately not
// a command-line flag: arguments are visible to every local user in the process
// list and end up in shell history.
//
// Runs migrations first.  If the username already exists (compared without
// regard to letter case), the password hash and role are updated (idempotent)
// and every session of that account is ended: refresh tokens and WebDAV app
// passwords are revoked and the token generation is advanced, so access tokens
// issued before the overwrite stop working at once.
package main

import (
	"bufio"
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"log/slog"
	"os"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"privasync/server/internal/auth"
	"privasync/server/internal/config"
	"privasync/server/internal/db"
)

const (
	passwordEnv    = "MKADMIN_PASSWORD" //#nosec G101 -- name of an environment variable, not a credential
	minPasswordLen = 12
	maxPasswordLen = 1024
)

func main() {
	slog.SetDefault(slog.New(slog.NewTextHandler(os.Stderr, &slog.HandlerOptions{Level: slog.LevelInfo})))
	if err := run(os.Args[1:], os.Stdin, os.Getenv); err != nil {
		slog.Error("mkadmin failed", "error", err)
		os.Exit(1)
	}
}

func run(args []string, stdin io.Reader, getenv func(string) string) error {
	fs := flag.NewFlagSet("mkadmin", flag.ContinueOnError)
	username := fs.String("username", "admin", "Admin username")
	email := fs.String("email", "admin@example.com", "Admin email")
	removed := fs.String("password", "", "removed: use "+passwordEnv+" or stdin")
	dbURL := fs.String("db", "", "PostgreSQL connection URL (overrides DATABASE_URL env var)")
	if err := fs.Parse(args); err != nil {
		return err
	}

	if *removed != "" {
		return fmt.Errorf("the -password flag was removed (command-line arguments are readable by other local users); set %s or pipe the password on stdin", passwordEnv)
	}
	password, err := readPassword(stdin, getenv)
	if err != nil {
		return err
	}

	if *dbURL == "" {
		*dbURL = getenv("DATABASE_URL")
	}
	if *dbURL == "" {
		return fmt.Errorf("database URL required: set DATABASE_URL or use -db flag")
	}

	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()

	pool, err := db.NewPool(ctx, config.DatabaseConfig{URL: *dbURL, MaxConns: 2, MinConns: 1})
	if err != nil {
		return fmt.Errorf("connecting to database: %w", err)
	}
	defer pool.Close()

	if err := db.Migrate(pool); err != nil {
		return fmt.Errorf("running migrations: %w", err)
	}

	hash, err := auth.HashPassword(password)
	if err != nil {
		return fmt.Errorf("hashing password: %w", err)
	}

	id, replaced, err := upsertAdmin(ctx, pool, *username, *email, hash)
	if err != nil {
		return err
	}

	slog.Info("admin ready", "username", *username, "email", *email, "user_id", id, "replaced_existing", replaced)
	return nil
}

// readPassword takes the password from the environment first, then from the
// first line of stdin, and applies the length policy.
func readPassword(stdin io.Reader, getenv func(string) string) (string, error) {
	pw := getenv(passwordEnv)
	if pw == "" {
		line, err := bufio.NewReader(io.LimitReader(stdin, maxPasswordLen+64)).ReadString('\n')
		if err != nil && !errors.Is(err, io.EOF) {
			return "", fmt.Errorf("reading password from stdin: %w", err)
		}
		pw = strings.TrimRight(line, "\r\n")
	}
	switch {
	case pw == "":
		return "", fmt.Errorf("no password: set %s or pipe it on stdin", passwordEnv)
	case !utf8.ValidString(pw):
		return "", fmt.Errorf("password is not valid UTF-8")
	case len(pw) < minPasswordLen:
		return "", fmt.Errorf("password must be at least %d characters", minPasswordLen)
	case len(pw) > maxPasswordLen:
		return "", fmt.Errorf("password must be at most %d bytes", maxPasswordLen)
	}
	return pw, nil
}

// upsertAdmin creates the admin or, when the name is already taken (ignoring
// letter case), promotes and re-passwords that account. An overwritten account
// loses all sessions: refresh tokens and app passwords are deleted and
// token_version advances, which invalidates outstanding access tokens.
func upsertAdmin(ctx context.Context, pool *pgxpool.Pool, username, email, hash string) (id uuid.UUID, replaced bool, err error) {
	tx, err := pool.Begin(ctx)
	if err != nil {
		return uuid.Nil, false, fmt.Errorf("begin: %w", err)
	}
	defer func() { _ = tx.Rollback(ctx) }()

	err = tx.QueryRow(ctx,
		`SELECT id FROM users WHERE lower(username) = lower($1) FOR UPDATE`, username).Scan(&id)
	switch {
	case errors.Is(err, pgx.ErrNoRows):
		err = tx.QueryRow(ctx, `
			INSERT INTO users (username, email, password_hash, role, is_active)
			VALUES ($1, $2, $3, 'admin', TRUE)
			RETURNING id`, username, email, hash).Scan(&id)
		if err != nil {
			return uuid.Nil, false, fmt.Errorf("inserting admin: %w", err)
		}
	case err != nil:
		return uuid.Nil, false, fmt.Errorf("looking up admin: %w", err)
	default:
		replaced = true
		if _, err = tx.Exec(ctx, `
			UPDATE users
			   SET password_hash = $2,
			       email         = $3,
			       role          = 'admin',
			       is_active     = TRUE,
			       token_version = token_version + 1,
			       updated_at    = now()
			 WHERE id = $1`, id, hash, email); err != nil {
			return uuid.Nil, false, fmt.Errorf("updating admin: %w", err)
		}
		if _, err = tx.Exec(ctx, `DELETE FROM refresh_tokens WHERE user_id = $1`, id); err != nil {
			return uuid.Nil, false, fmt.Errorf("revoking refresh tokens: %w", err)
		}
		if _, err = tx.Exec(ctx, `DELETE FROM app_passwords WHERE user_id = $1`, id); err != nil {
			return uuid.Nil, false, fmt.Errorf("revoking app passwords: %w", err)
		}
	}
	if err = tx.Commit(ctx); err != nil {
		return uuid.Nil, false, fmt.Errorf("commit: %w", err)
	}
	return id, replaced, nil
}
