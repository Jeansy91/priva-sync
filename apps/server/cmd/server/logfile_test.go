package main

import (
	"os"
	"path/filepath"
	"testing"
)

// Logs are private to the server user; permissions left by older versions are
// tightened when the log file is opened.
func TestOpenDailyLogFile_IsPrivateAndTightensOldFiles(t *testing.T) {
	dir := t.TempDir()
	logDir := filepath.Join(dir, ".logs")
	if err := os.MkdirAll(logDir, 0o755); err != nil {
		t.Fatal(err)
	}
	_ = os.Chmod(logDir, 0o755)
	old := filepath.Join(logDir, "server-2020-01-01.log")
	if err := os.WriteFile(old, []byte("x"), 0o644); err != nil {
		t.Fatal(err)
	}
	_ = os.Chmod(old, 0o644)

	f, err := openDailyLogFile(dir)
	if err != nil {
		t.Fatalf("open: %v", err)
	}
	defer f.Close()

	check := func(p string, want os.FileMode) {
		t.Helper()
		fi, err := os.Stat(p)
		if err != nil {
			t.Fatal(err)
		}
		if got := fi.Mode().Perm(); got != want {
			t.Errorf("%s mode = %o, want %o", p, got, want)
		}
	}
	check(logDir, 0o700)
	check(old, 0o600)
	check(f.Name(), 0o600)
}
