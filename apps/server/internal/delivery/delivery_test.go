package delivery_test

import (
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"testing"

	"github.com/google/uuid"

	"privasync/server/internal/delivery"
	"privasync/server/internal/model"
	"privasync/server/internal/storage"
)

// answers hands out one scripted answer per check.
type answers struct {
	ready []bool
	err   error
}

func (a *answers) Deliverable(context.Context, uuid.UUID, string, *model.File) (bool, error) {
	if a.err != nil {
		return false, a.err
	}
	ok := a.ready[0]
	a.ready = a.ready[1:]
	return ok, nil
}

func TestOpen(t *testing.T) {
	ctx := context.Background()
	dir := t.TempDir()
	stor := storage.NewService(dir)
	owner, root := uuid.New(), uuid.New()
	base := filepath.Join(dir, owner.String(), root.String())
	if err := os.MkdirAll(filepath.Join(base, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(base, "a"), []byte("abc"), 0o644); err != nil {
		t.Fatal(err)
	}

	cases := map[string]struct {
		path  string
		ready []bool
		row   *model.File
		ok    bool
	}{
		"ready":                   {"/a", []bool{true, true}, &model.File{Size: 3}, true},
		"without a row":           {"/a", []bool{true, true}, nil, true},
		"pending before":          {"/a", []bool{false}, nil, false},
		"changed while opening":   {"/a", []bool{true, false}, &model.File{Size: 3}, false},
		"other size than the row": {"/a", []bool{true, true}, &model.File{Size: 4}, false},
		"directory":               {"/sub", []bool{true, true}, nil, false},
		"no bytes":                {"/gone", []bool{true}, nil, false},
	}
	for name, c := range cases {
		f, err := delivery.Open(ctx, &answers{ready: c.ready}, stor, owner, root, c.path, c.row)
		if c.ok {
			if err != nil {
				t.Errorf("%s: %v", name, err)
				continue
			}
			if got, _ := io.ReadAll(f); string(got) != "abc" {
				t.Errorf("%s: read %q", name, got)
			}
			_ = f.Close()
		} else if !errors.Is(err, delivery.ErrNotReady) || f != nil {
			t.Errorf("%s: %v", name, err)
		}
	}

	boom := errors.New("boom")
	if _, err := delivery.Open(ctx, &answers{err: boom}, stor, owner, root, "/a", nil); !errors.Is(err, boom) || errors.Is(err, delivery.ErrNotReady) {
		t.Errorf("database failure: %v", err)
	}
}
