package repository

import (
	"context"

	"github.com/jackc/pgx/v5/pgxpool"
)

// StatsRepository reads the server-wide aggregates of the admin info board.
// Every method stands on its own: on error it returns zero values, so a caller
// can show the other statistics anyway.
type StatsRepository struct {
	db *pgxpool.Pool
}

func NewStatsRepository(db *pgxpool.Pool) *StatsRepository {
	return &StatsRepository{db: db}
}

func (r *StatsRepository) CountSyncRoots(ctx context.Context) (n int, err error) {
	err = r.db.QueryRow(ctx, `SELECT COUNT(*) FROM sync_roots`).Scan(&n)
	return n, err
}

// CountFiles returns the live files and the trashed files that still have
// their bytes.
func (r *StatsRepository) CountFiles(ctx context.Context) (live, trash int, err error) {
	err = r.db.QueryRow(ctx, `
		SELECT
			COUNT(*) FILTER (WHERE is_deleted = FALSE),
			COUNT(*) FILTER (WHERE is_deleted = TRUE  AND trash_path IS NOT NULL)
		FROM files
	`).Scan(&live, &trash)
	return live, trash, err
}

func (r *StatsRepository) CountOpenConflicts(ctx context.Context) (n int, err error) {
	err = r.db.QueryRow(ctx, `SELECT COUNT(*) FROM conflicts WHERE resolved_at IS NULL`).Scan(&n)
	return n, err
}

// SumStorageBytes adds up used, trashed and granted bytes over all users.
func (r *StatsRepository) SumStorageBytes(ctx context.Context) (used, trash, quota int64, err error) {
	err = r.db.QueryRow(ctx, `
		SELECT COALESCE(SUM(used_bytes),0), COALESCE(SUM(trash_bytes),0), COALESCE(SUM(quota_bytes),0)
		FROM users
	`).Scan(&used, &trash, &quota)
	return used, trash, quota, err
}

// CountLogins24h counts successful and failed logins of the last 24 hours.
func (r *StatsRepository) CountLogins24h(ctx context.Context) (succeeded, failed int, err error) {
	err = r.db.QueryRow(ctx, `
		SELECT
			COUNT(*) FILTER (WHERE event_type = 'auth.login.success'),
			COUNT(*) FILTER (WHERE event_type = 'auth.login.fail')
		FROM audit_log
		WHERE created_at > NOW() - INTERVAL '24 hours'
	`).Scan(&succeeded, &failed)
	return succeeded, failed, err
}

func (r *StatsRepository) CountPendingOutbox(ctx context.Context) (n int, err error) {
	err = r.db.QueryRow(ctx, `SELECT COUNT(*) FROM outbox WHERE done_at IS NULL`).Scan(&n)
	return n, err
}

func (r *StatsRepository) DatabaseSizeBytes(ctx context.Context) (n int64, err error) {
	err = r.db.QueryRow(ctx, `SELECT pg_database_size(current_database())`).Scan(&n)
	return n, err
}

// CountQuotaStates counts the users in the warning and critical quota states.
func (r *StatsRepository) CountQuotaStates(ctx context.Context) (warning80, critical95 int, err error) {
	err = r.db.QueryRow(ctx, `
		SELECT
			COUNT(*) FILTER (WHERE quota_state = 'warning80'),
			COUNT(*) FILTER (WHERE quota_state = 'critical95')
		FROM users
	`).Scan(&warning80, &critical95)
	return warning80, critical95, err
}

// CountShares returns all shares, the unexpired ones and the password
// protected ones.
func (r *StatsRepository) CountShares(ctx context.Context) (total, active, withPassword int, err error) {
	err = r.db.QueryRow(ctx, `
		SELECT
			COUNT(*),
			COUNT(*) FILTER (WHERE expires_at IS NULL OR expires_at > NOW()),
			COUNT(*) FILTER (WHERE password_hash IS NOT NULL)
		FROM shares
	`).Scan(&total, &active, &withPassword)
	return total, active, withPassword, err
}
