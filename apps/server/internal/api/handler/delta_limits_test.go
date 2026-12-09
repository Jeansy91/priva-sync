package handler

import (
	"bytes"
	"context"
	"encoding/hex"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"

	"lukechampine.com/blake3"
)

// The JSON plan is capped far below the upload maximum.
func TestDeltaApply_BodyOverCapIsRejected(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root1")
	_, _ = seedBigFile(t, env, claims, root, "/big.bin")
	env.deltaH.maxBody = 4096

	w := postDeltaApply(env, claims, root.ID.String(),
		`{"path":"/big.bin","expected_hash":"ab","ops":[{"data":"`+strings.Repeat("A", 8192)+`"}]}`)
	if w.Code != http.StatusRequestEntityTooLarge {
		t.Fatalf("status = %d, want 413; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrDeltaTooLarge)
}

func TestDeltaApply_TooManyOpsIsRejected(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root1")
	_, _ = seedBigFile(t, env, claims, root, "/big.bin")
	env.deltaH.maxOps = 3

	op := `{"copy":{"offset":0,"length":1}}`
	body := applyBody("/big.bin", "ab", "["+strings.Repeat(op+",", 3)+op+"]")
	w := postDeltaApply(env, claims, root.ID.String(), body)
	if w.Code != http.StatusUnprocessableEntity {
		t.Fatalf("status = %d, want 422; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrDeltaTooLarge)
}

// A plan whose result does not fit the quota headroom is refused before any
// byte is rebuilt, so no staging file appears.
func TestDeltaApply_TargetOverQuotaHeadroomIsRejectedBeforeReconstruction(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root1")
	old, base := seedBigFile(t, env, claims, root, "/big.bin")

	u, err := env.users.FindByID(context.Background(), claims.UserID)
	if err != nil {
		t.Fatalf("find user: %v", err)
	}
	if _, err := env.pool.Exec(context.Background(),
		`UPDATE users SET quota_bytes = $2 WHERE id = $1`,
		claims.UserID, u.UsedBytes+u.TrashBytes+1024); err != nil {
		t.Fatalf("set quota: %v", err)
	}

	one := `{"copy":{"offset":0,"length":` + strconv.Itoa(len(old)) + `}}`
	sum := blake3.Sum256(old)
	body := applyBody("/big.bin", hex.EncodeToString(sum[:]), `[`+one+`,`+one+`]`)
	r := reqWithClaims(http.MethodPost, "/sync-roots/"+root.ID.String()+"/files/delta/apply", bytes.NewReader([]byte(body)), claims)
	r = withURLParams(r, "rootID", root.ID.String())
	r.Header.Set("If-Match", strconv.FormatInt(base.ServerVersion, 10))
	w := httptest.NewRecorder()
	env.deltaH.DeltaApply(w, r)
	if w.Code != http.StatusInsufficientStorage {
		t.Fatalf("status = %d, want 507; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrQuotaExceeded)
}

func TestDeltaApply_ConcurrencyPerUserIsLimited(t *testing.T) {
	env := newTestEnv(t)
	claims := createTestUser(t, env)
	root := createTestSyncRoot(t, env, claims.UserID, "root1")

	for i := 0; i < deltaMaxConcurrentPerUser; i++ {
		if !env.deltaH.acquire(claims.UserID) {
			t.Fatalf("slot %d must be available", i)
		}
	}
	w := postDeltaApply(env, claims, root.ID.String(), `{"path":"/x","expected_hash":"ab","ops":[]}`)
	if w.Code != http.StatusTooManyRequests {
		t.Fatalf("status = %d, want 429; body=%s", w.Code, w.Body.String())
	}
	assertCode(t, w, ErrDeltaBusy)

	env.deltaH.release(claims.UserID)
	w = postDeltaApply(env, claims, root.ID.String(), `{"path":"/x","expected_hash":"ab","ops":[]}`)
	if w.Code == http.StatusTooManyRequests {
		t.Fatalf("slot must be free again after release")
	}
}
