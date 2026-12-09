package handler

import (
	"sync"
	"time"
)

// maxUsedChallenges bounds the replay memory. Entries only exist for tokens
// that were validly signed and presented, and each lives for the token's own
// short TTL, so this is far above any real load; hitting it fails closed.
const maxUsedChallenges = 100_000

// usedChallenges remembers which challenge tokens (by jti) were already spent.
// The tokens are stateless, so without this a captured challenge could be
// submitted again for its whole lifetime. An entry only has to outlive the
// token itself: once the token expires, ParseToken rejects it on its own, so
// the memory is a short-lived, in-process map and needs no table.
type usedChallenges struct {
	mu        sync.Mutex
	seen      map[string]time.Time // jti -> token expiry
	lastSweep time.Time
}

// consume marks id as spent until expires. It reports false when id was spent
// before (or the store is full), i.e. when the caller must refuse the token.
func (u *usedChallenges) consume(id string, expires time.Time) bool {
	if id == "" {
		return false
	}
	now := time.Now()
	u.mu.Lock()
	defer u.mu.Unlock()
	if u.seen == nil {
		u.seen = make(map[string]time.Time)
	}
	if now.Sub(u.lastSweep) > time.Minute || len(u.seen) >= maxUsedChallenges {
		for k, exp := range u.seen {
			if exp.Before(now) {
				delete(u.seen, k)
			}
		}
		u.lastSweep = now
	}
	if _, spent := u.seen[id]; spent {
		return false
	}
	if len(u.seen) >= maxUsedChallenges {
		return false
	}
	u.seen[id] = expires
	return true
}
