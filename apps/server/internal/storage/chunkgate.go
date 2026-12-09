package storage

import (
	"context"
	"fmt"
	"sync"
	"time"
)

// chunkGate counts the chunk writes in flight per upload session. A write that
// was admitted before the session was handed to assembly must finish before
// the assembler hashes and renames the staging file; otherwise it can change
// bytes that were already hashed (the stored hash then disagrees with the
// stored bytes) or re-create the staging file after it has been moved.
type chunkGate struct {
	mu     sync.Mutex
	active map[string]*gateState
}

type gateState struct {
	n    int
	idle chan struct{} // closed while n == 0 and someone waits
}

// maxChunkWriteWait bounds how long assembly waits for a stalled writer; the
// assembler treats the timeout as a failed attempt and retries later.
const maxChunkWriteWait = 5 * time.Minute

// BeginChunkWrite registers a chunk write for the session and returns the
// function that ends it. Callers must call it BEFORE they read the session
// status, and end it only after the chunk is fully handled -- then either the
// assembler waits for this write, or the status read already sees the session
// closed and the chunk is refused.
func (s *Service) BeginChunkWrite(sessionID fmt.Stringer) (done func()) {
	key := sessionID.String()
	g := &s.chunkWrites
	g.mu.Lock()
	if g.active == nil {
		g.active = make(map[string]*gateState)
	}
	st := g.active[key]
	if st == nil {
		st = &gateState{}
		g.active[key] = st
	}
	st.n++
	g.mu.Unlock()

	var once sync.Once
	return func() {
		once.Do(func() {
			g.mu.Lock()
			defer g.mu.Unlock()
			st.n--
			if st.n > 0 {
				return
			}
			delete(g.active, key)
			if st.idle != nil {
				close(st.idle)
			}
		})
	}
}

// WaitChunkWrites blocks until no chunk write of the session is in flight, the
// context ends or maxChunkWriteWait elapses.
func (s *Service) WaitChunkWrites(ctx context.Context, sessionID fmt.Stringer) error {
	key := sessionID.String()
	g := &s.chunkWrites
	g.mu.Lock()
	st := g.active[key]
	if st == nil {
		g.mu.Unlock()
		return nil
	}
	if st.idle == nil {
		st.idle = make(chan struct{})
	}
	idle := st.idle
	g.mu.Unlock()

	t := time.NewTimer(maxChunkWriteWait)
	defer t.Stop()
	select {
	case <-idle:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	case <-t.C:
		return fmt.Errorf("chunk writes of session %s still running", key)
	}
}
