package storage_test

import (
	"errors"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"

	"privasync/server/internal/storage"
)

func TestMove_DirectoryMerge(t *testing.T) {
	data := t.TempDir()
	svc := storage.NewService(data)
	user, root := uuid.New(), uuid.NewString()
	abs := func(p string) string { return filepath.Join(svc.RootDir(user, root), filepath.FromSlash(p)) }
	write := func(p, body string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(abs(p)), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(abs(p), []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want := func(p, body string) {
		t.Helper()
		if got, err := os.ReadFile(abs(p)); err != nil || string(got) != body {
			t.Fatalf("%s = %q, %v; want %q", p, got, err, body)
		}
	}
	gone := func(p string) {
		t.Helper()
		if _, err := os.Lstat(abs(p)); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("%s still there: %v", p, err)
		}
	}
	staging := storage.StagingPath("src/new.txt")

	write("src/a.txt", "a")
	write("src/deep/b.txt", "b")
	write("src/same.txt", "source")
	write(staging, "pending upload")
	write("dst/same.txt", "destination")
	write("dst/other.txt", "other")
	// A leftover empty tree where a file has to go.
	if err := os.MkdirAll(abs("dst/a.txt/empty"), 0o755); err != nil {
		t.Fatal(err)
	}

	err := svc.MoveFile(user, root, "/src", "/dst")
	if !errors.Is(err, fs.ErrExist) {
		t.Fatalf("err = %v, want ErrExist", err)
	}
	want("dst/a.txt", "a")
	want("dst/deep/b.txt", "b")
	want("dst/same.txt", "destination")
	want("dst/other.txt", "other")
	want("src/same.txt", "source")
	want(staging, "pending upload")
	gone("src/deep")

	// Run again once the file is out of the way: the rest follows.
	if err := os.Remove(abs("dst/same.txt")); err != nil {
		t.Fatal(err)
	}
	if err := svc.MoveFile(user, root, "/src", "/dst"); err != nil {
		t.Fatal(err)
	}
	want("dst/same.txt", "source")
	want(staging, "pending upload")
}

func TestMove_DirectoryNeverLeavesTheRoot(t *testing.T) {
	svc := storage.NewService(t.TempDir())
	user, root := uuid.New(), uuid.NewString()
	base := svc.RootDir(user, root)
	outside := t.TempDir()
	for _, d := range []string{"src", "dst"} {
		if err := os.MkdirAll(filepath.Join(base, d), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	if err := os.MkdirAll(filepath.Join(base, "src", "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(base, "src", "sub", "f"), []byte("f"), 0o644); err != nil {
		t.Fatal(err)
	}
	// A link where the merge would descend counts as occupied.
	if err := os.Symlink(outside, filepath.Join(base, "dst", "sub")); err != nil {
		t.Skipf("symlinks unavailable: %v", err)
	}
	if err := svc.MoveFile(user, root, "src", "dst"); err == nil {
		t.Fatal("want an error")
	}
	if entries, err := os.ReadDir(outside); err != nil || len(entries) != 0 {
		t.Fatalf("wrote outside the root: %v %v", entries, err)
	}
	if err := svc.MoveFile(user, root, "src", ".trash/x"); err == nil {
		t.Fatal("a directory move into .trash must fail")
	}
	if err := svc.MoveFile(user, root, "src", "../x"); err == nil {
		t.Fatal("a directory move out of the root must fail")
	}
}

// A directory tree without files does not stand in the way of a file; one with a
// file below it stays as it is.
func TestFileOntoLeftoverTree(t *testing.T) {
	svc := storage.NewService(t.TempDir())
	user, root := uuid.New(), uuid.NewString()
	abs := func(p string) string { return filepath.Join(svc.RootDir(user, root), filepath.FromSlash(p)) }
	mkdir := func(p string) {
		t.Helper()
		if err := os.MkdirAll(abs(p), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	isFile := func(p string) {
		t.Helper()
		if info, err := os.Lstat(abs(p)); err != nil || !info.Mode().IsRegular() {
			t.Fatalf("%s is not a file: %v", p, err)
		}
	}

	mkdir("written/sub/deeper")
	if _, _, err := svc.WriteFile(user, root, "written", strings.NewReader("w")); err != nil {
		t.Fatal(err)
	}
	isFile("written")

	mkdir("moved/sub")
	if err := svc.MoveFile(user, root, "written", "moved"); err != nil {
		t.Fatal(err)
	}
	isFile("moved")

	mkdir("chunked/sub")
	session := uuid.New()
	if _, err := svc.WriteChunkAt(session, 0, strings.NewReader("c")); err != nil {
		t.Fatal(err)
	}
	if _, _, err := svc.FinalizeChunks(session, user, root, "chunked", nil); err != nil {
		t.Fatal(err)
	}
	isFile("chunked")

	trash, err := svc.TrashFile(user, root, "chunked")
	if err != nil {
		t.Fatal(err)
	}
	mkdir("chunked/sub")
	if err := svc.RestoreFile(user, root, trash, "chunked"); err != nil {
		t.Fatal(err)
	}
	isFile("chunked")

	mkdir("full/empty")
	mkdir("full/sub")
	if err := os.WriteFile(abs("full/sub/f"), []byte("f"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := svc.MoveFile(user, root, "moved", "full"); err == nil {
		t.Fatal("want an error")
	}
	isFile("full/sub/f")
	if _, err := os.Stat(abs("full/empty")); err != nil {
		t.Fatalf("part of an occupied tree removed: %v", err)
	}

	// Without a source nothing is removed.
	mkdir("kept/sub")
	if err := svc.MoveFile(user, root, "gone", "kept"); err == nil {
		t.Fatal("want an error")
	}
	if _, err := os.Stat(abs("kept/sub")); err != nil {
		t.Fatalf("tree removed for a move without source: %v", err)
	}
}
