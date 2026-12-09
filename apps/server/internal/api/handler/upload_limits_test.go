package handler

import (
	"bytes"
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"sync"
	"testing"
)

// Parallel inits must not all squeeze past the session limit.
func TestInitUpload_ParallelInitsRespectSessionLimit(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root_"+uniqueSuffix())

	const attempts = maxOpenUploadSessions * 2
	var wg sync.WaitGroup
	codes := make([]int, attempts)
	for i := 0; i < attempts; i++ {
		wg.Add(1)
		go func(i int) {
			defer wg.Done()
			body := bytes.NewBufferString(fmt.Sprintf(`{"path":"/p%d.txt","total_size":5}`, i))
			r := reqWithClaims(http.MethodPost, "/sync-roots/"+root.ID.String()+"/uploads", body, claims)
			r = withURLParams(r, "rootID", root.ID.String())
			w := httptest.NewRecorder()
			env.uploadH.InitUpload(w, r)
			codes[i] = w.Code
		}(i)
	}
	wg.Wait()

	created, limited := 0, 0
	for _, c := range codes {
		switch c {
		case http.StatusCreated:
			created++
		case http.StatusTooManyRequests:
			limited++
		default:
			t.Fatalf("unexpected status %d", c)
		}
	}
	if created != maxOpenUploadSessions || limited != attempts-maxOpenUploadSessions {
		t.Fatalf("created=%d limited=%d, want exactly %d sessions", created, limited, maxOpenUploadSessions)
	}
}

// Sessions past their expiry that were not swept yet still hold chunk files
// on disk, so they keep counting against the limit.
func TestInitUpload_ExpiredUnsweptSessionsStillCount(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root_"+uniqueSuffix())

	for i := 0; i < maxOpenUploadSessions; i++ {
		body := bytes.NewBufferString(fmt.Sprintf(`{"path":"/e%d.txt","total_size":5}`, i))
		r := reqWithClaims(http.MethodPost, "/sync-roots/"+root.ID.String()+"/uploads", body, claims)
		r = withURLParams(r, "rootID", root.ID.String())
		w := httptest.NewRecorder()
		env.uploadH.InitUpload(w, r)
		if w.Code != http.StatusCreated {
			t.Fatalf("session %d: status %d body=%s", i, w.Code, w.Body.String())
		}
	}
	if _, err := env.pool.Exec(context.Background(),
		`UPDATE upload_sessions SET expires_at = NOW() - INTERVAL '1 hour' WHERE user_id = $1`,
		claims.UserID); err != nil {
		t.Fatalf("expire sessions: %v", err)
	}

	r := reqWithClaims(http.MethodPost, "/sync-roots/"+root.ID.String()+"/uploads",
		bytes.NewBufferString(`{"path":"/late.txt","total_size":5}`), claims)
	r = withURLParams(r, "rootID", root.ID.String())
	w := httptest.NewRecorder()
	env.uploadH.InitUpload(w, r)
	if w.Code != http.StatusTooManyRequests {
		t.Fatalf("status = %d, want 429; body=%s", w.Code, w.Body.String())
	}
}
