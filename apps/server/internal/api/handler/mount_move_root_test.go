package handler

import (
	"context"
	"net/http"
	"testing"
)

func TestMoveMountFile_OntoShareRootIsRefused(t *testing.T) {
	env := newTestEnv(t)
	shareID, rootID, giverPath, bob := writableMountWithFile(t, env, "/sub/a.txt")
	env.drainOutbox(t)

	cases := []struct{ name, from, to, ifMatch string }{
		{"file", "/sub/a.txt", "/", ""},
		{"file with version", "/sub/a.txt", "/", "0"},
		{"folder", "/sub", "/", ""},
		{"empty destination", "/sub/a.txt", "", ""},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			body := `{"op":"move","from":"` + c.from + `","to":"` + c.to + `"}`
			w := mountCall(env, env.shareH.MoveMountFile, http.MethodPatch, shareID.String(), "", body, bob, c.ifMatch)
			wantRefusal(t, w, http.StatusForbidden, ErrMountRootLocked)
		})
	}

	ctx := context.Background()
	var conflicts, outside, queued int
	if err := env.pool.QueryRow(ctx, `
		SELECT (SELECT count(*) FROM conflicts c JOIN files f ON f.id = c.file_id WHERE f.sync_root_id = $1),
		       (SELECT count(*) FROM files WHERE sync_root_id = $1 AND path <> '/2024' AND path NOT LIKE '/2024/%'),
		       (SELECT count(*) FROM outbox WHERE done_at IS NULL AND starts_with(kind, 'storage_'))`,
		rootID).Scan(&conflicts, &outside, &queued); err != nil {
		t.Fatal(err)
	}
	if conflicts != 0 || outside != 0 || queued != 0 {
		t.Errorf("conflicts/outside/queued = %d/%d/%d, want none", conflicts, outside, queued)
	}
	if _, err := env.files.FindByPath(ctx, rootID, giverPath); err != nil {
		t.Errorf("source moved: %v", err)
	}
}
