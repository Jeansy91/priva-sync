package handler

import (
	"bytes"
	"context"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// A name filling a whole path segment leaves no room for a staging suffix; the
// upload must cope, and one byte more is a client error.
func TestUploadFile_LongNames(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "long")

	upload := func(name string) *httptest.ResponseRecorder {
		r := reqWithClaims(http.MethodPut,
			"/sync-roots/"+root.ID.String()+"/files?path="+url.QueryEscape("/"+name),
			bytes.NewReader([]byte("content")), claims)
		w := httptest.NewRecorder()
		env.handler.UploadFile(w, withURLParams(r, "rootID", root.ID.String()))
		return w
	}

	for _, n := range []int{245, 255} {
		name := strings.Repeat("a", n)
		if w := upload(name); w.Code != http.StatusOK {
			t.Fatalf("%d bytes: status %d body=%s", n, w.Code, w.Body.String())
		}
		env.drainOutbox(t)
		if _, err := os.Stat(filepath.Join(env.storDir, claims.UserID.String(), root.ID.String(), name)); err != nil {
			t.Fatalf("%d bytes: not on disk: %v", n, err)
		}
		if _, err := env.files.FindByPath(context.Background(), root.ID, "/"+name); err != nil {
			t.Fatalf("%d bytes: no row: %v", n, err)
		}
	}

	if w := upload(strings.Repeat("a", 256)); w.Code != http.StatusBadRequest {
		t.Fatalf("256 bytes: status %d, want 400", w.Code)
	}
}
