package storage

import (
	"os"
	"path"
	"strings"
	"testing"
	"unicode/utf8"

	"github.com/google/uuid"
)

func TestStagingPath_FitsOneSegment(t *testing.T) {
	for _, base := range []string{"a.txt", strings.Repeat("a", 210), strings.Repeat("a", 255), strings.Repeat("é", 127)} {
		got := path.Base(StagingPath("/d/" + base))
		if len(got) > MaxSegmentBytes || !utf8.ValidString(got) {
			t.Fatalf("staging name for %d bytes: %d bytes", len(base), len(got))
		}
		if !IsReservedSegment(got) {
			t.Fatalf("staging name not recognised as reserved: %s", got)
		}
	}
}

// Two long names with a common prefix must not purge each other's staging.
func TestPurgeStagingFor_LongNames(t *testing.T) {
	s := NewService(t.TempDir())
	user, root := uuid.New(), uuid.NewString()
	prefix := strings.Repeat("a", 250)
	for _, target := range []string{prefix + "1", prefix + "2"} {
		_, f, err := s.CreateStaging(user, root, target)
		if err != nil {
			t.Fatalf("create staging: %v", err)
		}
		f.Close()
	}
	n, err := s.PurgeStagingFor(user, root, prefix+"1")
	if err != nil || n != 1 {
		t.Fatalf("purged %d, %v; want 1", n, err)
	}
	left, err := os.ReadDir(s.RootDir(user, root))
	if err != nil || len(left) != 1 {
		t.Fatalf("left %d, %v; want the other file's staging", len(left), err)
	}
}
