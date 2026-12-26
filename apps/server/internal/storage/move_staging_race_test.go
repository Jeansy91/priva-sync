package storage

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"
)

// A folder move running beside the creation of a staging file must neither make
// it fail nor carry the file away from the path the upload was given.
func TestMove_LeavesStagingCreatedMeanwhile(t *testing.T) {
	s := NewService(t.TempDir())
	owner := uuid.New()
	root := uuid.NewString()
	for range 500 {
		if _, _, err := s.WriteFile(owner, root, "/o/old", strings.NewReader("x")); err != nil {
			t.Fatal(err)
		}
		moved := make(chan error)
		go func() { moved <- s.Move(owner, root, "/o", "/moved", nil) }()

		staging, f, err := s.CreateStaging(owner, root, "/o/new")
		if err != nil {
			t.Fatalf("create: %v", err)
		}
		_ = f.Close()
		if err := <-moved; err != nil {
			t.Fatalf("move: %v", err)
		}
		if _, err := os.Stat(filepath.Join(s.rootDir(owner, root), staging)); err != nil {
			t.Fatalf("staging file: %v", err)
		}
		if err := os.RemoveAll(s.rootDir(owner, root)); err != nil {
			t.Fatal(err)
		}
	}
}
