package storage_test

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/storage"
)

func modeOf(t *testing.T, p string) os.FileMode {
	t.Helper()
	fi, err := os.Stat(p)
	if err != nil {
		t.Fatalf("stat %s: %v", p, err)
	}
	return fi.Mode().Perm()
}

// Sidecars carry credentials: written 0600 in 0700 directories, and no TOTP
// secret ever reaches them.
func TestMetaSidecars_ArePrivateAndCarryNoTOTPSecret(t *testing.T) {
	dir := t.TempDir()
	s := storage.NewService(dir)
	secret := "JBSWY3DPEHPK3PXP"
	u := &model.User{
		ID: uuid.New(), Username: "u", Email: "u@t.local", PasswordHash: "hash",
		TOTPSecret: &secret, TOTPEnabled: true, CreatedAt: time.Now(),
	}
	if err := s.WriteUserMeta(u); err != nil {
		t.Fatalf("write user meta: %v", err)
	}
	userFile := filepath.Join(dir, storage.DirUsers, u.ID.String()+".json")
	if m := modeOf(t, userFile); m != 0o600 {
		t.Errorf("user sidecar mode = %o, want 600", m)
	}
	if m := modeOf(t, filepath.Join(dir, storage.DirUsers)); m != 0o700 {
		t.Errorf("users dir mode = %o, want 700", m)
	}
	raw, _ := os.ReadFile(userFile)
	if strings.Contains(string(raw), secret) || strings.Contains(string(raw), "totp") {
		t.Errorf("sidecar must not contain TOTP data: %s", raw)
	}

	sh := &model.Share{ID: uuid.New(), UserID: u.ID, Path: "/x", CreatedAt: time.Now()}
	if err := s.WriteShareMeta(sh); err != nil {
		t.Fatalf("write share meta: %v", err)
	}
	if m := modeOf(t, filepath.Join(dir, storage.DirShares)); m != 0o700 {
		t.Errorf("shares dir mode = %o, want 700", m)
	}
	if m := modeOf(t, filepath.Join(dir, storage.DirShares, sh.ID.String()+".json")); m != 0o600 {
		t.Errorf("share sidecar mode = %o, want 600", m)
	}
}

// Files from older versions (0644, TOTP secret inside) are fixed at startup.
func TestHardenMetaPermissions_TightensAndScrubsLegacySidecars(t *testing.T) {
	dir := t.TempDir()
	usersDir := filepath.Join(dir, storage.DirUsers)
	sharesDir := filepath.Join(dir, storage.DirShares)
	for _, d := range []string{usersDir, sharesDir} {
		if err := os.MkdirAll(d, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.Chmod(d, 0o755); err != nil {
			t.Fatal(err)
		}
	}
	userFile := filepath.Join(usersDir, "a.json")
	shareFile := filepath.Join(sharesDir, "b.json")
	legacy := `{"id":"a","username":"u","password_hash":"h","totp_secret":"SECRETSEED","totp_enabled":true}`
	if err := os.WriteFile(userFile, []byte(legacy), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(shareFile, []byte(`{"id":"b"}`), 0o644); err != nil {
		t.Fatal(err)
	}
	// os.WriteFile is subject to umask; force the legacy modes.
	_ = os.Chmod(userFile, 0o644)
	_ = os.Chmod(shareFile, 0o644)

	if err := storage.NewService(dir).HardenMetaPermissions(); err != nil {
		t.Fatalf("harden: %v", err)
	}

	for _, p := range []string{usersDir, sharesDir} {
		if m := modeOf(t, p); m != 0o700 {
			t.Errorf("%s mode = %o, want 700", p, m)
		}
	}
	for _, p := range []string{userFile, shareFile} {
		if m := modeOf(t, p); m != 0o600 {
			t.Errorf("%s mode = %o, want 600", p, m)
		}
	}
	raw, _ := os.ReadFile(userFile)
	if strings.Contains(string(raw), "SECRETSEED") || strings.Contains(string(raw), "totp") {
		t.Errorf("legacy TOTP data must be scrubbed: %s", raw)
	}
	if !strings.Contains(string(raw), `"password_hash"`) {
		t.Errorf("other fields must survive the scrub: %s", raw)
	}
}
