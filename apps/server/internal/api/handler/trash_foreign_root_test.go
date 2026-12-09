package handler

import (
	"io/fs"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"testing"
)

// Purge/restore must only act on trashed rows of the root named in the URL.
func TestPurgeAndRestoreTrash_RejectForeignRootID(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	rootA := createTestSyncRoot(t, env, claims.UserID, "rootA")
	rootB := createTestSyncRoot(t, env, claims.UserID, "rootB")
	fileID := trashFile(t, env, claims, rootB, "/x.txt")

	r := reqWithClaims(http.MethodDelete, "/sync-roots/"+rootA.ID.String()+"/trash/"+fileID.String(), nil, claims)
	r = withURLParams(r, "rootID", rootA.ID.String(), "fileID", fileID.String())
	w := httptest.NewRecorder()
	env.handler.PurgeTrash(w, r)
	if w.Code != http.StatusNotFound {
		t.Fatalf("purge with foreign root: status = %d, want 404; body=%s", w.Code, w.Body.String())
	}

	r = reqWithClaims(http.MethodPost, "/sync-roots/"+rootA.ID.String()+"/trash/"+fileID.String()+"/restore", nil, claims)
	r = withURLParams(r, "rootID", rootA.ID.String(), "fileID", fileID.String())
	w = httptest.NewRecorder()
	env.handler.RestoreTrash(w, r)
	if w.Code != http.StatusNotFound {
		t.Fatalf("restore with foreign root: status = %d, want 404; body=%s", w.Code, w.Body.String())
	}

	remaining, err := env.trash.ListTrash(t.Context(), rootB.ID)
	if err != nil || len(remaining) != 1 {
		t.Fatalf("trash of root B must be untouched: n=%d err=%v", len(remaining), err)
	}
	trashDir := filepath.Join(env.storDir, claims.UserID.String(), rootB.ID.String(), ".trash")
	n := 0
	_ = filepath.WalkDir(trashDir, func(_ string, d fs.DirEntry, err error) error {
		if err == nil && !d.IsDir() {
			n++
		}
		return nil
	})
	if n != 1 {
		t.Errorf("blob in root B trash must remain, found %d", n)
	}
}
