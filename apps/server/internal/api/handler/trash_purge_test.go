package handler

import (
	"context"
	"io/fs"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"

	"privasync/server/internal/model"
)

// A purge right after the delete must not run ahead of the move into the trash.
func TestPurgeTrashBeforeTheFileReachedIt(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root_"+uniqueSuffix())
	seedFile(t, env, claims, root, "/x.txt", "purge me")
	env.drainOutbox(t)
	ctx := context.Background()

	r := reqWithClaims(http.MethodDelete, "/files?path=/x.txt", nil, claims)
	r = withURLParams(r, "rootID", root.ID.String())
	env.handler.DeleteFile(httptest.NewRecorder(), r)
	trashed, err := env.trash.ListTrash(ctx, root.ID)
	if err != nil || len(trashed) != 1 {
		t.Fatalf("trash = %v, %v", trashed, err)
	}

	id := trashed[0].ID.String()
	r = reqWithClaims(http.MethodDelete, "/trash/"+id, nil, claims)
	r = withURLParams(r, "rootID", root.ID.String(), "fileID", id)
	w := httptest.NewRecorder()
	env.handler.PurgeTrash(w, r)
	if w.Code != http.StatusNoContent {
		t.Fatalf("status = %d; body=%s", w.Code, w.Body.String())
	}
	env.drainOutbox(t)

	left := 0
	_ = filepath.WalkDir(filepath.Join(env.storDir, claims.UserID.String(), root.ID.String()),
		func(_ string, d fs.DirEntry, err error) error {
			if err == nil && !d.IsDir() && d.Name() == "x.txt" {
				left++
			}
			return nil
		})
	if left != 0 {
		t.Errorf("%d copies left on disk", left)
	}
	var u model.User
	if err := env.pool.QueryRow(ctx, `SELECT used_bytes, trash_bytes FROM users WHERE id = $1`, claims.UserID).
		Scan(&u.UsedBytes, &u.TrashBytes); err != nil {
		t.Fatal(err)
	}
	if u.UsedBytes != 0 || u.TrashBytes != 0 {
		t.Errorf("used/trash = %d/%d, want 0/0", u.UsedBytes, u.TrashBytes)
	}
}
