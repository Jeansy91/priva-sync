package handler

import (
	"sync"
	"time"
)

const (
	unlockMaxFailures = 10
	unlockFailWindow  = 15 * time.Minute
	unlockMaxTracked  = 10000
)

type unlockFailure struct {
	count int
	start time.Time
}

// unlockLimiter counts password attempts per share (not per token: a share's
// read and write link guard the same password). The zero value is ready to use.
//
// An attempt is reserved *before* the expensive password check and handed back
// when the password turns out right, so parallel requests cannot all pass a
// "not blocked yet" check and verify more guesses than the limit allows -- the
// check and the count are one atomic step. A correct unlock leaves the counter
// where it was, so a guess sequence cannot be stretched by interleaving
// successes, and legitimate visitors do not burn the budget.
type unlockLimiter struct {
	mu      sync.Mutex
	entries map[string]*unlockFailure
}

// reserve takes one attempt for key. It reports false, taking nothing, when the
// window's budget is spent.
func (l *unlockLimiter) reserve(key string, now time.Time) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.entries == nil {
		l.entries = make(map[string]*unlockFailure)
	}
	e, ok := l.entries[key]
	if ok && now.Sub(e.start) >= unlockFailWindow {
		delete(l.entries, key)
		ok = false
	}
	if !ok {
		if len(l.entries) >= unlockMaxTracked {
			l.evictLocked(now)
		}
		l.entries[key] = &unlockFailure{count: 1, start: now}
		return true
	}
	if e.count >= unlockMaxFailures {
		return false
	}
	e.count++
	return true
}

// release hands back an attempt reserved for a correct password.
func (l *unlockLimiter) release(key string, now time.Time) {
	l.mu.Lock()
	defer l.mu.Unlock()
	e, ok := l.entries[key]
	if !ok {
		return
	}
	if e.count--; e.count <= 0 || now.Sub(e.start) >= unlockFailWindow {
		delete(l.entries, key)
	}
}

// evictLocked drops expired entries; if the map is still full, the oldest one.
func (l *unlockLimiter) evictLocked(now time.Time) {
	var oldestKey string
	var oldest time.Time
	for k, e := range l.entries {
		if now.Sub(e.start) >= unlockFailWindow {
			delete(l.entries, k)
			continue
		}
		if oldestKey == "" || e.start.Before(oldest) {
			oldestKey, oldest = k, e.start
		}
	}
	if len(l.entries) >= unlockMaxTracked && oldestKey != "" {
		delete(l.entries, oldestKey)
	}
}
