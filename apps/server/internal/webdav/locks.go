package webdav

import (
	"errors"
	"net/http"
	"strconv"
	"strings"
	"sync"
	"time"

	gwebdav "golang.org/x/net/webdav"
)

const (
	// maxLockTimeout caps every lock lifetime. x/net's in-memory lock system
	// honours "Timeout: Infinite" literally and never expires such a lock, and
	// a missing header means the same thing.
	maxLockTimeout = time.Hour
	// maxLocksPerUser bounds the live locks one account may hold.
	maxLocksPerUser = 1000
	// lockSweepInterval is how often idle lock systems are dropped.
	lockSweepInterval = 5 * time.Minute
)

// errTooManyLocks is returned by Create when the per-user lock budget is spent.
var errTooManyLocks = errors.New("webdav: too many locks")

// capDuration limits a requested lock duration. A negative duration is
// "infinite" in x/net/webdav.
func capDuration(d time.Duration) time.Duration {
	if d < 0 || d > maxLockTimeout {
		return maxLockTimeout
	}
	return d
}

// capLockTimeoutHeader rewrites the request's Timeout header so the lock the
// library creates -- and the Timeout it reports back to the client -- never
// exceeds maxLockTimeout. Absent or unparsable means "Infinite" to the library.
func capLockTimeoutHeader(r *http.Request) {
	capped := "Second-" + strconv.Itoa(int(maxLockTimeout/time.Second))
	raw := strings.TrimSpace(r.Header.Get("Timeout"))
	if raw == "" {
		r.Header.Set("Timeout", capped)
		return
	}
	// RFC 4918 10.7: a comma-separated preference list; the library takes the
	// first usable entry, so the first entry is the one to check.
	first, _, _ := strings.Cut(raw, ",")
	first = strings.TrimSpace(first)
	if rest, ok := strings.CutPrefix(first, "Second-"); ok {
		if n, err := strconv.ParseUint(rest, 10, 32); err == nil && time.Duration(n)*time.Second <= maxLockTimeout {
			return
		}
	}
	r.Header.Set("Timeout", capped)
}

// userLocks wraps one user's lock system: it caps lock lifetimes, bounds the
// number of live locks and knows when it holds none, so an idle one can go.
type userLocks struct {
	inner gwebdav.LockSystem

	mu     sync.Mutex
	tokens map[string]time.Time // lock token -> expiry
}

func newUserLocks() *userLocks {
	return &userLocks{inner: gwebdav.NewMemLS(), tokens: map[string]time.Time{}}
}

// pruneLocked drops locks that have run out.
func (u *userLocks) pruneLocked(now time.Time) {
	for t, exp := range u.tokens {
		if !exp.After(now) {
			delete(u.tokens, t)
		}
	}
}

// full reports whether the user may not take another lock.
func (u *userLocks) full(now time.Time) bool {
	u.mu.Lock()
	defer u.mu.Unlock()
	u.pruneLocked(now)
	return len(u.tokens) >= maxLocksPerUser
}

// idle reports whether no live lock is left.
func (u *userLocks) idle(now time.Time) bool {
	u.mu.Lock()
	defer u.mu.Unlock()
	u.pruneLocked(now)
	return len(u.tokens) == 0
}

func (u *userLocks) Confirm(now time.Time, name0, name1 string, conditions ...gwebdav.Condition) (func(), error) {
	return u.inner.Confirm(now, name0, name1, conditions...)
}

func (u *userLocks) Create(now time.Time, details gwebdav.LockDetails) (string, error) {
	u.mu.Lock()
	u.pruneLocked(now)
	if len(u.tokens) >= maxLocksPerUser {
		u.mu.Unlock()
		return "", errTooManyLocks
	}
	u.mu.Unlock()

	details.Duration = capDuration(details.Duration)
	token, err := u.inner.Create(now, details)
	if err != nil {
		return "", err
	}
	u.mu.Lock()
	u.tokens[token] = now.Add(details.Duration)
	u.mu.Unlock()
	return token, nil
}

func (u *userLocks) Refresh(now time.Time, token string, duration time.Duration) (gwebdav.LockDetails, error) {
	duration = capDuration(duration)
	ld, err := u.inner.Refresh(now, token, duration)
	if err != nil {
		return ld, err
	}
	u.mu.Lock()
	u.tokens[token] = now.Add(duration)
	u.mu.Unlock()
	return ld, nil
}

func (u *userLocks) Unlock(now time.Time, token string) error {
	err := u.inner.Unlock(now, token)
	u.mu.Lock()
	delete(u.tokens, token)
	u.mu.Unlock()
	return err
}
