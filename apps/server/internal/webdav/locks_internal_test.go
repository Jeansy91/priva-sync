package webdav

import (
	"errors"
	"fmt"
	"net/http/httptest"
	"testing"
	"time"

	gwebdav "golang.org/x/net/webdav"
)

func TestLocks_PerUserLimit(t *testing.T) {
	u := newUserLocks()
	now := time.Now()
	for i := 0; i < maxLocksPerUser; i++ {
		_, err := u.Create(now, gwebdav.LockDetails{Root: fmt.Sprintf("/f%d", i), Duration: time.Minute, ZeroDepth: true})
		if err != nil {
			t.Fatalf("lock %d: %v", i, err)
		}
	}
	if !u.full(now) {
		t.Fatalf("lock system should report full")
	}
	if _, err := u.Create(now, gwebdav.LockDetails{Root: "/one-too-many", Duration: time.Minute, ZeroDepth: true}); !errors.Is(err, errTooManyLocks) {
		t.Fatalf("lock over the limit: err = %v, want errTooManyLocks", err)
	}
	// Once the locks run out the budget is free again.
	later := now.Add(2 * time.Minute)
	if u.full(later) || !u.idle(later) {
		t.Fatalf("expired locks must not count")
	}
	if _, err := u.Create(later, gwebdav.LockDetails{Root: "/again", Duration: time.Minute, ZeroDepth: true}); err != nil {
		t.Fatalf("lock after expiry: %v", err)
	}
}

func TestLocks_InfiniteDurationIsCapped(t *testing.T) {
	u := newUserLocks()
	now := time.Now()
	tok, err := u.Create(now, gwebdav.LockDetails{Root: "/x", Duration: -1, ZeroDepth: true})
	if err != nil {
		t.Fatal(err)
	}
	u.mu.Lock()
	exp := u.tokens[tok]
	u.mu.Unlock()
	if exp.Sub(now) != maxLockTimeout {
		t.Fatalf("expiry = %v after now, want %v", exp.Sub(now), maxLockTimeout)
	}
	if _, err := u.Refresh(now, tok, -1); err != nil {
		t.Fatal(err)
	}
	u.mu.Lock()
	exp = u.tokens[tok]
	u.mu.Unlock()
	if exp.Sub(now) != maxLockTimeout {
		t.Fatalf("refreshed expiry = %v, want %v", exp.Sub(now), maxLockTimeout)
	}
}

func TestLocks_IdleLockSystemsAreSwept(t *testing.T) {
	h := &Handler{locks: map[string]*userLocks{}, lastSweep: time.Now().Add(-time.Hour)}
	idle := h.lockSystem("idle-user")
	busy := h.lockSystem("busy-user")
	if _, err := busy.Create(time.Now(), gwebdav.LockDetails{Root: "/b", Duration: time.Minute, ZeroDepth: true}); err != nil {
		t.Fatal(err)
	}
	_ = idle

	h.lastSweep = time.Now().Add(-time.Hour)
	h.lockSystem("someone-else")
	if _, ok := h.locks["idle-user"]; ok {
		t.Errorf("idle lock system was not dropped")
	}
	if _, ok := h.locks["busy-user"]; !ok {
		t.Errorf("lock system with a live lock was dropped")
	}
}

func TestCapLockTimeoutHeader(t *testing.T) {
	cases := map[string]string{
		"":                    "Second-3600",
		"Infinite":            "Second-3600",
		"Second-60":           "Second-60",
		"Second-3600":         "Second-3600",
		"Second-3601":         "Second-3600",
		"Second-abc":          "Second-3600",
		"Second-60, Infinite": "Second-60, Infinite",
	}
	for in, want := range cases {
		r := httptest.NewRequest("LOCK", "/", nil)
		if in != "" {
			r.Header.Set("Timeout", in)
		}
		capLockTimeoutHeader(r)
		if got := r.Header.Get("Timeout"); got != want {
			t.Errorf("Timeout %q -> %q, want %q", in, got, want)
		}
	}
}
