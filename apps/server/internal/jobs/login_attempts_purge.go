package jobs

import (
	"context"
	"time"
)

// loginAttemptReserve is kept on top of the lockout windows so rows that were
// still relevant a moment ago (an admin reading the audit trail, a clock
// skew between app and database) are not cut right at the window edge.
const loginAttemptReserve = 24 * time.Hour

// attemptPurger is what PurgeLoginAttempts needs from the user repository.
type attemptPurger interface {
	PurgeLoginAttempts(ctx context.Context, olderThan time.Duration) (int, error)
}

// PurgeLoginAttempts deletes login-attempt and second-factor-failure rows that
// are older than the longest lockout window plus a reserve. Those tables get a
// row per login try, so without this they grow for as long as the server runs.
// Returns the number of rows removed.
func PurgeLoginAttempts(ctx context.Context, store attemptPurger, loginWindow, twoFAWindow time.Duration) (int, error) {
	window := loginWindow
	if twoFAWindow > window {
		window = twoFAWindow
	}
	return store.PurgeLoginAttempts(ctx, window+loginAttemptReserve)
}
