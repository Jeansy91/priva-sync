package handler

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"privasync/server/internal/model"
)

type singleLinkResp struct {
	ID                string  `json:"id"`
	ReadToken         string  `json:"read_token"`
	WriteToken        string  `json:"write_token"`
	ReadExpiresAt     *string `json:"read_expires_at"`
	WriteExpiresAt    *string `json:"write_expires_at"`
	PasswordProtected bool    `json:"password_protected"`
}

func (r singleLinkResp) token() string {
	if r.WriteToken != "" {
		return r.WriteToken
	}
	return r.ReadToken
}

// putPublicLink sends the raw body map so tests can omit or null "password".
func putPublicLink(t *testing.T, env *testEnv, owner *userAndClaims, rootID uuid.UUID, body map[string]any) (int, singleLinkResp, string) {
	t.Helper()
	b, _ := json.Marshal(body)
	r := reqWithClaims(http.MethodPut, "/api/v1/sync-roots/"+rootID.String()+"/public-link", bytes.NewReader(b), owner.Claims)
	r = withURLParams(r, "rootID", rootID.String())
	w := httptest.NewRecorder()
	env.shareH.UpsertPublicLink(w, r)
	var resp singleLinkResp
	_ = json.Unmarshal(w.Body.Bytes(), &resp)
	return w.Code, resp, w.Body.String()
}

func deletePublicLinkAll(t *testing.T, env *testEnv, owner *userAndClaims, rootID uuid.UUID, path string) int {
	t.Helper()
	r := reqWithClaims(http.MethodDelete, "/api/v1/sync-roots/"+rootID.String()+"/public-link?path="+path, nil, owner.Claims)
	r = withURLParams(r, "rootID", rootID.String())
	w := httptest.NewRecorder()
	env.shareH.DeletePublicLinkAll(w, r)
	return w.Code
}

func anonGet(env *testEnv, h func(http.ResponseWriter, *http.Request), suffix, token string, cookies ...*http.Cookie) *httptest.ResponseRecorder {
	r := httptest.NewRequest(http.MethodGet, "/api/v1/public/shares/"+token+suffix, nil)
	for _, c := range cookies {
		r.AddCookie(c)
	}
	r = withURLParams(r, "token", token)
	w := httptest.NewRecorder()
	h(w, r)
	return w
}

func unlock(env *testEnv, token, password string) *httptest.ResponseRecorder {
	b, _ := json.Marshal(map[string]string{"password": password})
	r := httptest.NewRequest(http.MethodPost, "/api/v1/public/shares/"+token+"/unlock", bytes.NewReader(b))
	r = withURLParams(r, "token", token)
	w := httptest.NewRecorder()
	env.shareH.PublicShareUnlock(w, r)
	return w
}

func errCode(w *httptest.ResponseRecorder) string {
	var e struct {
		Code  string `json:"code"`
		Error struct {
			Code string `json:"code"`
		} `json:"error"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &e)
	if e.Code != "" {
		return e.Code
	}
	return e.Error.Code
}

func singleLinkSetup(t *testing.T) (*testEnv, *userAndClaims, uuid.UUID) {
	env := newTestEnv(t)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "sl_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/dir/a.txt", []byte("x"))
	return env, alice, root.ID
}

func TestUpsertPublicLink_CreateReadThenSwitchRole(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	code, r1, body := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false, "expires_at": nil})
	if code != 200 || r1.ReadToken == "" || r1.WriteToken != "" || r1.PasswordProtected {
		t.Fatalf("create read: %d %s", code, body)
	}
	if publicEntriesStatus(t, env, r1.ReadToken) != 200 {
		t.Fatal("read link should work")
	}
	code, r2, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": true, "expires_at": nil})
	if code != 200 || r2.WriteToken == "" || r2.ReadToken != "" {
		t.Fatalf("switch to write: %d %+v", code, r2)
	}
	if r2.ID != r1.ID {
		t.Fatal("aggregate must be reused")
	}
	if publicEntriesStatus(t, env, r1.ReadToken) != http.StatusNotFound {
		t.Fatal("old read token must stop working")
	}
	if publicEntriesStatus(t, env, r2.WriteToken) != 200 {
		t.Fatal("write link should work")
	}
	// Switching back keeps exactly one live token again.
	_, r3, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false})
	if r3.ReadToken == "" || r3.WriteToken != "" {
		t.Fatalf("expected only read token: %+v", r3)
	}
}

func TestUpsertPublicLink_ExpiryUpdateKeepsToken(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, r1, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false})
	exp := time.Now().Add(48 * time.Hour).UTC().Format(time.RFC3339)
	code, r2, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false, "expires_at": exp})
	if code != 200 || r2.ReadToken != r1.ReadToken || r2.ReadExpiresAt == nil {
		t.Fatalf("expiry set must keep token: %d %+v", code, r2)
	}
	past := time.Now().Add(-time.Hour).UTC().Format(time.RFC3339)
	_, _, _ = putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false, "expires_at": past})
	if publicEntriesStatus(t, env, r1.ReadToken) != http.StatusGone {
		t.Fatal("expected 410 after expiry in the past")
	}
	_, r4, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false, "expires_at": nil})
	if r4.ReadToken != r1.ReadToken || r4.ReadExpiresAt != nil || publicEntriesStatus(t, env, r1.ReadToken) != 200 {
		t.Fatal("clearing expiry must keep token and reopen link")
	}
	if c, _, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "expires_at": "garbage"}); c != 400 {
		t.Fatalf("bad expiry: %d", c)
	}
}

func TestUpsertPublicLink_FileWriteRejected(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	if c, _, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir/a.txt", "can_write": true}); c != 400 {
		t.Fatalf("file+write: %d", c)
	}
	if c, _, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir/a.txt", "can_write": false}); c != 200 {
		t.Fatalf("file+read: %d", c)
	}
}

func TestUpsertPublicLink_PasswordLength(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	for _, pw := range []string{"short", strings.Repeat("x", 257)} {
		code, _, body := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": pw})
		if code != 400 || !strings.Contains(body, ErrSharePasswordLength) {
			t.Fatalf("pw len %d: %d %s", len(pw), code, body)
		}
	}
}

func TestPublicLinkUnlock_PerTokenFailureLimit(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, link, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "secret-pw"})
	tok := link.ReadToken

	for i := 0; i < unlockMaxFailures; i++ {
		b, _ := json.Marshal(map[string]string{"password": "wrong-pw"})
		r := httptest.NewRequest(http.MethodPost, "/api/v1/public/shares/"+tok+"/unlock", bytes.NewReader(b))
		r.RemoteAddr = "198.51.100." + strconv.Itoa(i+1) + ":4000" // different client each time
		r = withURLParams(r, "token", tok)
		w := httptest.NewRecorder()
		env.shareH.PublicShareUnlock(w, r)
		if w.Code != 401 {
			t.Fatalf("attempt %d: %d", i, w.Code)
		}
	}
	w := unlock(env, tok, "secret-pw")
	if w.Code != http.StatusTooManyRequests || errCode(w) != ErrTooManyAttempts {
		t.Fatalf("after limit: %d %s", w.Code, w.Body.String())
	}
}

func TestPublicLinkPassword_FullFlow(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	code, link, body := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "secret-pw"})
	if code != 200 || !link.PasswordProtected {
		t.Fatalf("set password: %d %s", code, body)
	}
	if strings.Contains(body, "argon2") || strings.Contains(body, "password_hash") {
		t.Fatal("hash leaked in owner response")
	}
	tok := link.ReadToken

	for name, h := range map[string]func(http.ResponseWriter, *http.Request){
		"": env.shareH.PublicShare, "/entries": env.shareH.PublicShareEntries, "/download": env.shareH.PublicShareDownload,
	} {
		w := anonGet(env, h, name, tok)
		if w.Code != 401 || errCode(w) != ErrSharePasswordRequired {
			t.Fatalf("%q without cookie: %d %s", name, w.Code, w.Body.String())
		}
	}

	if w := unlock(env, tok, "wrong-pw"); w.Code != 401 || errCode(w) != ErrSharePasswordInvalid {
		t.Fatalf("wrong pw: %d %s", w.Code, w.Body.String())
	}
	if w := unlock(env, "nope-token", "x"); w.Code != 404 {
		t.Fatalf("unknown token: %d", w.Code)
	}

	w := unlock(env, tok, "secret-pw")
	if w.Code != 204 {
		t.Fatalf("unlock: %d %s", w.Code, w.Body.String())
	}
	cookies := w.Result().Cookies()
	if len(cookies) != 1 {
		t.Fatalf("cookies: %d", len(cookies))
	}
	c := cookies[0]
	if !strings.HasPrefix(c.Name, "psu_") || len(c.Name) != 20 || c.Path != "/api/v1/public/shares/"+tok ||
		!c.HttpOnly || c.SameSite != http.SameSiteLaxMode || c.MaxAge != 12*3600 {
		t.Fatalf("cookie attrs: %+v", c)
	}

	if w := anonGet(env, env.shareH.PublicShareEntries, "/entries", tok, c); w.Code != 200 {
		t.Fatalf("entries with cookie: %d", w.Code)
	}
	if w := anonGet(env, env.shareH.PublicShare, "", tok, c); w.Code != 200 || strings.Contains(w.Body.String(), "password_hash") {
		t.Fatalf("share with cookie: %d %s", w.Code, w.Body.String())
	}
	if w := anonGet(env, env.shareH.PublicShareDownload, "/download", tok, c); w.Code != 200 {
		t.Fatalf("download with cookie: %d", w.Code)
	}
	// Tampered cookie is rejected.
	bad := *c
	bad.Value = c.Value[:len(c.Value)-2] + "xx"
	if w := anonGet(env, env.shareH.PublicShareEntries, "/entries", tok, &bad); w.Code != 401 {
		t.Fatalf("tampered cookie: %d", w.Code)
	}

	// Omitting "password" keeps it (and the token), so the cookie still works.
	_, same, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir"})
	if !same.PasswordProtected || same.ReadToken != tok {
		t.Fatalf("absent password must keep: %+v", same)
	}
	if w := anonGet(env, env.shareH.PublicShareEntries, "/entries", tok, c); w.Code != 200 {
		t.Fatalf("cookie after unrelated update: %d", w.Code)
	}

	// Changing the password invalidates the old cookie.
	putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "other-pw-1"})
	if w := anonGet(env, env.shareH.PublicShareEntries, "/entries", tok, c); w.Code != 401 {
		t.Fatalf("old cookie after password change: %d", w.Code)
	}

	// Expired check precedes the password check.
	past := time.Now().Add(-time.Hour).UTC().Format(time.RFC3339)
	putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "expires_at": past})
	if w := anonGet(env, env.shareH.PublicShareEntries, "/entries", tok); w.Code != 410 {
		t.Fatalf("expired+password: %d", w.Code)
	}
	putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "expires_at": nil})

	// Removing the password (null) opens the link again; "" does too.
	_, rm, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": nil})
	if rm.PasswordProtected {
		t.Fatal("password_protected should be false")
	}
	if w := anonGet(env, env.shareH.PublicShareEntries, "/entries", tok); w.Code != 200 {
		t.Fatalf("open after removal: %d", w.Code)
	}
	if w := unlock(env, tok, ""); w.Code != 204 {
		t.Fatalf("unlock without password set: %d", w.Code)
	}
	putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "again-pw-1"})
	_, rm2, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": ""})
	if rm2.PasswordProtected {
		t.Fatal("empty string must remove password")
	}
}

func TestPublicLinkPassword_ListingFlagAndDelete(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, link, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "secret-pw"})

	list := func() map[string][]map[string]any {
		r := reqWithClaims(http.MethodGet, "/api/v1/sync-roots/"+root.String()+"/shares", nil, alice.Claims)
		r = withURLParams(r, "rootID", root.String())
		w := httptest.NewRecorder()
		env.shareH.ListSharesByRoot(w, r)
		if strings.Contains(w.Body.String(), "argon2") {
			t.Fatal("hash leaked in listing")
		}
		var out map[string][]map[string]any
		_ = json.Unmarshal(w.Body.Bytes(), &out)
		return out
	}
	if e := list()["/dir"]; len(e) != 1 || e[0]["password_protected"] != true {
		t.Fatalf("listing: %+v", e)
	}
	putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": nil})
	if e := list()["/dir"]; len(e) != 1 || e[0]["password_protected"] != false {
		t.Fatalf("listing after removal: %+v", e)
	}

	if c := deletePublicLinkAll(t, env, alice, root, "/dir"); c != 204 {
		t.Fatalf("delete: %d", c)
	}
	if publicEntriesStatus(t, env, link.ReadToken) != 404 {
		t.Fatal("link must be gone")
	}
	if len(list()["/dir"]) != 0 {
		t.Fatal("listing must be empty")
	}
	if c := deletePublicLinkAll(t, env, alice, root, "/dir"); c != 204 {
		t.Fatalf("idempotent delete: %d", c)
	}
}

func publicEntriesBody(t *testing.T, env *testEnv, token string) map[string]any {
	t.Helper()
	w := anonGet(env, env.shareH.PublicShareEntries, "/entries", token)
	if w.Code != 200 {
		t.Fatalf("entries: %d %s", w.Code, w.Body.String())
	}
	var m map[string]any
	if err := json.Unmarshal(w.Body.Bytes(), &m); err != nil {
		t.Fatal(err)
	}
	return m
}

func TestPublicShareEntries_NameAndExpiry(t *testing.T) {
	env, alice, root := singleLinkSetup(t)

	_, dir, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false})
	m := publicEntriesBody(t, env, dir.ReadToken)
	if m["name"] != "dir" {
		t.Fatalf("dir name: %v", m["name"])
	}
	if v, ok := m["expires_at"]; ok && v != nil {
		t.Fatalf("expires_at must be empty without expiry: %v", v)
	}
	if _, leaked := m["user_id"]; leaked {
		t.Fatal("owner data must not be exposed")
	}

	_, file, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir/a.txt", "can_write": false})
	if m := publicEntriesBody(t, env, file.ReadToken); m["name"] != "a.txt" {
		t.Fatalf("file name: %v", m["name"])
	}

	want := time.Now().Add(48 * time.Hour).UTC().Truncate(time.Second)
	putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": false, "expires_at": want.Format(time.RFC3339)})
	m = publicEntriesBody(t, env, dir.ReadToken)
	s, _ := m["expires_at"].(string)
	got, err := time.Parse(time.RFC3339, s)
	if err != nil || !got.Equal(want) {
		t.Fatalf("expires_at = %q, want %v", s, want)
	}
}

func TestPublicLinkExpiry_AggregateWinsWhenEarlier(t *testing.T) {
	early := time.Now().Add(time.Hour)
	late := early.Add(24 * time.Hour)
	wt := "w-token"
	share := &model.Share{ExpiresAt: &early, ReadExpiresAt: &late, WriteExpiresAt: &late, WriteToken: &wt}
	for _, tok := range []string{"r-token", wt} {
		if got := publicLinkExpiry(share, tok); got == nil || !got.Equal(early) {
			t.Fatalf("token %s: aggregate should win, got %v", tok, got)
		}
	}
	share.ExpiresAt = &late
	share.ReadExpiresAt = &early
	if got := publicLinkExpiry(share, "r-token"); got == nil || !got.Equal(early) {
		t.Fatalf("per-link should win, got %v", got)
	}
	if got := publicLinkExpiry(share, wt); got == nil || !got.Equal(late) {
		t.Fatalf("write token uses write expiry/aggregate, got %v", got)
	}
	if publicLinkExpiry(&model.Share{}, "x") != nil {
		t.Fatal("no expiry expected")
	}
}

func TestPublicLink_RevokedLegacyTokenStopsResolving(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	created := createPublicShare(t, env, alice, root, "/dir")
	old := created.Token
	if old == "" {
		t.Fatal("expected legacy token on created share")
	}
	if publicEntriesStatus(t, env, old) != 200 {
		t.Fatal("fresh link should work")
	}
	if c, _, body := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "can_write": true}); c != 200 {
		t.Fatalf("switch to write: %d %s", c, body)
	}
	if w := anonGet(env, env.shareH.PublicShare, "", old); w.Code != http.StatusNotFound {
		t.Fatalf("revoked token: status %d", w.Code)
	}
}
