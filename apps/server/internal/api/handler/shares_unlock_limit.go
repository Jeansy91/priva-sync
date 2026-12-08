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

// unlockLimiter counts failed password attempts per share token, independent
// of the client address. The zero value is ready to use. Successful unlocks do
// not reset the counter, so a guess sequence cannot be stretched indefinitely.
type unlockLimiter struct {
	mu      sync.Mutex
	entries map[string]*unlockFailure
}

// blocked reports whether the token has used up its failures in the window.
func (l *unlockLimiter) blocked(token string, now time.Time) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	e, ok := l.entries[token]
	if !ok {
		return false
	}
	if now.Sub(e.start) >= unlockFailWindow {
		delete(l.entries, token)
		return false
	}
	return e.count >= unlockMaxFailures
}

// fail records one wrong password for the token.
func (l *unlockLimiter) fail(token string, now time.Time) {
	l.mu.Lock()
	defer l.mu.Unlock()
	if l.entries == nil {
		l.entries = make(map[string]*unlockFailure)
	}
	if e, ok := l.entries[token]; ok && now.Sub(e.start) < unlockFailWindow {
		e.count++
		return
	}
	if len(l.entries) >= unlockMaxTracked {
		l.evictLocked(now)
	}
	l.entries[token] = &unlockFailure{count: 1, start: now}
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
