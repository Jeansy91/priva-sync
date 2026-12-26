package handler

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"testing"

	"privasync/server/internal/repository"
)

func TestDeleteMountFolder(t *testing.T) {
	env := newTestEnv(t)
	shareID, rootID, giverPath, bob := writableMountWithFile(t, env, "/sub/a.txt")
	env.drainOutbox(t)
	ctx := context.Background()

	w := mountCall(env, env.shareH.DeleteMountFile, http.MethodDelete, shareID.String(), "?path=/sub", "", bob, "")
	if w.Code != http.StatusNoContent {
		t.Fatalf("status = %d; body=%s", w.Code, w.Body.String())
	}
	env.drainOutbox(t) // fails on a trash entry that cannot run

	for _, p := range []string{"/2024/sub", giverPath} {
		if _, err := env.files.FindByPath(ctx, rootID, p); !errors.Is(err, repository.ErrNotFound) {
			t.Errorf("%s still live: %v", p, err)
		}
	}
	trashed, err := env.trash.ListTrash(ctx, rootID)
	if err != nil || len(trashed) != 1 || trashed[0].Path != giverPath || trashed[0].IsDir {
		t.Fatalf("trash = %+v, %v; want the file", trashed, err)
	}
}

func TestDeleteMountFile_ChecksIfMatch(t *testing.T) {
	env := newTestEnv(t)
	shareID, rootID, giverPath, bob := writableMountWithFile(t, env, "/a.txt")
	env.drainOutbox(t)

	w := mountCall(env, env.shareH.DeleteMountFile, http.MethodDelete, shareID.String(), "?path=/a.txt", "", bob, "99")
	if w.Code != http.StatusConflict {
		t.Fatalf("status = %d, want 409; body=%s", w.Code, w.Body.String())
	}
	var body struct {
		ServerVersion *int64 `json:"server_version"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil || body.ServerVersion == nil {
		t.Fatalf("body = %s", w.Body.String())
	}
	if _, err := env.files.FindByPath(context.Background(), rootID, giverPath); err != nil {
		t.Fatalf("file gone despite the conflict: %v", err)
	}
}
