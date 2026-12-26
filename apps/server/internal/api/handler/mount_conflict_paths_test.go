package handler

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"
	"time"
)

// No answer to a recipient names a path of the owner: not the shared file's
// copy, which lies outside the share path, and not the event after a resolve.
func TestMountConflicts_AnswersCarryNoOwnerPaths(t *testing.T) {
	m := newMoveRig(t)
	owner := &userAndClaims{UserID: m.claims.UserID, Claims: m.claims}
	bob := makeUser(t, m.env, "leak_bob")
	m.put(t, "/ownerdir/shared/a.txt")
	m.serve(t, m.env.handler.UploadFile, "PUT", "path=/ownerdir/shared/a.txt", "a second version")
	m.env.drainOutbox(t)
	list, err := m.env.conflicts.ListOpenConflicts(context.Background(), m.claims.UserID, m.root)
	if err != nil || len(list) != 1 {
		t.Fatalf("conflicts: %d %v", len(list), err)
	}
	fileGrant := createUserShare(t, m.env, owner, bob, m.root, "/ownerdir/shared/a.txt", false)
	dirGrant := createUserShare(t, m.env, owner, bob, m.root, "/ownerdir/shared", true)

	call := func(h http.HandlerFunc, grant string) string {
		r := reqWithClaims("POST", "/x", nil, bob.Claims)
		w, _ := fetch(h, withURLParams(r, "shareID", grant, "conflictID", list[0].ID.String()))
		if w.Code >= 300 {
			t.Fatalf("%d %s", w.Code, w.Body)
		}
		return w.Body.String()
	}
	for name, h := range map[string]http.HandlerFunc{
		"list":     m.env.shareH.MountConflicts,
		"versions": m.env.shareH.MountConflictVersions,
	} {
		body := call(h, fileGrant.String())
		if strings.Contains(body, "ownerdir") || !strings.Contains(body, `"conflict_path":"/a.conflict-`) {
			t.Errorf("file share %s: %s", name, body)
		}
	}

	events, cleanup := captureEvents(t, m.env.hub, bob.UserID)
	defer cleanup()
	call(m.env.shareH.ResolveMountConflict, dirGrant.String())
	ev := waitForEvent(t, events, "conflict_resolved", 2*time.Second)
	raw, err := json.Marshal(ev.Data)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(raw), "ownerdir") || !strings.Contains(string(raw), `"/a.txt"`) {
		t.Errorf("event for the recipient: %s", raw)
	}
}
