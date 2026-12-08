package handler

import (
	"net/http"
	"testing"
	"time"
)

// A file grant may not be kept alive past its absolute lifetime, even when
// its sliding expiry still lies in the future.
func TestDownloadToken_FileGrantHasAbsoluteLifetime(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root1")
	uploadHelper(t, env, claims, root, "/f.txt", "hello", nil)

	token := mintDownloadToken(claims.UserID, root.ID, "/f.txt")
	if w := serveDownloadToken(t, env, token, ""); w.Code != http.StatusOK {
		t.Fatalf("fresh token: status %d body=%s", w.Code, w.Body.String())
	}

	downloadTokensMu.Lock()
	g := downloadTokens[token]
	g.MintedAt = time.Now().Add(-fileDownloadResumeWindow - time.Minute)
	g.ExpiresAt = time.Now().Add(time.Hour)
	downloadTokens[token] = g
	downloadTokensMu.Unlock()

	if w := serveDownloadToken(t, env, token, ""); w.Code != http.StatusNotFound {
		t.Fatalf("aged token: status %d, want 404", w.Code)
	}
}
