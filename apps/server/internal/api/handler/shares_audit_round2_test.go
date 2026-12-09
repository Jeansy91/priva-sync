package handler

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/google/uuid"

	"privasync/server/internal/officedoc"
)

// ─── #14 ─────────────────────────────────────────────────────────────────────

// The save-back token must not be signed with the secret shared with the
// document server: whoever holds that secret could otherwise write any file.
func TestOfficeCallback_TokenSignedWithDocumentServerSecretIsRejected(t *testing.T) {
	env := newTestEnv(t, testOfficeCfg)
	alice, root, _ := seedEditableOfficeDoc(t, env, "original")
	dbFile, err := env.files.FindByPath(context.Background(), root.ID, "/report.docx")
	if err != nil {
		t.Fatal(err)
	}

	forged, err := officedoc.SignCallbackToken(testOfficeCfg.JWTSecret, officedoc.CallbackClaims{
		OwnerID: alice.UserID.String(), RootID: root.ID.String(), Path: "/report.docx",
		ActorUserID: alice.UserID.String(), BaseVersion: dbFile.ServerVersion,
	})
	if err != nil {
		t.Fatal(err)
	}
	w := postOfficeCallback(t, env, forged, 2, "https://docserver.test/edited")
	if w.Code != http.StatusBadRequest {
		t.Fatalf("token signed with the document-server secret: status %d body=%s, want 400", w.Code, w.Body.String())
	}
	if got := mustDownload(t, env, alice.Claims, root.ID, "/report.docx"); string(got) != "original" {
		t.Fatalf("file was modified: %q", got)
	}
}

func TestOfficeConfig_CallbackUrlIsNotSignedWithTheSharedSecret(t *testing.T) {
	env := newTestEnv(t, testOfficeCfg)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "root_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/report.docx", []byte("x"))

	r := reqWithClaims(http.MethodGet, "/api/v1/sync-roots/"+root.ID.String()+"/files/office-config?path=/report.docx", nil, alice.Claims)
	r = withURLParams(r, "rootID", root.ID.String())
	w := httptest.NewRecorder()
	env.handler.OfficeConfig(w, r)
	if w.Code != http.StatusOK {
		t.Fatalf("office-config: %d %s", w.Code, w.Body.String())
	}
	cb, _ := decodeOfficeConfig(t, w.Body.Bytes()).Config["editorConfig"].(map[string]any)["callbackUrl"].(string)
	tok := cb[strings.Index(cb, "token=")+len("token="):]
	if _, err := officedoc.ParseCallbackToken(testOfficeCfg.JWTSecret, tok); err == nil {
		t.Errorf("callback token verifies with the shared document-server secret")
	}
	if _, err := officedoc.ParseCallbackToken(testOfficeCfg.CallbackSecret, tok); err != nil {
		t.Errorf("callback token does not verify with the callback key: %v", err)
	}
}

func TestOfficeConfig_WithoutCallbackKeyOpensViewOnly(t *testing.T) {
	cfg := testOfficeCfg
	cfg.CallbackSecret = ""
	env := newTestEnv(t, cfg)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "root_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/report.docx", []byte("x"))

	r := reqWithClaims(http.MethodGet, "/api/v1/sync-roots/"+root.ID.String()+"/files/office-config?path=/report.docx", nil, alice.Claims)
	r = withURLParams(r, "rootID", root.ID.String())
	w := httptest.NewRecorder()
	env.handler.OfficeConfig(w, r)
	if w.Code != http.StatusOK {
		t.Fatalf("office-config: %d", w.Code)
	}
	if strings.Contains(w.Body.String(), "callbackUrl") {
		t.Errorf("no callback key configured, yet a callbackUrl was handed out")
	}
}

// ─── #25 ─────────────────────────────────────────────────────────────────────

func TestPublicLinkUnlock_ParallelGuessesAreCountedBeforeTheHashCheck(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, link, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "secret-pw"})
	tok := link.ReadToken

	const attempts = 40
	var wg sync.WaitGroup
	codes := make(chan int, attempts)
	for i := 0; i < attempts; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			codes <- unlock(env, tok, "wrong-pw").Code
		}()
	}
	wg.Wait()
	close(codes)
	verified, refused := 0, 0
	for c := range codes {
		switch c {
		case http.StatusUnauthorized:
			verified++
		case http.StatusTooManyRequests:
			refused++
		default:
			t.Fatalf("unexpected status %d", c)
		}
	}
	if verified > unlockMaxFailures {
		t.Fatalf("%d password checks ran in parallel, the limit is %d", verified, unlockMaxFailures)
	}
	if verified+refused != attempts || refused == 0 {
		t.Fatalf("verified=%d refused=%d", verified, refused)
	}
}

func TestPublicLinkUnlock_LimitIsPerShareNotPerToken(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, link, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "secret-pw"})
	readTok := link.ReadToken
	writeTok := "w-" + uuid.NewString()
	if _, err := env.pool.Exec(context.Background(),
		`UPDATE shares SET write_token = $1 WHERE id::text = $2`, writeTok, link.ID); err != nil {
		t.Fatal(err)
	}

	for i := 0; i < unlockMaxFailures; i++ {
		tok := readTok
		if i%2 == 1 {
			tok = writeTok
		}
		if w := unlock(env, tok, "wrong-pw"); w.Code != http.StatusUnauthorized {
			t.Fatalf("attempt %d: %d", i, w.Code)
		}
	}
	// Both links of the share draw from the one budget.
	for _, tok := range []string{readTok, writeTok} {
		if w := unlock(env, tok, "secret-pw"); w.Code != http.StatusTooManyRequests {
			t.Fatalf("token %s after the shared limit: %d, want 429", tok, w.Code)
		}
	}
}

func TestPublicLinkUnlock_CorrectPasswordDoesNotUseUpTheBudget(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, link, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir", "password": "secret-pw"})
	for i := 0; i < unlockMaxFailures*2; i++ {
		if w := unlock(env, link.ReadToken, "secret-pw"); w.Code != http.StatusNoContent {
			t.Fatalf("legitimate unlock %d: %d", i, w.Code)
		}
	}
}

// ─── #26 / #27 ───────────────────────────────────────────────────────────────

func mintMountDownload(t *testing.T, env *testEnv, bob *userAndClaims, shareID uuid.UUID) string {
	t.Helper()
	r := reqWithClaims(http.MethodPost, "/api/v1/shared-mounts/"+shareID.String()+"/download-token", nil, bob.Claims)
	r = withURLParams(r, "shareID", shareID.String())
	w := httptest.NewRecorder()
	env.shareH.MintMountDownloadToken(w, r)
	if w.Code != http.StatusOK {
		t.Fatalf("mint: %d %s", w.Code, w.Body.String())
	}
	var resp struct {
		Token string `json:"token"`
	}
	_ = json.Unmarshal(w.Body.Bytes(), &resp)
	return resp.Token
}

func serveTokenDownload(env *testEnv, token string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(http.MethodGet, "/download/"+token, nil)
	r = withURLParams(r, "token", token)
	w := httptest.NewRecorder()
	env.handler.ServeTokenDownload(w, r)
	return w
}

func TestMountDownloadToken_StopsWorkingWhenTheGrantIsRevoked(t *testing.T) {
	env := newTestEnv(t)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	bob := makeUser(t, env, "bob_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "root_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/shared/a.txt", []byte("payload"))
	shareID := createUserShare(t, env, alice, bob, root.ID, "/shared", false)

	token := mintMountDownload(t, env, bob, shareID)
	// The file download keeps the token alive for resumption, so use it twice.
	// (A directory token is a ZIP and single-use; a file path scopes to a file.)
	dirToken := mintMountDownload(t, env, bob, shareID)
	if w := serveTokenDownload(env, dirToken); w.Code != http.StatusOK {
		t.Fatalf("download while the grant is valid: %d %s", w.Code, w.Body.String())
	}

	aggID := shareAggregateID(t, env, alice.UserID, root.ID, "/shared")
	dr := reqWithClaims(http.MethodDelete, "/api/v1/shares/"+aggID.String()+"/grants/"+bob.UserID.String(), nil, alice.Claims)
	dr = withURLParams(dr, "shareID", aggID.String(), "userID", bob.UserID.String())
	dw := httptest.NewRecorder()
	env.shareH.DeleteShareGrant(dw, dr)
	if dw.Code != http.StatusNoContent && dw.Code != http.StatusOK {
		t.Fatalf("revoke: %d %s", dw.Code, dw.Body.String())
	}

	if w := serveTokenDownload(env, token); w.Code != http.StatusNotFound {
		t.Fatalf("download token after the grant was revoked: %d, want 404", w.Code)
	}
}

func TestMountDownloadToken_StopsWorkingWhenTheGiverIsDeactivated(t *testing.T) {
	env := newTestEnv(t)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	bob := makeUser(t, env, "bob_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "root_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/shared/a.txt", []byte("payload"))
	shareID := createUserShare(t, env, alice, bob, root.ID, "/shared/a.txt", false)

	token := mintMountDownload(t, env, bob, shareID)
	if _, err := env.pool.Exec(context.Background(), `UPDATE users SET is_active = FALSE WHERE id = $1`, alice.UserID); err != nil {
		t.Fatal(err)
	}
	if w := serveTokenDownload(env, token); w.Code != http.StatusNotFound {
		t.Fatalf("download token of a deactivated giver: %d, want 404", w.Code)
	}
}

func TestMountOfficeDocumentToken_StopsWorkingWhenTheGrantIsRevoked(t *testing.T) {
	env := newTestEnv(t, testOfficeCfg)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	bob := makeUser(t, env, "bob_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "root_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/shared/report.docx", []byte("doc"))
	shareID := createUserShare(t, env, alice, bob, root.ID, "/shared", false)

	r := reqWithClaims(http.MethodGet, "/api/v1/shared-mounts/"+shareID.String()+"/files/office-config?path=/report.docx", nil, bob.Claims)
	r = withURLParams(r, "shareID", shareID.String())
	w := httptest.NewRecorder()
	env.shareH.MountOfficeConfig(w, r)
	if w.Code != http.StatusOK {
		t.Fatalf("office-config: %d %s", w.Code, w.Body.String())
	}
	docURL, _ := decodeOfficeConfig(t, w.Body.Bytes()).Config["document"].(map[string]any)["url"].(string)
	token := docURL[strings.LastIndex(docURL, "/")+1:]

	fetch := func() int {
		fr := httptest.NewRequest(http.MethodGet, "/office/documents/"+token, nil)
		fr = withURLParams(fr, "token", token)
		fw := httptest.NewRecorder()
		env.handler.ServeOfficeDocument(fw, fr)
		return fw.Code
	}
	if c := fetch(); c != http.StatusOK {
		t.Fatalf("fetch while granted: %d", c)
	}
	if _, err := env.pool.Exec(context.Background(), `DELETE FROM share_grants WHERE id = $1`, shareID); err != nil {
		t.Fatal(err)
	}
	if c := fetch(); c != http.StatusNotFound {
		t.Fatalf("fetch after the grant was removed: %d, want 404", c)
	}
}

func TestMintTokens_RecipientCannotEvictTheGiversTokens(t *testing.T) {
	giver, recipient, root := uuid.New(), uuid.New(), uuid.New()
	mount := mountGrant{GrantID: uuid.New(), RecipientID: recipient}

	giversDownload := mintDownloadToken(giver, root, "")
	giversMedia := mintMediaStreamToken(giver, root, "/a")
	giversOffice := mintOfficeDocToken(giver, root, "/a")

	// The recipient mints far more than the cap, every token naming the
	// giver's storage.
	var first [3]string
	for i := 0; i < maxTokensPerUser+20; i++ {
		d := mintDownloadToken(giver, root, "", mount)
		m := mintMediaStreamToken(giver, root, "/a", mount)
		o := mintOfficeDocToken(giver, root, "/a", mount)
		if i == 0 {
			first = [3]string{d, m, o}
		}
	}

	if _, ok := lookupDownloadToken(giversDownload); !ok {
		t.Errorf("a recipient's tokens evicted the giver's download token")
	}
	if _, ok := lookupMediaStreamToken(giversMedia); !ok {
		t.Errorf("a recipient's tokens evicted the giver's media token")
	}
	if _, ok := lookupOfficeDocToken(giversOffice); !ok {
		t.Errorf("a recipient's tokens evicted the giver's office token")
	}
	// The recipient's own oldest tokens are the ones that give way.
	if _, ok := lookupDownloadToken(first[0]); ok {
		t.Errorf("the cap is not enforced on the recipient's own download tokens")
	}
	if _, ok := lookupMediaStreamToken(first[1]); ok {
		t.Errorf("the cap is not enforced on the recipient's own media tokens")
	}
	if _, ok := lookupOfficeDocToken(first[2]); ok {
		t.Errorf("the cap is not enforced on the recipient's own office tokens")
	}
}

// ─── #28 ─────────────────────────────────────────────────────────────────────

func TestDeletePublicLink_MigratedWriteLinkDoesNotStayValidForReading(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	same := "same-" + uuid.NewString()
	var shareID uuid.UUID
	if err := env.pool.QueryRow(context.Background(), `
		INSERT INTO shares (user_id, sync_root_id, path, share_type, read_token, write_token)
		VALUES ($1, $2, '/dir', 'public', $3, $3) RETURNING id`, alice.UserID, root, same).Scan(&shareID); err != nil {
		t.Fatal(err)
	}
	if publicEntriesStatus(t, env, same) != http.StatusOK {
		t.Fatal("migrated link should work before the delete")
	}

	r := reqWithClaims(http.MethodDelete,
		"/api/v1/sync-roots/"+root.String()+"/public-links?path=/dir&kind=write", nil, alice.Claims)
	r = withURLParams(r, "rootID", root.String())
	w := httptest.NewRecorder()
	env.shareH.DeletePublicLink(w, r)
	if w.Code != http.StatusOK {
		t.Fatalf("delete write link: %d %s", w.Code, w.Body.String())
	}
	var resp publicShareResp
	_ = json.Unmarshal(w.Body.Bytes(), &resp)
	if resp.ReadToken == "" || resp.ReadToken == same || resp.WriteToken != "" {
		t.Fatalf("response must show the renewed read link: %+v", resp)
	}
	if c := publicEntriesStatus(t, env, same); c != http.StatusNotFound {
		t.Fatalf("the deleted write URL still resolves: %d", c)
	}
	if c := publicEntriesStatus(t, env, resp.ReadToken); c != http.StatusOK {
		t.Fatalf("the renewed read link does not work: %d", c)
	}
}

// ─── #29 ─────────────────────────────────────────────────────────────────────

func TestMountResponses_NeverContainTheGiversAbsolutePath(t *testing.T) {
	env := newTestEnv(t)
	alice := makeUser(t, env, "alice_"+uniqueSuffix())
	bob := makeUser(t, env, "bob_"+uniqueSuffix())
	root := createTestSyncRoot(t, env, alice.UserID, "root_"+uniqueSuffix())
	uploadFileAs(t, env, alice.Claims, root.ID, "/Private/Team/docs/a.txt", []byte("a"))
	shareID := createUserShare(t, env, alice, bob, root.ID, "/Private/Team", true)
	const leak = "/Private"

	// Mount list: display name only.
	lr := reqWithClaims(http.MethodGet, "/api/v1/shared-mounts", nil, bob.Claims)
	lw := httptest.NewRecorder()
	env.shareH.ListSharedMounts(lw, lr)
	if lw.Code != http.StatusOK || strings.Contains(lw.Body.String(), leak) {
		t.Fatalf("mount list leaks the giver's path: %d %s", lw.Code, lw.Body.String())
	}
	if !strings.Contains(lw.Body.String(), `"name":"Team"`) {
		t.Fatalf("mount list lost the display name: %s", lw.Body.String())
	}

	// Listing.
	fr := reqWithClaims(http.MethodGet, "/api/v1/shared-mounts/"+shareID.String()+"/files?path=/docs", nil, bob.Claims)
	fr = withURLParams(fr, "shareID", shareID.String())
	fw := httptest.NewRecorder()
	env.shareH.ListMountFiles(fw, fr)
	if fw.Code != http.StatusOK || strings.Contains(fw.Body.String(), leak) {
		t.Fatalf("mount listing leaks the giver's path: %d %s", fw.Code, fw.Body.String())
	}
	if !strings.Contains(fw.Body.String(), `"path":"/docs/a.txt"`) {
		t.Fatalf("mount listing is not mount-relative: %s", fw.Body.String())
	}

	// Upload: success and real conflict.
	up := func(body string) *httptest.ResponseRecorder {
		r := reqWithClaims(http.MethodPost, "/api/v1/shared-mounts/"+shareID.String()+"/files?path=/docs/b.txt", bytes.NewReader([]byte(body)), bob.Claims)
		r = withURLParams(r, "shareID", shareID.String())
		w := httptest.NewRecorder()
		env.shareH.UploadMountFile(w, r)
		return w
	}
	if w := up("one"); w.Code != http.StatusOK || strings.Contains(w.Body.String(), leak) || !strings.Contains(w.Body.String(), `"path":"/docs/b.txt"`) {
		t.Fatalf("upload response: %d %s", w.Code, w.Body.String())
	}
	if w := up("two"); w.Code != http.StatusConflict || strings.Contains(w.Body.String(), leak) {
		t.Fatalf("upload conflict response: %d %s", w.Code, w.Body.String())
	}

	// Move: success and conflict (destination occupied).
	mv := func(from, to string) *httptest.ResponseRecorder {
		b, _ := json.Marshal(map[string]string{"op": "move", "from": from, "to": to})
		r := reqWithClaims(http.MethodPatch, "/api/v1/shared-mounts/"+shareID.String()+"/files", bytes.NewReader(b), bob.Claims)
		r = withURLParams(r, "shareID", shareID.String())
		w := httptest.NewRecorder()
		env.shareH.MoveMountFile(w, r)
		return w
	}
	if w := mv("/docs/b.txt", "/docs/c.txt"); w.Code != http.StatusOK || strings.Contains(w.Body.String(), leak) || !strings.Contains(w.Body.String(), `"path":"/docs/c.txt"`) {
		t.Fatalf("move response: %d %s", w.Code, w.Body.String())
	}
	w := mv("/docs/c.txt", "/docs/a.txt")
	if w.Code != http.StatusConflict || strings.Contains(w.Body.String(), leak) {
		t.Fatalf("move conflict response: %d %s", w.Code, w.Body.String())
	}
}

// ─── #30 ─────────────────────────────────────────────────────────────────────

func TestZipStreamLimiter_PerKeyAndGlobalBounds(t *testing.T) {
	var l zipStreamLimiter
	var rel []func()
	for i := 0; i < maxZipStreamsPerKey; i++ {
		r, ok := l.acquire("share:a")
		if !ok {
			t.Fatalf("stream %d refused below the per-key limit", i)
		}
		rel = append(rel, r)
	}
	if _, ok := l.acquire("share:a"); ok {
		t.Fatalf("per-key limit not enforced")
	}
	if r, ok := l.acquire("share:b"); !ok {
		t.Fatalf("another share must not be affected")
	} else {
		r()
	}
	rel[0]()
	rel[0]() // releasing twice must not free a second slot
	r, ok := l.acquire("share:a")
	if !ok {
		t.Fatalf("slot not freed on release")
	}
	if _, ok := l.acquire("share:a"); ok {
		t.Fatalf("double release freed an extra slot")
	}
	r()
	rel[1]()

	// Global bound.
	var held []func()
	for i := 0; i < maxZipStreamsGlobal; i++ {
		r, ok := l.acquire("k" + uuid.NewString())
		if !ok {
			t.Fatalf("stream %d refused below the global limit", i)
		}
		held = append(held, r)
	}
	if _, ok := l.acquire("one-more"); ok {
		t.Fatalf("global limit not enforced")
	}
	for _, r := range held {
		r()
	}
	if _, ok := l.acquire("one-more"); !ok {
		t.Fatalf("global slots not freed")
	}
}

func TestPublicShareDownload_ParallelZipStreamsAreCappedPerShare(t *testing.T) {
	env, alice, root := singleLinkSetup(t)
	_, link, _ := putPublicLink(t, env, alice, root, map[string]any{"path": "/dir"})
	// Hold the share's slots as two long-running streams would.
	var rel []func()
	for i := 0; i < maxZipStreamsPerKey; i++ {
		r, ok := zipStreams.acquire("share:" + link.ID)
		if !ok {
			t.Fatalf("setup: slot %d refused", i)
		}
		rel = append(rel, r)
	}
	defer func() {
		for _, r := range rel {
			r()
		}
	}()

	w := anonGet(env, env.shareH.PublicShareDownload, "/download", link.ReadToken)
	if w.Code != http.StatusTooManyRequests || errCode(w) != ErrTooManyDownloads {
		t.Fatalf("third parallel ZIP: %d %s", w.Code, w.Body.String())
	}
	rel[0]()
	rel = rel[1:]
	if w := anonGet(env, env.shareH.PublicShareDownload, "/download", link.ReadToken); w.Code != http.StatusOK {
		t.Fatalf("ZIP after a stream ended: %d %s", w.Code, w.Body.String())
	}
}

