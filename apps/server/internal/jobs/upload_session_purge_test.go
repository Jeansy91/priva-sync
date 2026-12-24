package jobs_test

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/jobs"
	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
)

// The sweep removes an expired session with its chunk directory and staging
// copy, collects chunk directories without a session and keeps live uploads.
func TestRunUploadSessionMaintenance(t *testing.T) {
	pool, stor, users, roots := newPruneEnv(t)
	ctx := context.Background()
	uploads := repository.NewUploadRepository(pool)
	dir := stor.DataPath()

	name := "sweep_" + uuid.NewString()[:10]
	u, err := users.Create(ctx, name, name+"@t.local", "x", model.RoleUser)
	if err != nil {
		t.Fatalf("create user: %v", err)
	}
	t.Cleanup(func() { _, _ = pool.Exec(context.Background(), `DELETE FROM users WHERE id = $1`, u.ID) })
	root, err := roots.CreateSyncRoot(ctx, u.ID, "sweep", "/sweep")
	if err != nil {
		t.Fatalf("create root: %v", err)
	}
	mtime := time.Now()
	newSession := func(path string) *model.UploadSession {
		s, err := uploads.CreateSession(ctx, &model.UploadSession{
			UserID: u.ID, SyncRootID: root.ID, Path: path, TotalSize: 1,
			ContentHash: make([]byte, 32), MTime: &mtime,
		})
		if err != nil {
			t.Fatalf("create session: %v", err)
		}
		return s
	}
	expired, live := newSession("/old.bin"), newSession("/new.bin")
	if _, err := pool.Exec(ctx, `UPDATE upload_sessions SET expires_at = NOW() - interval '1 hour' WHERE id = $1`, expired.ID); err != nil {
		t.Fatalf("expire: %v", err)
	}

	write := func(p string) string {
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatalf("mkdir: %v", err)
		}
		if err := os.WriteFile(p, []byte("x"), 0o644); err != nil {
			t.Fatalf("write: %v", err)
		}
		return p
	}
	chunk := func(id string) string { return write(filepath.Join(dir, ".chunks", id, "data")) }
	expiredChunk, liveChunk, orphanChunk := chunk(expired.ID.String()), chunk(live.ID.String()), chunk(uuid.NewString())
	staging := storage.StagingPath("/old.bin")
	stagingFile := write(filepath.Join(dir, u.ID.String(), root.ID.String(), strings.TrimPrefix(staging, "/")))

	// The loop sweeps once on start and returns when the context ends.
	done, stop := context.WithTimeout(ctx, 2*time.Second)
	defer stop()
	jobs.RunUploadSessionMaintenance(done, uploads, stor)

	for _, p := range []string{expiredChunk, orphanChunk, stagingFile} {
		if _, err := os.Stat(p); !os.IsNotExist(err) {
			t.Errorf("%s still there (err=%v)", p, err)
		}
	}
	if _, err := os.Stat(liveChunk); err != nil {
		t.Errorf("live chunk removed: %v", err)
	}
	if _, err := uploads.GetSession(ctx, expired.ID, u.ID); err == nil {
		t.Error("expired session row still there")
	}
	if _, err := uploads.GetSession(ctx, live.ID, u.ID); err != nil {
		t.Errorf("live session row gone: %v", err)
	}
}
