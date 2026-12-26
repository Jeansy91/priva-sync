package repository_test

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
	"privasync/server/internal/repository"
	"privasync/server/internal/storage"
)

func shareRepo(t *testing.T) *repository.ShareRepository {
	t.Helper()
	return repository.NewShareRepository(getPool(t), storage.NewService(t.TempDir()))
}

// liveDir creates the directory a share is anchored to.
func liveDir(t *testing.T, ctx context.Context, ownerID, rootID uuid.UUID, p string) {
	t.Helper()
	files := repository.NewFileRepository(getPool(t))
	if _, err := files.FindByPath(ctx, rootID, p); err == nil {
		return // a test's own file or folder
	}
	if _, err := files.CreateDirectory(ctx, ownerID, rootID, p, time.Now()); err != nil {
		t.Fatalf("create %s: %v", p, err)
	}
}

func publicShareAt(t *testing.T, ctx context.Context, repo *repository.ShareRepository, ownerID, rootID uuid.UUID, p string) *model.Share {
	t.Helper()
	liveDir(t, ctx, ownerID, rootID, p)
	tok := "tok-" + uuid.NewString()
	s, err := repo.Create(ctx, &model.Share{
		UserID: ownerID, SyncRootID: &rootID, Path: p,
		ShareType: model.ShareTypePublic, ReadToken: &tok,
	})
	if err != nil {
		t.Fatalf("create public share at %s: %v", p, err)
	}
	return s
}

func sharePath(t *testing.T, ctx context.Context, repo *repository.ShareRepository, id uuid.UUID) string {
	t.Helper()
	s, err := repo.FindByID(ctx, id)
	if err != nil {
		t.Fatalf("find share %s: %v", id, err)
	}
	return s.Path
}

// ─── #13 ─────────────────────────────────────────────────────────────────────

func TestMoveDirectory_ShareFollowsTheFolder(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)
	repo := shareRepo(t)

	for _, p := range []string{"/proj/a.txt", "/proj/sub/b.txt", "/projx/c.txt"} {
		if _, err := files.Upsert(ctx, fileAt(u.ID, root.ID, p)); err != nil {
			t.Fatalf("upsert %s: %v", p, err)
		}
	}
	atRoot := publicShareAt(t, ctx, repo, u.ID, root.ID, "/proj")
	below := publicShareAt(t, ctx, repo, u.ID, root.ID, "/proj/sub")
	sibling := publicShareAt(t, ctx, repo, u.ID, root.ID, "/projx")

	if _, err := files.MoveDirectory(ctx, root.ID, "/proj", "/work", u.ID); err != nil {
		t.Fatalf("MoveDirectory: %v", err)
	}

	if got := sharePath(t, ctx, repo, atRoot.ID); got != "/work" {
		t.Errorf("share on the moved folder = %q, want /work", got)
	}
	if got := sharePath(t, ctx, repo, below.ID); got != "/work/sub" {
		t.Errorf("share below the moved folder = %q, want /work/sub", got)
	}
	if got := sharePath(t, ctx, repo, sibling.ID); got != "/projx" {
		t.Errorf("share on a folder that only shares the name prefix moved to %q", got)
	}
}

func TestMoveFile_ShareFollowsTheFile(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)
	repo := shareRepo(t)

	if _, err := files.Upsert(ctx, fileAt(u.ID, root.ID, "/old.txt")); err != nil {
		t.Fatal(err)
	}
	sh := publicShareAt(t, ctx, repo, u.ID, root.ID, "/old.txt")

	if _, err := files.MoveFile(ctx, root.ID, "/old.txt", "/new/renamed.txt", u.ID); err != nil {
		t.Fatalf("MoveFile: %v", err)
	}
	if got := sharePath(t, ctx, repo, sh.ID); got != "/new/renamed.txt" {
		t.Errorf("share path = %q, want /new/renamed.txt", got)
	}
}

func TestMoveFile_FailedMoveLeavesShareAlone(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	files := repository.NewFileRepository(pool)
	repo := shareRepo(t)

	if _, err := files.Upsert(ctx, fileAt(u.ID, root.ID, "/a.txt")); err != nil {
		t.Fatal(err)
	}
	if _, err := files.Upsert(ctx, fileAt(u.ID, root.ID, "/b.txt")); err != nil {
		t.Fatal(err)
	}
	sh := publicShareAt(t, ctx, repo, u.ID, root.ID, "/a.txt")
	if _, err := files.MoveFile(ctx, root.ID, "/a.txt", "/b.txt", u.ID); !errors.Is(err, repository.ErrConflict) {
		t.Fatalf("MoveFile onto an existing file: err = %v, want ErrConflict", err)
	}
	if got := sharePath(t, ctx, repo, sh.ID); got != "/a.txt" {
		t.Errorf("share path = %q after a refused move, want /a.txt", got)
	}
}

func TestRevokeSharesAtOrBelowTx_RevokesTheSubtreeOnly(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	u := createTestUser(t)
	other := createTestUser(t)
	root := createTestSyncRoot(t, u.ID)
	repo := shareRepo(t)

	liveDir(t, ctx, u.ID, root.ID, "/proj")
	user, err := repo.EnsureUserShare(ctx, u.ID, root.ID, "/proj")
	if err != nil {
		t.Fatal(err)
	}
	grant, err := repo.AddGrant(ctx, user.ID, other.ID, false, nil)
	if err != nil {
		t.Fatal(err)
	}
	pub := publicShareAt(t, ctx, repo, u.ID, root.ID, "/proj/deep")
	sibling := publicShareAt(t, ctx, repo, u.ID, root.ID, "/projx")

	tx, err := pool.Begin(ctx)
	if err != nil {
		t.Fatal(err)
	}
	revoked, err := repository.RevokeSharesAtOrBelowTx(ctx, tx, root.ID, "/proj")
	if err != nil {
		t.Fatalf("RevokeSharesAtOrBelowTx: %v", err)
	}
	if err := tx.Commit(ctx); err != nil {
		t.Fatal(err)
	}

	if len(revoked) != 2 {
		t.Fatalf("revoked %d shares, want 2", len(revoked))
	}
	var sawGrant bool
	for _, rs := range revoked {
		for _, g := range rs.Grants {
			if g.ID == grant.ID && g.TargetUserID != nil && *g.TargetUserID == other.ID {
				sawGrant = true
			}
		}
	}
	if !sawGrant {
		t.Errorf("recipient grant not reported for the ShareRevoked event: %+v", revoked)
	}
	for _, id := range []uuid.UUID{user.ID, pub.ID} {
		if _, err := repo.FindByID(ctx, id); !errors.Is(err, repository.ErrNotFound) {
			t.Errorf("share %s still exists", id)
		}
	}
	if _, err := repo.FindByID(ctx, sibling.ID); err != nil {
		t.Errorf("share on /projx was revoked: %v", err)
	}
}

// ─── #23 ─────────────────────────────────────────────────────────────────────

func TestDeactivatedOwner_PublicLinksAndMountsStopResolving(t *testing.T) {
	pool := getPool(t)
	ctx := context.Background()
	owner := createTestUser(t)
	recipient := createTestUser(t)
	root := createTestSyncRoot(t, owner.ID)
	repo := shareRepo(t)

	pub := publicShareAt(t, ctx, repo, owner.ID, root.ID, "/pub")
	liveDir(t, ctx, owner.ID, root.ID, "/mount")
	userShare, err := repo.EnsureUserShare(ctx, owner.ID, root.ID, "/mount")
	if err != nil {
		t.Fatal(err)
	}
	grant, err := repo.AddGrant(ctx, userShare.ID, recipient.ID, true, nil)
	if err != nil {
		t.Fatal(err)
	}

	if _, err := repo.FindByToken(ctx, *pub.ReadToken); err != nil {
		t.Fatalf("active owner: token must resolve: %v", err)
	}
	if _, err := repo.FindMountByGrant(ctx, grant.ID, recipient.ID); err != nil {
		t.Fatalf("active owner: grant must resolve: %v", err)
	}

	if _, err := pool.Exec(ctx, `UPDATE users SET is_active = FALSE WHERE id = $1`, owner.ID); err != nil {
		t.Fatal(err)
	}

	if _, err := repo.FindByToken(ctx, *pub.ReadToken); !errors.Is(err, repository.ErrNotFound) {
		t.Errorf("public link of a deactivated owner: err = %v, want ErrNotFound", err)
	}
	if _, err := repo.FindMountByGrant(ctx, grant.ID, recipient.ID); !errors.Is(err, repository.ErrNotFound) {
		t.Errorf("mount of a deactivated owner: err = %v, want ErrNotFound", err)
	}
	mounts, err := repo.ListMountsForTarget(ctx, recipient.ID)
	if err != nil {
		t.Fatal(err)
	}
	if len(mounts) != 0 {
		t.Errorf("mount list still shows %d mount(s) of a deactivated owner", len(mounts))
	}

	// Reactivation brings them back: nothing was deleted.
	if _, err := pool.Exec(ctx, `UPDATE users SET is_active = TRUE WHERE id = $1`, owner.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := repo.FindByToken(ctx, *pub.ReadToken); err != nil {
		t.Errorf("reactivated owner: token must resolve again: %v", err)
	}
}

// ─── #28 ─────────────────────────────────────────────────────────────────────

func TestClearPublicToken_MigratedIdenticalLinkDoesNotStayValid(t *testing.T) {
	ctx := context.Background()
	owner := createTestUser(t)
	root := createTestSyncRoot(t, owner.ID)
	repo := shareRepo(t)

	// What migration 026 left behind for a former write link: one URL, two kinds.
	same := "same-" + uuid.NewString()
	liveDir(t, ctx, owner.ID, root.ID, "/dir")
	sh, err := repo.Create(ctx, &model.Share{
		UserID: owner.ID, SyncRootID: &root.ID, Path: "/dir", ShareType: model.ShareTypePublic,
		Token: &same, ReadToken: &same, WriteToken: &same,
	})
	if err != nil {
		t.Fatal(err)
	}

	left, err := repo.ClearPublicToken(ctx, sh.ID, owner.ID, "write")
	if err != nil {
		t.Fatalf("ClearPublicToken: %v", err)
	}
	if left == nil || left.WriteToken != nil || left.ReadToken == nil {
		t.Fatalf("after clearing the write link: %+v", left)
	}
	if *left.ReadToken == same {
		t.Errorf("deleting the write link left its URL valid as the read link")
	}
	if left.Token != nil {
		t.Errorf("legacy token column not cleared")
	}
	if _, err := repo.FindByToken(ctx, same); !errors.Is(err, repository.ErrNotFound) {
		t.Errorf("old URL still resolves: err = %v", err)
	}
	if _, err := repo.FindByToken(ctx, *left.ReadToken); err != nil {
		t.Errorf("the renewed read link does not resolve: %v", err)
	}
}

func TestClearPublicToken_DistinctLinksKeepTheirTokens(t *testing.T) {
	ctx := context.Background()
	owner := createTestUser(t)
	root := createTestSyncRoot(t, owner.ID)
	repo := shareRepo(t)

	r, w := "r-"+uuid.NewString(), "w-"+uuid.NewString()
	liveDir(t, ctx, owner.ID, root.ID, "/dir")
	sh, err := repo.Create(ctx, &model.Share{
		UserID: owner.ID, SyncRootID: &root.ID, Path: "/dir", ShareType: model.ShareTypePublic,
		ReadToken: &r, WriteToken: &w,
	})
	if err != nil {
		t.Fatal(err)
	}
	left, err := repo.ClearPublicToken(ctx, sh.ID, owner.ID, "write")
	if err != nil || left == nil {
		t.Fatalf("ClearPublicToken: %v %v", left, err)
	}
	if left.ReadToken == nil || *left.ReadToken != r {
		t.Errorf("an unrelated read link was renewed: %v", left.ReadToken)
	}
	gone, err := repo.ClearPublicToken(ctx, sh.ID, owner.ID, "read")
	if err != nil || gone != nil {
		t.Fatalf("clearing the last link: %v %v", gone, err)
	}
	if _, err := repo.FindByID(ctx, sh.ID); !errors.Is(err, repository.ErrNotFound) {
		t.Errorf("empty public share lingers")
	}
}

func TestUpsertPublicLink_ClearsLegacyTokenColumn(t *testing.T) {
	ctx := context.Background()
	owner := createTestUser(t)
	root := createTestSyncRoot(t, owner.ID)
	repo := shareRepo(t)

	old := "legacy-" + uuid.NewString()
	liveDir(t, ctx, owner.ID, root.ID, "/dir")
	sh, err := repo.Create(ctx, &model.Share{
		UserID: owner.ID, SyncRootID: &root.ID, Path: "/dir", ShareType: model.ShareTypePublic,
		Token: &old, ReadToken: &old,
	})
	if err != nil {
		t.Fatal(err)
	}
	up, err := repo.UpsertPublicLink(ctx, sh.ID, owner.ID, repository.PublicLinkParams{Write: true, NewToken: "n-" + uuid.NewString()})
	if err != nil {
		t.Fatal(err)
	}
	if up.Token != nil {
		t.Errorf("legacy token survived a link change: %v", *up.Token)
	}
	set, err := repo.SetPublicToken(ctx, sh.ID, owner.ID, "read", "r-"+uuid.NewString(), nil)
	if err != nil {
		t.Fatal(err)
	}
	if set.Token != nil {
		t.Errorf("legacy token survived SetPublicToken: %v", *set.Token)
	}
}
