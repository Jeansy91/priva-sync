package sync_test

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	syncpkg "privasync/server/internal/sync"
)

func (r *rig) seedFile(t *testing.T, u *model.User, root *model.SyncRoot, p string) {
	t.Helper()
	staging := p + ".staging-" + uuid.NewString()
	writeStaging(t, r, u.ID, root.ID, staging, []byte("x"))
	if _, err := r.coord.UploadFile(context.Background(), syncpkg.UploadCmd{
		UserID: u.ID, SyncRootID: root.ID, Path: p,
		StagingPath: staging, Size: 1, MTime: time.Now(),
	}); err != nil {
		t.Fatalf("seed upload %s: %v", p, err)
	}
	r.drainOutbox(t)
}

func (r *rig) publicShare(t *testing.T, owner *model.User, root *model.SyncRoot, p string) *model.Share {
	t.Helper()
	tok := "tok-" + uuid.NewString()
	s, err := repository.NewShareRepository(r.pool, r.stor).Create(context.Background(), &model.Share{
		UserID: owner.ID, SyncRootID: &root.ID, Path: p, ShareType: model.ShareTypePublic, ReadToken: &tok,
	})
	if err != nil {
		t.Fatalf("create share at %s: %v", p, err)
	}
	return s
}

// revokedEventsFor counts queued share_revoked events addressed to userID.
func (r *rig) revokedEventsFor(t *testing.T, userID uuid.UUID) (shareIDs []string) {
	t.Helper()
	rows, err := r.pool.Query(context.Background(),
		`SELECT payload FROM outbox WHERE done_at IS NULL AND payload->>'type' = 'share_revoked' AND payload->>'user_id' = $1`,
		userID.String())
	if err != nil {
		t.Fatalf("query outbox: %v", err)
	}
	defer rows.Close()
	for rows.Next() {
		var raw []byte
		if err := rows.Scan(&raw); err != nil {
			t.Fatal(err)
		}
		var p struct {
			Envelope struct {
				Data struct {
					ShareID string `json:"share_id"`
				} `json:"data"`
				Payload struct {
					ShareID string `json:"share_id"`
				} `json:"payload"`
			} `json:"envelope"`
		}
		_ = json.Unmarshal(raw, &p)
		id := p.Envelope.Data.ShareID
		if id == "" {
			id = p.Envelope.Payload.ShareID
		}
		shareIDs = append(shareIDs, id)
	}
	return shareIDs
}

// ─── #13 ─────────────────────────────────────────────────────────────────────

func TestCoordinator_DeleteSubtree_RevokesSharesOfTheFolder(t *testing.T) {
	r := newRig(t)
	owner := r.makeUser(t)
	recipient := r.makeUser(t)
	root := r.makeRoot(t, owner.ID)
	ctx := context.Background()
	repo := repository.NewShareRepository(r.pool, r.stor)

	if _, err := r.files.CreateDirectory(ctx, owner.ID, root.ID, "/proj", time.Now()); err != nil {
		t.Fatal(err)
	}
	r.seedFile(t, owner, root, "/proj/a.txt")
	r.seedFile(t, owner, root, "/other/b.txt")

	pub := r.publicShare(t, owner, root, "/proj")
	keep := r.publicShare(t, owner, root, "/other")
	if _, err := r.files.CreateDirectory(ctx, owner.ID, root.ID, "/proj/sub", time.Now()); err != nil {
		t.Fatal(err)
	}
	userShare, err := repo.EnsureUserShare(ctx, owner.ID, root.ID, "/proj/sub")
	if err != nil {
		t.Fatal(err)
	}
	grant, err := repo.AddGrant(ctx, userShare.ID, recipient.ID, true, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(filepath.Join(r.dir, "shares", pub.ID.String()+".json")); err != nil {
		t.Fatalf("sidecar should exist before the delete: %v", err)
	}

	if _, err := r.coord.DeleteSubtree(ctx, syncpkg.DeleteSubtreeCmd{
		UserID: owner.ID, SyncRootID: root.ID, Path: "/proj",
	}); err != nil {
		t.Fatalf("DeleteSubtree: %v", err)
	}

	for _, id := range []uuid.UUID{pub.ID, userShare.ID} {
		if _, err := repo.FindByID(ctx, id); !errors.Is(err, repository.ErrNotFound) {
			t.Errorf("share %s survived the delete of its folder", id)
		}
	}
	if _, err := repo.FindByID(ctx, keep.ID); err != nil {
		t.Errorf("a share outside the deleted folder was revoked: %v", err)
	}
	if _, err := os.Stat(filepath.Join(r.dir, "shares", pub.ID.String()+".json")); !os.IsNotExist(err) {
		t.Errorf("sidecar of a revoked share lingers: %v", err)
	}

	// Owner and recipient are told, the recipient by its mount anchor (grant id).
	got := r.revokedEventsFor(t, recipient.ID)
	if len(got) != 1 || got[0] != grant.ID.String() {
		t.Errorf("recipient share_revoked = %v, want [%s]", got, grant.ID)
	}
	if owned := r.revokedEventsFor(t, owner.ID); len(owned) != 2 {
		t.Errorf("owner share_revoked = %v, want 2 events", owned)
	}

	// A new folder under the old name starts out private.
	if _, err := r.files.CreateDirectory(ctx, owner.ID, root.ID, "/proj", time.Now()); err != nil {
		t.Fatal(err)
	}
	if got, err := repo.ListBySyncRoot(ctx, root.ID); err != nil || len(got) != 1 || got[0].Path != "/other" {
		t.Errorf("shares of the root after re-creating /proj: %v %v", got, err)
	}
}

func TestCoordinator_DeleteFile_RevokesTheFilesShare(t *testing.T) {
	r := newRig(t)
	owner := r.makeUser(t)
	root := r.makeRoot(t, owner.ID)
	ctx := context.Background()
	r.seedFile(t, owner, root, "/doc.txt")
	sh := r.publicShare(t, owner, root, "/doc.txt")

	if _, err := r.coord.DeleteFile(ctx, syncpkg.DeleteCmd{UserID: owner.ID, SyncRootID: root.ID, Path: "/doc.txt"}); err != nil {
		t.Fatalf("DeleteFile: %v", err)
	}
	if _, err := repository.NewShareRepository(r.pool, r.stor).FindByID(ctx, sh.ID); !errors.Is(err, repository.ErrNotFound) {
		t.Errorf("share of the deleted file survived: %v", err)
	}
	if ev := r.revokedEventsFor(t, owner.ID); len(ev) != 1 || ev[0] != sh.ID.String() {
		t.Errorf("owner share_revoked = %v, want [%s]", ev, sh.ID)
	}
}

func TestCoordinator_MoveFile_Directory_SharesFollow(t *testing.T) {
	r := newRig(t)
	owner := r.makeUser(t)
	root := r.makeRoot(t, owner.ID)
	ctx := context.Background()
	repo := repository.NewShareRepository(r.pool, r.stor)

	if _, err := r.files.CreateDirectory(ctx, owner.ID, root.ID, "/foo", time.Now()); err != nil {
		t.Fatal(err)
	}
	r.seedFile(t, owner, root, "/foo/a.txt")
	sh := r.publicShare(t, owner, root, "/foo")

	if _, err := r.coord.MoveFile(ctx, syncpkg.MoveCmd{
		UserID: owner.ID, SyncRootID: root.ID, From: "/foo", To: "/bar",
	}); err != nil {
		t.Fatalf("MoveFile: %v", err)
	}
	got, err := repo.FindByID(ctx, sh.ID)
	if err != nil {
		t.Fatal(err)
	}
	if got.Path != "/bar" {
		t.Errorf("share path = %q after renaming the folder, want /bar", got.Path)
	}
	// The recovery snapshot follows too.
	raw, err := os.ReadFile(filepath.Join(r.dir, "shares", sh.ID.String()+".json"))
	if err != nil {
		t.Fatal(err)
	}
	var meta struct {
		Path string `json:"path"`
	}
	if err := json.Unmarshal(raw, &meta); err != nil || meta.Path != "/bar" {
		t.Errorf("sidecar path = %q (%v), want /bar", meta.Path, err)
	}

	// Renaming a single shared file works the same way.
	r.seedFile(t, owner, root, "/note.txt")
	fsh := r.publicShare(t, owner, root, "/note.txt")
	if _, err := r.coord.MoveFile(ctx, syncpkg.MoveCmd{
		UserID: owner.ID, SyncRootID: root.ID, From: "/note.txt", To: "/renamed.txt",
	}); err != nil {
		t.Fatalf("MoveFile (file): %v", err)
	}
	if got, err := repo.FindByID(ctx, fsh.ID); err != nil || got.Path != "/renamed.txt" {
		t.Errorf("file share after rename: %v %v", got, err)
	}
}
