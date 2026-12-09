package jobs_test

import (
	"context"
	"testing"
	"time"

	"privasync/server/internal/jobs"
	"privasync/server/internal/model"
)

// Fix #38: login_attempts (and the second-factor failure log) are purged once a
// row is older than the longest lockout window plus the reserve, and not
// before -- rows inside the window are what the lockout counts.
func TestPurgeLoginAttempts_DropsOnlyRowsPastWindowPlusReserve(t *testing.T) {
	pool, _, users, _ := newPruneEnv(t)
	ctx := context.Background()

	suffix := uniqueJobsSuffix()
	name := "purge_" + suffix
	u, err := users.Create(ctx, name, name+"@t.local", "x", model.RoleUser)
	if err != nil {
		t.Fatalf("create user: %v", err)
	}
	t.Cleanup(func() {
		_, _ = pool.Exec(context.Background(), `DELETE FROM users WHERE id = $1`, u.ID)
		_, _ = pool.Exec(context.Background(), `DELETE FROM login_attempts WHERE username = $1`, name)
	})

	age := func(table, where string, interval string) {
		t.Helper()
		if _, err := pool.Exec(ctx, `UPDATE `+table+` SET created_at = NOW() - $1::interval WHERE `+where, interval); err != nil {
			t.Fatalf("age %s: %v", table, err)
		}
	}
	for i := 0; i < 3; i++ {
		if err := users.RecordLoginAttempt(ctx, name, "203.0.113.1", false); err != nil {
			t.Fatalf("record attempt: %v", err)
		}
	}
	// Oldest: far past the window; middle: past the window but inside the
	// reserve; newest: inside the window.
	if _, err := pool.Exec(ctx, `
		UPDATE login_attempts SET created_at = NOW() - interval '3 days'
		WHERE id = (SELECT id FROM login_attempts WHERE username = $1 ORDER BY id LIMIT 1)`, name); err != nil {
		t.Fatalf("age oldest: %v", err)
	}
	if _, err := pool.Exec(ctx, `
		UPDATE login_attempts SET created_at = NOW() - interval '2 hours'
		WHERE id = (SELECT id FROM login_attempts WHERE username = $1 AND created_at > NOW() - interval '1 hour' ORDER BY id LIMIT 1)`, name); err != nil {
		t.Fatalf("age middle: %v", err)
	}
	if err := users.RecordSecondFactorFailure(ctx, u.ID, "sess-old"); err != nil {
		t.Fatalf("record 2fa failure: %v", err)
	}
	if err := users.RecordSecondFactorFailure(ctx, u.ID, "sess-new"); err != nil {
		t.Fatalf("record 2fa failure: %v", err)
	}
	age("second_factor_failures", "session_id = 'sess-old'", "3 days")

	removed, err := jobs.PurgeLoginAttempts(ctx, users, 15*time.Minute, 15*time.Minute)
	if err != nil {
		t.Fatalf("PurgeLoginAttempts: %v", err)
	}
	if removed < 2 {
		t.Fatalf("removed = %d, want at least the two rows older than window+reserve", removed)
	}

	var attempts, failures int
	if err := pool.QueryRow(ctx, `SELECT count(*) FROM login_attempts WHERE username = $1`, name).Scan(&attempts); err != nil {
		t.Fatalf("count attempts: %v", err)
	}
	if attempts != 2 {
		t.Errorf("login_attempts left = %d, want 2 (the 3-day-old row is gone, the rest stay)", attempts)
	}
	if err := pool.QueryRow(ctx, `SELECT count(*) FROM second_factor_failures WHERE user_id = $1`, u.ID).Scan(&failures); err != nil {
		t.Fatalf("count failures: %v", err)
	}
	if failures != 1 {
		t.Errorf("second_factor_failures left = %d, want 1", failures)
	}
}
