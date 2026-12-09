package repository

import (
	"context"
	"errors"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"privasync/server/internal/model"
)

// SessionState returns what the request authenticator needs to decide whether
// an access token is still good: one primary-key lookup, no wide row.
// ErrNotFound when the account no longer exists.
func (r *UserRepository) SessionState(ctx context.Context, userID uuid.UUID) (model.UserSession, error) {
	var s model.UserSession
	err := r.db.QueryRow(ctx,
		`SELECT is_active, role, token_version FROM users WHERE id = $1`, userID,
	).Scan(&s.IsActive, &s.Role, &s.TokenVersion)
	if errors.Is(err, pgx.ErrNoRows) {
		return model.UserSession{}, ErrNotFound
	}
	return s, err
}

// ─── Second-factor failures ──────────────────────────────────────────────────

// RecordSecondFactorFailure books one wrong TOTP/backup code against the user
// and the 2FA session token (jti) it was made with.
func (r *UserRepository) RecordSecondFactorFailure(ctx context.Context, userID uuid.UUID, sessionID string) error {
	_, err := r.db.Exec(ctx,
		`INSERT INTO second_factor_failures (user_id, session_id) VALUES ($1, $2)`,
		userID, sessionID)
	return err
}

// CountSecondFactorFailures counts the user's failures inside the window and,
// separately, the failures made with one session token (whole row lifetime).
func (r *UserRepository) CountSecondFactorFailures(ctx context.Context, userID uuid.UUID, sessionID string, window time.Duration) (perUser, perSession int, err error) {
	err = r.db.QueryRow(ctx, `
		SELECT
			COUNT(*) FILTER (WHERE created_at > NOW() - make_interval(secs => $3)),
			COUNT(*) FILTER (WHERE session_id = $2)
		FROM second_factor_failures
		WHERE user_id = $1
	`, userID, sessionID, window.Seconds()).Scan(&perUser, &perSession)
	return perUser, perSession, err
}

// ClearSecondFactorFailures forgets the user's failures after a correct code.
func (r *UserRepository) ClearSecondFactorFailures(ctx context.Context, userID uuid.UUID) error {
	_, err := r.db.Exec(ctx, `DELETE FROM second_factor_failures WHERE user_id = $1`, userID)
	return err
}

// ─── Housekeeping and limits ─────────────────────────────────────────────────

// PurgeLoginAttempts drops login-attempt and second-factor-failure rows older
// than the cutoff, returning how many went. Both tables only matter inside the
// lockout window; without this they grow with every request ever made.
func (r *UserRepository) PurgeLoginAttempts(ctx context.Context, olderThan time.Duration) (int, error) {
	secs := olderThan.Seconds()
	tag, err := r.db.Exec(ctx,
		`DELETE FROM login_attempts WHERE created_at < NOW() - make_interval(secs => $1)`, secs)
	if err != nil {
		return 0, err
	}
	n := int(tag.RowsAffected())
	tag, err = r.db.Exec(ctx,
		`DELETE FROM second_factor_failures WHERE created_at < NOW() - make_interval(secs => $1)`, secs)
	if err != nil {
		return n, err
	}
	return n + int(tag.RowsAffected()), nil
}

// CountRecentPasswordResetTokens counts reset/invite tokens issued to the user
// since the given time, for the per-account mail limit.
func (r *UserRepository) CountRecentPasswordResetTokens(ctx context.Context, userID uuid.UUID, since time.Time) (int, error) {
	var n int
	err := r.db.QueryRow(ctx,
		`SELECT COUNT(*) FROM password_reset_tokens WHERE user_id = $1 AND created_at > $2`,
		userID, since).Scan(&n)
	return n, err
}
