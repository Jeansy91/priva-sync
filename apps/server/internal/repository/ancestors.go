package repository

import (
	"context"
	"errors"
	"fmt"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgconn"
	"github.com/jackc/pgx/v5/pgxpool"

	"privasync/server/internal/storage"
)

// execer is the write half of pgx that a pool and a transaction both offer,
// so ancestor materialisation works inside a caller's TX as well as outside.
type execer interface {
	Exec(ctx context.Context, sql string, args ...any) (pgconn.CommandTag, error)
}

// querier adds the single-row read to execer, for writes that return the row
// they produced. *pgxpool.Pool and pgx.Tx both satisfy it.
type querier interface {
	execer
	rowScanner
}

// LockSyncRootTx serialises the writers of one sync root until tx ends. Every
// transaction that writes files rows of a root takes it first (ADR-0097): the
// seq a row gets at write time then becomes visible in seq order, so a client
// reading the changes feed cannot move its cursor past a row that commits
// later, and two such transactions can never wait on each other's row locks.
func LockSyncRootTx(ctx context.Context, tx pgx.Tx, syncRootID uuid.UUID) error {
	if _, err := tx.Exec(ctx,
		`SELECT pg_advisory_xact_lock(hashtextextended('files_root:' || $1::text, 0))`,
		syncRootID,
	); err != nil {
		return fmt.Errorf("locking sync root: %w", err)
	}
	return nil
}

// inTx runs fn in a transaction of its own, for the pool-level variants of
// writes that otherwise run inside a caller's transaction.
func inTx(ctx context.Context, db *pgxpool.Pool, fn func(tx pgx.Tx) error) error {
	tx, err := db.Begin(ctx)
	if err != nil {
		return err
	}
	defer tx.Rollback(ctx)
	if err := fn(tx); err != nil {
		return err
	}
	return tx.Commit(ctx)
}

// dirAncestors lists the directories a row at path needs above it, outermost
// first: "/a/b/c.txt" -> ["/a", "/a/b"]. The root is not a row and is not
// returned.
func dirAncestors(path string) []string {
	var out []string
	for i := 1; i < len(path); i++ {
		if path[i] == '/' {
			out = append(out, path[:i])
		}
	}
	return out
}

var (
	// ErrParentNotDirectory: something above the path is a file.
	ErrParentNotDirectory = errors.New("a parent of the path is not a directory")
	// ErrPathIsDirectory: a file write or file delete was aimed at a folder.
	ErrPathIsDirectory = errors.New("path is a directory")
)

// ensureAncestors materialises the directory rows above path (ADR-0041).
// Every write path that can introduce a new path calls it first, so a
// directory is never merely implied by the paths below it.
//
// Called before the row it makes room for, not after: the directory then
// carries the smaller seq, and a client walking the changes feed learns about
// the folder before the file inside it. If the caller's own write then fails,
// what stays behind is an empty directory -- visible, harmless, and not worth
// a transaction and its round trips to avoid.
//
// The owning user comes from the sync root rather than from the caller: the
// rows in a root belong to its owner even when a Shared-Mount recipient is
// the one writing, and a parameter would be one more thing to pass wrongly.
//
// It is also the last line of defence for user-chosen paths: every creating
// write passes through here, so over-long or over-deep paths (which would blow
// up the ancestor list), reserved storage names and paths below a file are
// refused before any row is written. Errors are storage.ErrInvalidUserPath,
// storage.ErrReservedPath and ErrParentNotDirectory.
func ensureAncestors(ctx context.Context, q querier, syncRootID uuid.UUID, path string) error {
	if err := storage.ValidateUserPath(path); err != nil {
		return err
	}
	if err := checkSupersededName(ctx, q, syncRootID, path); err != nil {
		return err
	}
	dirs := dirAncestors(path)
	if len(dirs) == 0 {
		return nil
	}
	var belowFile bool
	if err := q.QueryRow(ctx, `
		SELECT EXISTS(SELECT 1 FROM files
		              WHERE sync_root_id = $1 AND path = ANY($2::text[])
		                AND is_deleted = FALSE AND is_dir = FALSE)`,
		syncRootID, dirs,
	).Scan(&belowFile); err != nil {
		return fmt.Errorf("checking the parents: %w", err)
	}
	if belowFile {
		return ErrParentNotDirectory
	}
	_, err := q.Exec(ctx, `
		INSERT INTO files (user_id, sync_root_id, path, size, mtime, is_dir, is_deleted)
		SELECT sr.user_id, sr.id, d.p, 0, NOW(), TRUE, FALSE
		FROM sync_roots sr, unnest($2::text[]) AS d(p)
		WHERE sr.id = $1
		ON CONFLICT (sync_root_id, path) WHERE is_deleted = FALSE DO NOTHING
	`, syncRootID, dirs)
	return err
}

// checkSupersededName reserves the top-level name ".superseded", which trash
// paths below it would share with the storage layer's own area. A root that
// already holds such an entry keeps using it.
func checkSupersededName(ctx context.Context, q rowScanner, syncRootID uuid.UUID, path string) error {
	name, ok := storage.SupersededTop(path)
	if !ok {
		return nil
	}
	var known bool
	if err := q.QueryRow(ctx,
		`SELECT EXISTS(SELECT 1 FROM files WHERE sync_root_id = $1 AND path = $2)`,
		syncRootID, "/"+name,
	).Scan(&known); err != nil {
		return fmt.Errorf("checking the reserved name: %w", err)
	}
	if !known {
		return storage.ErrReservedPath
	}
	return nil
}
