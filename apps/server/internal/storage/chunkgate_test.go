package storage

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
)

// A chunk write admitted before assembly started must be finished before the
// assembler hashes: the stored hash has to describe the stored bytes.
func TestFinalizeChunks_WaitsForInFlightChunkWrites(t *testing.T) {
	s := NewService(t.TempDir())
	userID := uuid.New()
	sessionID := stringerID("session-" + uuid.NewString())
	if err := s.CreateRootDir(userID, "root1"); err != nil {
		t.Fatal(err)
	}
	if _, err := s.WriteChunkAt(sessionID, 0, strings.NewReader("aaaa")); err != nil {
		t.Fatal(err)
	}

	endWrite := s.BeginChunkWrite(sessionID)
	type result struct {
		written int64
		err     error
	}
	done := make(chan result, 1)
	go func() {
		w, _, err := s.FinalizeChunks(sessionID, userID, "root1", "out.bin", nil)
		done <- result{w, err}
	}()

	select {
	case <-done:
		t.Fatal("FinalizeChunks must wait for the in-flight chunk write")
	case <-time.After(150 * time.Millisecond):
	}

	// The late write lands, then is released; assembly proceeds and sees it.
	if _, err := s.WriteChunkAt(sessionID, 4, strings.NewReader("bbbb")); err != nil {
		t.Fatal(err)
	}
	endWrite()

	select {
	case r := <-done:
		if r.err != nil || r.written != 8 {
			t.Fatalf("finalize: written=%d err=%v, want 8 bytes", r.written, r.err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("FinalizeChunks did not resume after the write ended")
	}
}

// The target path is user-chosen: glob metacharacters in it must not widen the
// purge to unrelated files.
func TestPurgeStagingFor_DoesNotInterpretGlobCharacters(t *testing.T) {
	dir := t.TempDir()
	s := NewService(dir)
	userID := uuid.New()
	if err := s.CreateRootDir(userID, "root1"); err != nil {
		t.Fatal(err)
	}
	root := filepath.Join(dir, userID.String(), "root1")
	mk := func(name string) string {
		p := filepath.Join(root, name)
		if err := os.WriteFile(p, []byte("x"), 0o644); err != nil {
			t.Fatal(err)
		}
		return p
	}
	id := uuid.NewString()
	victim := mk("other.bin.staging-" + id)
	victim2 := mk("a1.bin.staging-" + id)
	own := mk("a[1].bin.staging-" + id)
	notStaging := mk("a[1].bin.staging-notauuid")

	for _, target := range []string{"/*", "/?", "/a[1].bin"} {
		if _, err := s.PurgeStagingFor(userID, "root1", target); err != nil {
			t.Fatalf("purge %q: %v", target, err)
		}
	}
	for _, p := range []string{victim, victim2, notStaging} {
		if _, err := os.Stat(p); err != nil {
			t.Errorf("%s must survive: %v", filepath.Base(p), err)
		}
	}
	if _, err := os.Stat(own); !os.IsNotExist(err) {
		t.Errorf("the literal match must be removed, stat err = %v", err)
	}
}
