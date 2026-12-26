package recovery_test

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/recovery"
	"privasync/server/internal/repository"
)

// ─── Public links: sidecar and recovery use the dual-link layout ──────────────

func TestRecoverShares_RevokedLegacyTokenStaysRevoked(t *testing.T) {
	fx := newFixture(t)
	ctx := context.Background()
	owner := fx.createUser(t)
	sr, err := fx.syncRoots.CreateSyncRoot(ctx, owner.ID, "Links", "/Links")
	if err != nil {
		t.Fatalf("create root: %v", err)
	}

	sharedPath(t, fx, owner.ID, sr.ID, "/dir")
	old := "old-" + uuid.NewString()
	created, err := fx.shares.Create(ctx, &model.Share{
		UserID: owner.ID, SyncRootID: &sr.ID, Path: "/dir",
		ShareType: model.ShareTypePublic, Token: &old, ReadToken: &old,
	})
	if err != nil {
		t.Fatalf("create share: %v", err)
	}
	fresh := "new-" + uuid.NewString()
	exp := time.Now().Add(48 * time.Hour).UTC().Truncate(time.Second)
	if _, err := fx.shares.UpsertPublicLink(ctx, created.ID, owner.ID, repository.PublicLinkParams{
		Write: true, NewToken: fresh, ExpiresAt: &exp,
	}); err != nil {
		t.Fatalf("switch to write link: %v", err)
	}

	if _, err := fx.pool.Exec(ctx, `DELETE FROM shares WHERE id = $1`, created.ID); err != nil {
		t.Fatalf("wipe share: %v", err)
	}
	if _, err := recovery.RunAll(ctx, fx.pool, fx.dataDir); err != nil {
		t.Fatalf("recovery: %v", err)
	}

	if _, err := fx.shares.FindByToken(ctx, old); !errors.Is(err, repository.ErrNotFound) {
		t.Errorf("revoked link came back after recovery: err = %v", err)
	}
	got, err := fx.shares.FindByToken(ctx, fresh)
	if err != nil {
		t.Fatalf("new link missing after recovery: %v", err)
	}
	if got.WriteToken == nil || *got.WriteToken != fresh || got.ReadToken != nil {
		t.Errorf("tokens after recovery: read=%v write=%v", got.ReadToken, got.WriteToken)
	}
	if got.WriteExpiresAt == nil || !got.WriteExpiresAt.Equal(exp) {
		t.Errorf("per-link expiry lost: %v", got.WriteExpiresAt)
	}
	if got.Token != nil {
		t.Errorf("legacy token column was revived: %v", *got.Token)
	}
}

func TestRecoverShares_PreDualLinkSnapshotKeepsItsToken(t *testing.T) {
	fx := newFixture(t)
	ctx := context.Background()
	owner := fx.createUser(t)
	sr, err := fx.syncRoots.CreateSyncRoot(ctx, owner.ID, "Old", "/Old")
	if err != nil {
		t.Fatalf("create root: %v", err)
	}
	id := uuid.New()
	tok := "legacy-" + uuid.NewString()
	snapshot := `{"id":"` + id.String() + `","user_id":"` + owner.ID.String() + `","sync_root_id":"` + sr.ID.String() +
		`","path":"/x","share_type":"public","token":"` + tok + `","can_write":false,"created_at":"2026-01-02T03:04:05Z"}`
	if err := os.MkdirAll(filepath.Join(fx.dataDir, "shares"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(fx.dataDir, "shares", id.String()+".json"), []byte(snapshot), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _, _ = fx.pool.Exec(context.Background(), `DELETE FROM shares WHERE id = $1`, id) })

	if _, err := recovery.RunAll(ctx, fx.pool, fx.dataDir); err != nil {
		t.Fatalf("recovery: %v", err)
	}
	got, err := fx.shares.FindByToken(ctx, tok)
	if err != nil {
		t.Fatalf("legacy snapshot not recovered as read link: %v", err)
	}
	if got.ReadToken == nil || *got.ReadToken != tok || got.Token != nil {
		t.Errorf("read=%v legacy=%v", got.ReadToken, got.Token)
	}
}
