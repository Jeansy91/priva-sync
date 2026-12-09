package sse_test

import (
	"context"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/sse"
	"privasync/server/internal/sse/events"
)

// A user holds at most MaxConnsPerUser streams; the oldest one is evicted
// when another arrives, and the newer ones keep receiving events.
func TestHub_ConnectionsPerUserAreCapped_OldestEvicted(t *testing.T) {
	hub := sse.NewHub()
	userID := uuid.New()

	type conn struct {
		chunks <-chan []byte
		done   chan struct{}
		cancel context.CancelFunc
	}
	open := func() conn {
		fr := newFlushRecorder()
		ctx, cancel := context.WithCancel(context.Background())
		req := httptest.NewRequest("GET", "/events", nil).WithContext(ctx)
		done := make(chan struct{})
		go func() {
			hub.Subscribe(fr, req, userID)
			close(done)
		}()
		select {
		case <-fr.chunks: // ": connected" -- registered with the hub
		case <-time.After(2 * time.Second):
			cancel()
			t.Fatal("no initial keep-alive")
		}
		return conn{fr.chunks, done, cancel}
	}

	conns := make([]conn, 0, sse.MaxConnsPerUser+1)
	for i := 0; i < sse.MaxConnsPerUser; i++ {
		conns = append(conns, open())
	}
	for i, c := range conns {
		select {
		case <-c.done:
			t.Fatalf("connection %d ended while still within the limit", i)
		default:
		}
	}

	conns = append(conns, open()) // one over the limit
	defer func() {
		for _, c := range conns {
			c.cancel()
		}
	}()

	select {
	case <-conns[0].done:
	case <-time.After(2 * time.Second):
		t.Fatal("oldest connection must be evicted")
	}
	for i := 1; i < len(conns); i++ {
		select {
		case <-conns[i].done:
			t.Fatalf("connection %d must stay open", i)
		default:
		}
	}

	hub.Publish(userID, events.QuotaUpdated{})
	waitChunk(t, conns[len(conns)-1].chunks, 2*time.Second)
}
