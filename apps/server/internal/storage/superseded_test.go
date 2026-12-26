package storage

import (
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/google/uuid"
)

func TestPurgeSuperseded(t *testing.T) {
	s := NewService(t.TempDir())
	base := filepath.Join(s.DataPath(), uuid.NewString(), uuid.NewString(), ".trash", ".superseded")
	old := time.Now().Add(-48 * time.Hour)
	put := func(dir string, aged bool) string {
		full := filepath.Join(base, dir)
		if err := os.MkdirAll(full, 0o755); err != nil {
			t.Fatal(err)
		}
		file := filepath.Join(full, "f")
		if err := os.WriteFile(file, []byte("x"), 0o644); err != nil {
			t.Fatal(err)
		}
		if aged {
			if err := os.Chtimes(full, old, old); err != nil {
				t.Fatal(err)
			}
		}
		return file
	}
	expired := put(filepath.Join("d", uuid.NewString()), true)
	fresh := put(filepath.Join("d", uuid.NewString()), false)
	// Trash of an old ".superseded" user folder, still owned by a row.
	trashed := put(filepath.Join("a.txt", "2026-01-01T00-00-00Z"), true)

	n, err := s.PurgeSuperseded(time.Now().Add(-24 * time.Hour))
	if err != nil || n != 1 {
		t.Fatalf("removed %d, %v; want 1", n, err)
	}
	if _, err := os.Stat(filepath.Dir(expired)); !os.IsNotExist(err) {
		t.Errorf("expired entry still there: %v", err)
	}
	for _, f := range []string{fresh, trashed} {
		if _, err := os.Stat(f); err != nil {
			t.Errorf("%s: %v", f, err)
		}
	}
}
