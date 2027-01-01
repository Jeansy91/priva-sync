package storage

import (
	"encoding/json"
	"os"
	"path/filepath"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
)

// ─── Path helpers ─────────────────────────────────────────────────────────────

// Sidecar directory names under dataPath. Centralised so prune/recovery jobs
// agree with the writers on the on-disk layout (see ADR-0001).
const (
	DirUsers     = "users"
	DirSyncRoots = "sync_roots"
	DirShares    = "shares"
	DirAvatars   = "avatars"
)

func (s *Service) userMetaPath(userID uuid.UUID) string {
	return filepath.Join(s.dataPath, DirUsers, userID.String()+".json")
}

func (s *Service) rootMetaPath(rootID uuid.UUID) string {
	return filepath.Join(s.dataPath, DirSyncRoots, rootID.String()+".json")
}

func (s *Service) shareMetaPath(shareID uuid.UUID) string {
	return filepath.Join(s.dataPath, DirShares, shareID.String()+".json")
}

// Sidecars carry credentials (password hashes, share tokens), so they are
// private to the server's own user: files 0600, the directories that hold
// secrets 0700. sync_roots/ holds only names and stays traversable.
const (
	metaFileMode      = 0o600
	metaSecretDirMode = 0o700
	metaPlainDirMode  = 0o755
)

// metaDirMode returns the directory mode for a sidecar directory.
func metaDirMode(dir string) os.FileMode {
	switch filepath.Base(dir) {
	case DirUsers, DirShares:
		return metaSecretDirMode
	}
	return metaPlainDirMode
}

// writeJSONFile atomically writes v as indented JSON to path (mode 0600).
func writeJSONFile(path string, v any) error {
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, metaDirMode(dir)); err != nil {
		return err
	}
	tmp := path + ".tmp"
	f, err := os.OpenFile(tmp, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, metaFileMode)
	if err != nil {
		return err
	}
	// A stale tmp from an older version may carry looser permissions.
	if chErr := f.Chmod(metaFileMode); chErr != nil {
		f.Close()
		os.Remove(tmp)
		return chErr
	}
	enc := json.NewEncoder(f)
	enc.SetIndent("", "  ")
	if encErr := enc.Encode(v); encErr != nil {
		f.Close()
		os.Remove(tmp)
		return encErr
	}
	if syncErr := f.Sync(); syncErr != nil {
		f.Close()
		os.Remove(tmp)
		return syncErr
	}
	f.Close()
	return os.Rename(tmp, path)
}

// ─── User ─────────────────────────────────────────────────────────────────────

// UserMeta is the on-disk JSON representation of a user.
// Contains all fields needed to reconstruct the users table row.
// Volatile counters (used_bytes/trash_bytes/quota_state) are excluded —
// they are derived from the files table by RecomputeQuota post-recovery.
type UserMeta struct {
	ID                string  `json:"id"`
	Username          string  `json:"username"`
	Email             string  `json:"email"`
	PasswordHash      string  `json:"password_hash"`
	// TOTP state is deliberately not persisted here (see recovery): the
	// sidecar is readable by anything that can read the data directory or its
	// backups, and a leaked seed would defeat the second factor. After a
	// recovery from sidecars, 2FA has to be set up again.
	TOTPSecret        *string `json:"totp_secret,omitempty"` // legacy, scrubbed at startup, never written
	Role              string  `json:"role"`
	QuotaBytes        int64   `json:"quota_bytes"`
	IsActive          bool    `json:"is_active"`
	EmailNotify       bool    `json:"email_notify"`
	AvatarPath        *string `json:"avatar_path,omitempty"`
	PreferredLanguage string  `json:"preferred_language"`
	ShowFileTree       bool    `json:"show_file_tree"`
	ShowFileCheckboxes bool    `json:"show_file_checkboxes"`
	TrashView          string  `json:"trash_view"`
	CreatedAt         string  `json:"created_at"`
}

// WriteUserMeta persists user credentials and settings to /data/users/{id}.json.
// Called after every user create or update so the file stays in sync with the DB.
func (s *Service) WriteUserMeta(u *model.User) error {
	return writeJSONFile(s.userMetaPath(u.ID), UserMeta{
		ID:                u.ID.String(),
		Username:          u.Username,
		Email:             u.Email,
		PasswordHash:      u.PasswordHash,
		Role:              string(u.Role),
		QuotaBytes:        u.QuotaBytes,
		IsActive:          u.IsActive,
		EmailNotify:       u.EmailNotify,
		AvatarPath:        u.AvatarPath,
		PreferredLanguage: u.PreferredLanguage,
		ShowFileTree:       u.ShowFileTree,
		ShowFileCheckboxes: u.ShowFileCheckboxes,
		TrashView:          u.TrashView,
		CreatedAt:         u.CreatedAt.UTC().Format(time.RFC3339),
	})
}

func (s *Service) DeleteUserMeta(userID uuid.UUID) error {
	err := os.Remove(s.userMetaPath(userID))
	if os.IsNotExist(err) {
		return nil
	}
	return err
}

// ─── Sync Root ────────────────────────────────────────────────────────────────

// RootMeta is the on-disk JSON representation of a sync root.
type RootMeta struct {
	ID        string `json:"id"`
	UserID    string `json:"user_id"`
	Name      string `json:"name"`
	Path      string `json:"path"`
	Kind      string `json:"kind"`
	CreatedAt string `json:"created_at"`
}

// WriteRootMeta persists sync root metadata to /data/sync_roots/{id}.json.
func (s *Service) WriteRootMeta(r *model.SyncRoot) error {
	return writeJSONFile(s.rootMetaPath(r.ID), RootMeta{
		ID:        r.ID.String(),
		UserID:    r.UserID.String(),
		Name:      r.Name,
		Path:      r.Path,
		Kind:      string(r.Kind),
		CreatedAt: r.CreatedAt.UTC().Format(time.RFC3339),
	})
}

func (s *Service) DeleteRootMeta(rootID uuid.UUID) error {
	err := os.Remove(s.rootMetaPath(rootID))
	if os.IsNotExist(err) {
		return nil
	}
	return err
}

// ─── Share ────────────────────────────────────────────────────────────────────

// ShareMetaVersion marks sidecars written with the dual-link layout
// (read_token/write_token with per-link expiry). Older snapshots carry only the
// legacy single `token`; recovery treats the two differently, because the
// legacy field is no longer a credential in the database.
const ShareMetaVersion = 2

// ShareMeta is the on-disk JSON representation of a share.
type ShareMeta struct {
	Version        int     `json:"version"`
	ID             string  `json:"id"`
	UserID         string  `json:"user_id"`
	SyncRootID     *string `json:"sync_root_id,omitempty"`
	TargetUserID   *string `json:"target_user_id,omitempty"`
	Path           string  `json:"path"`
	ShareType      string  `json:"share_type"`
	ReadToken      *string `json:"read_token,omitempty"`
	WriteToken     *string `json:"write_token,omitempty"`
	PasswordHash   *string `json:"password_hash,omitempty"`
	ExpiresAt      *string `json:"expires_at,omitempty"`
	ReadExpiresAt  *string `json:"read_expires_at,omitempty"`
	WriteExpiresAt *string `json:"write_expires_at,omitempty"`
	CanWrite       bool    `json:"can_write"`
	CreatedAt      string  `json:"created_at"`
}

// WriteShareMeta persists share configuration to /data/shares/{id}.json.
func (s *Service) WriteShareMeta(sh *model.Share) error {
	meta := ShareMeta{
		Version:      ShareMetaVersion,
		ID:           sh.ID.String(),
		UserID:       sh.UserID.String(),
		Path:         sh.Path,
		ShareType:    string(sh.ShareType),
		ReadToken:    sh.ReadToken,
		WriteToken:   sh.WriteToken,
		PasswordHash: sh.PasswordHash,
		CanWrite:     sh.CanWrite,
		CreatedAt:    sh.CreatedAt.UTC().Format(time.RFC3339),
	}
	if sh.SyncRootID != nil {
		s := sh.SyncRootID.String()
		meta.SyncRootID = &s
	}
	if sh.TargetUserID != nil {
		s := sh.TargetUserID.String()
		meta.TargetUserID = &s
	}
	if sh.ExpiresAt != nil {
		t := sh.ExpiresAt.UTC().Format(time.RFC3339)
		meta.ExpiresAt = &t
	}
	if sh.ReadExpiresAt != nil {
		t := sh.ReadExpiresAt.UTC().Format(time.RFC3339)
		meta.ReadExpiresAt = &t
	}
	if sh.WriteExpiresAt != nil {
		t := sh.WriteExpiresAt.UTC().Format(time.RFC3339)
		meta.WriteExpiresAt = &t
	}
	return writeJSONFile(s.shareMetaPath(sh.ID), meta)
}

func (s *Service) DeleteShareMeta(shareID uuid.UUID) error {
	err := os.Remove(s.shareMetaPath(shareID))
	if os.IsNotExist(err) {
		return nil
	}
	return err
}

// DeleteShareMetas removes all named share snapshots in one call.  Used by
// cascading deletes (sync-root removal) so callers do not have to loop.
// Missing files are not an error; any other failure aborts and is returned.
func (s *Service) DeleteShareMetas(shareIDs []uuid.UUID) error {
	for _, id := range shareIDs {
		if err := os.Remove(s.shareMetaPath(id)); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	return nil
}


// HardenMetaPermissions tightens what earlier versions wrote world-readable:
// users/ and shares/ become 0700, every sidecar 0600, and a TOTP secret left in
// an old users/<id>.json is removed. Safe to call on every start.
func (s *Service) HardenMetaPermissions() error {
	var firstErr error
	note := func(err error) {
		if err != nil && firstErr == nil {
			firstErr = err
		}
	}
	for _, name := range []string{DirUsers, DirShares, DirSyncRoots} {
		dir := filepath.Join(s.dataPath, name)
		entries, err := os.ReadDir(dir)
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			note(err)
			continue
		}
		note(os.Chmod(dir, metaDirMode(dir)))
		for _, e := range entries {
			if e.IsDir() {
				continue
			}
			path := filepath.Join(dir, e.Name())
			note(os.Chmod(path, metaFileMode))
			if name == DirUsers && filepath.Ext(path) == ".json" {
				note(scrubTOTP(path))
			}
		}
	}
	return firstErr
}

// scrubTOTP removes legacy totp_secret/totp_enabled keys from a user sidecar.
func scrubTOTP(path string) error {
	raw, err := os.ReadFile(path)
	if err != nil {
		return err
	}
	var m map[string]json.RawMessage
	if err := json.Unmarshal(raw, &m); err != nil {
		return nil // not ours to repair
	}
	_, hasSecret := m["totp_secret"]
	_, hasEnabled := m["totp_enabled"]
	if !hasSecret && !hasEnabled {
		return nil
	}
	delete(m, "totp_secret")
	delete(m, "totp_enabled")
	return writeJSONFile(path, m)
}
